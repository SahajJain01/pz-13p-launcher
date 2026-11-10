//! The pack server's HTTP contract: plain static files, `Range` requests, no redirects to
//! other hosts, no content encodings, exact lengths.

use std::{
    io::{self, Read},
    time::{Duration, Instant},
};

use ureq::{
    http::{header, StatusCode, Uri},
    Agent, Body,
};

use crate::error::{BackendError, BackendResult};

const MAX_REDIRECTS: usize = 5;

/// Request timeouts. `read` is per socket read, so a large range keeps going as long as bytes
/// keep arriving; there is deliberately no whole-body deadline. Instead a throughput watchdog
/// aborts a body that delivers fewer than `stall_min_bytes` in any `stall_window` (a server
/// dripping one byte just inside the read timeout would otherwise hold a worker forever); the
/// abort is transient, so the range is retried and resumes at the first unstaged blob.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HttpTimeouts {
    pub(crate) connect: Duration,
    pub(crate) response: Duration,
    pub(crate) read: Duration,
    pub(crate) stall_window: Duration,
    pub(crate) stall_min_bytes: u64,
}

impl Default for HttpTimeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(15),
            response: Duration::from_secs(30),
            read: Duration::from_secs(30),
            stall_window: Duration::from_secs(60),
            stall_min_bytes: 16 * 1024,
        }
    }
}

/// The minimum-throughput watchdog (see [`HttpTimeouts`]) around a response body.
struct Watchdog<R> {
    inner: R,
    window: Duration,
    min_bytes: u64,
    window_start: Instant,
    window_bytes: u64,
}

impl<R: Read> Watchdog<R> {
    fn new(inner: R, timeouts: &HttpTimeouts) -> Self {
        Self {
            inner,
            window: timeouts.stall_window,
            min_bytes: timeouts.stall_min_bytes,
            window_start: Instant::now(),
            window_bytes: 0,
        }
    }
}

impl<R: Read> Read for Watchdog<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.window_bytes = self.window_bytes.saturating_add(read as u64);
        if self.window_start.elapsed() >= self.window {
            if self.window_bytes < self.min_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "download stalled: {} bytes in {} s (minimum {})",
                        self.window_bytes,
                        self.window.as_secs_f64(),
                        self.min_bytes
                    ),
                ));
            }
            self.window_start = Instant::now();
            self.window_bytes = 0;
        }
        Ok(read)
    }
}

/// Whether a failed request is worth retrying.
#[derive(Debug)]
pub(super) enum FetchError {
    /// Connection problems, timeouts, 5xx/408/429, short bodies: retry with backoff.
    Transient(BackendError),
    /// Anything retrying cannot fix (4xx, protocol violations, verification failures).
    Fatal(BackendError),
}

impl FetchError {
    pub(super) fn into_inner(self) -> BackendError {
        match self {
            Self::Transient(error) | Self::Fatal(error) => error,
        }
    }
}

impl From<BackendError> for FetchError {
    fn from(error: BackendError) -> Self {
        match error {
            BackendError::Network(_) => Self::Transient(error),
            other => Self::Fatal(other),
        }
    }
}

/// Validated base URL: `https://host[:port]/path`, or plain `http` to a loopback host only
/// (local staging and tests).
#[derive(Clone, Debug)]
pub(super) struct BaseUrl {
    base: String,
    scheme: String,
    authority: String,
}

impl BaseUrl {
    pub(super) fn parse(value: &str) -> BackendResult<Self> {
        let trimmed = value.trim_end_matches('/');
        let uri: Uri = trimmed
            .parse()
            .map_err(|_| BackendError::Network(format!("invalid pack base URL {value:?}")))?;
        let scheme = uri.scheme_str().unwrap_or_default().to_ascii_lowercase();
        let host = uri.host().unwrap_or_default().to_ascii_lowercase();
        let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1");
        let allowed = scheme == "https" || (scheme == "http" && loopback);
        if host.is_empty() || !allowed || uri.query().is_some() {
            return Err(BackendError::Network(format!(
                "pack base URL must be https:// (plain http only for localhost): {value:?}"
            )));
        }
        let authority = uri
            .authority()
            .map(|authority| authority.as_str().to_ascii_lowercase())
            .unwrap_or_default();
        Ok(Self {
            base: trimmed.to_owned(),
            scheme,
            authority,
        })
    }

    pub(super) fn object(&self, object_path: &str) -> String {
        format!("{}/{object_path}", self.base)
    }

    /// Resolves a `Location` header; only the same scheme and authority are allowed.
    fn redirect(&self, location: &str) -> BackendResult<String> {
        if location.starts_with('/') && !location.starts_with("//") {
            return Ok(format!("{}://{}{location}", self.scheme, self.authority));
        }
        let uri: Uri = location
            .parse()
            .map_err(|_| BackendError::Network(format!("invalid redirect {location:?}")))?;
        let same = uri.scheme_str().map(str::to_ascii_lowercase).as_deref() == Some(&self.scheme)
            && uri
                .authority()
                .map(|authority| authority.as_str().to_ascii_lowercase())
                == Some(self.authority.clone());
        if same {
            Ok(location.to_owned())
        } else {
            Err(BackendError::Network(format!(
                "refusing redirect to another host: {location}"
            )))
        }
    }
}

/// A blocking client shared by the download workers (connections are pooled).
#[derive(Clone)]
pub(super) struct HttpClient {
    agent: Agent,
    base: BaseUrl,
    timeouts: HttpTimeouts,
}

/// An open `206`/`200` response body of exactly the requested length.
pub(super) struct RangeBody {
    reader: Watchdog<ureq::BodyReader<'static>>,
    remaining: u64,
}

impl Read for RangeBody {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Ok(0);
        }
        let limit = buffer
            .len()
            .min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
        let read = self.reader.read(&mut buffer[..limit])?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("range body ended {} bytes early", self.remaining),
            ));
        }
        self.remaining -= read as u64;
        Ok(read)
    }
}

impl RangeBody {
    /// After all requested bytes were consumed, the server must not send more. Extra bytes
    /// are a protocol violation (not retried); a transport error here is transient.
    pub(super) fn finish(mut self) -> Result<(), FetchError> {
        if self.remaining != 0 {
            return Err(FetchError::Transient(BackendError::Network(format!(
                "range body has {} unread bytes",
                self.remaining
            ))));
        }
        let mut extra = [0_u8; 1];
        match self.reader.inner.read(&mut extra) {
            Ok(0) => Ok(()),
            Ok(_) => Err(FetchError::Fatal(BackendError::Network(
                "server sent more bytes than requested".to_owned(),
            ))),
            Err(error) => Err(FetchError::Transient(network(error))),
        }
    }
}

fn network(error: impl std::fmt::Display) -> BackendError {
    BackendError::Network(error.to_string())
}

/// Request errors retrying cannot fix: TLS/certificate failures and malformed requests.
/// Connection, DNS and timeout failures stay transient.
fn classify_call_error(url: &str, error: ureq::Error) -> FetchError {
    let fatal = match &error {
        ureq::Error::Tls(_)
        | ureq::Error::Rustls(_)
        | ureq::Error::Pem(_)
        | ureq::Error::TlsRequired
        | ureq::Error::BadUri(_)
        | ureq::Error::Http(_)
        | ureq::Error::RequireHttpsOnly(_)
        | ureq::Error::LargeResponseHeader(..)
        | ureq::Error::TooManyRedirects
        | ureq::Error::RedirectFailed
        | ureq::Error::BodyExceedsLimit(_) => true,
        // A rustls handshake failure (for example an untrusted certificate) arrives wrapped in
        // an I/O error.
        ureq::Error::Io(io_error) => io_error
            .get_ref()
            .is_some_and(|inner| inner.downcast_ref::<rustls::Error>().is_some()),
        _ => false,
    };
    let error = network(format!("{url}: {error}"));
    if fatal {
        FetchError::Fatal(error)
    } else {
        FetchError::Transient(error)
    }
}

impl HttpClient {
    pub(super) fn new(base: BaseUrl, timeouts: HttpTimeouts) -> Self {
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_connect(Some(timeouts.connect))
            .timeout_recv_response(Some(timeouts.response))
            .timeout_per_read(Some(timeouts.read))
            .user_agent(concat!("pz13p-launcher/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: config.into(),
            base,
            timeouts,
        }
    }

    /// GET with same-host redirect following; returns the final non-redirect response.
    fn get(
        &self,
        object_path: &str,
        range: Option<&str>,
    ) -> Result<ureq::http::Response<Body>, FetchError> {
        let mut url = self.base.object(object_path);
        for _ in 0..=MAX_REDIRECTS {
            let mut request = self.agent.get(&url);
            if let Some(range) = range {
                request = request.header(header::RANGE, range);
            }
            let response = request
                .call()
                .map_err(|error| classify_call_error(&url, error))?;
            let status = response.status();
            if status.is_redirection() {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| {
                        FetchError::Fatal(network(format!("{url}: redirect without Location")))
                    })?;
                url = self.base.redirect(location).map_err(FetchError::Fatal)?;
                continue;
            }
            if let Some(encoding) = response.headers().get(header::CONTENT_ENCODING) {
                if !encoding
                    .to_str()
                    .is_ok_and(|value| value.eq_ignore_ascii_case("identity"))
                {
                    return Err(FetchError::Fatal(network(format!(
                        "{url}: unexpected Content-Encoding {encoding:?}"
                    ))));
                }
            }
            if status.is_success() {
                return Ok(response);
            }
            let error = network(format!("{url}: HTTP {}", status.as_u16()));
            return Err(
                if status.is_server_error()
                    || status == StatusCode::REQUEST_TIMEOUT
                    || status == StatusCode::TOO_MANY_REQUESTS
                {
                    FetchError::Transient(error)
                } else {
                    FetchError::Fatal(error)
                },
            );
        }
        Err(FetchError::Fatal(network(format!(
            "{object_path}: too many redirects"
        ))))
    }

    /// Fetches a whole small object (channel, manifest), refusing more than `limit` bytes.
    pub(super) fn get_small(&self, object_path: &str, limit: u64) -> Result<Vec<u8>, FetchError> {
        let response = self.get(object_path, None)?;
        if response.status() != StatusCode::OK {
            return Err(FetchError::Fatal(network(format!(
                "{object_path}: expected HTTP 200, got {}",
                response.status().as_u16()
            ))));
        }
        let declared = content_length(&response);
        if declared.is_some_and(|length| length > limit) {
            return Err(FetchError::Fatal(BackendError::PackIntegrity(format!(
                "{object_path} is larger than {limit} bytes"
            ))));
        }
        // The limit is enforced here (over-limit is fatal); ureq's own limit would surface as
        // an I/O error indistinguishable from a dropped connection.
        let mut bytes = Vec::new();
        let reader = response
            .into_body()
            .into_with_config()
            .limit(u64::MAX)
            .reader();
        Watchdog::new(reader, &self.timeouts)
            .take(limit.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| FetchError::Transient(network(format!("{object_path}: {error}"))))?;
        if bytes.len() as u64 > limit {
            return Err(FetchError::Fatal(BackendError::PackIntegrity(format!(
                "{object_path} is larger than {limit} bytes"
            ))));
        }
        if declared.is_some_and(|length| length != bytes.len() as u64) {
            return Err(FetchError::Transient(network(format!(
                "{object_path}: body length differs from Content-Length"
            ))));
        }
        Ok(bytes)
    }

    /// Requests pack bytes `[start, end)`. Accepts `206` with exactly that `Content-Range`,
    /// or `200` only when the range is the whole object (`object_size`).
    pub(super) fn get_range(
        &self,
        object_path: &str,
        start: u64,
        end: u64,
        object_size: u64,
    ) -> Result<RangeBody, FetchError> {
        if end <= start || end > object_size {
            return Err(FetchError::Fatal(BackendError::PackIntegrity(format!(
                "{object_path}: invalid range {start}..{end} of {object_size}"
            ))));
        }
        let wanted = end - start;
        let response = self.get(object_path, Some(&format!("bytes={start}-{}", end - 1)))?;
        let status = response.status();
        let declared = content_length(&response);
        if status == StatusCode::PARTIAL_CONTENT {
            let content_range = response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            let expected_prefix = format!("bytes {start}-{}/", end - 1);
            let total_ok = content_range
                .strip_prefix(&expected_prefix)
                .is_some_and(|total| total == "*" || total == object_size.to_string());
            if !total_ok {
                return Err(FetchError::Fatal(network(format!(
                    "{object_path}: Content-Range {content_range:?} does not match bytes {start}-{}/{object_size}",
                    end - 1
                ))));
            }
        } else if status == StatusCode::OK {
            if start != 0 || end != object_size {
                return Err(FetchError::Fatal(network(format!(
                    "{object_path}: server ignored the Range request (HTTP 200 for a partial range)"
                ))));
            }
        } else {
            return Err(FetchError::Fatal(network(format!(
                "{object_path}: unexpected HTTP {} for a range request",
                status.as_u16()
            ))));
        }
        if declared.is_some_and(|length| length != wanted) {
            return Err(FetchError::Fatal(network(format!(
                "{object_path}: Content-Length {} differs from the requested {wanted} bytes",
                declared.unwrap_or_default()
            ))));
        }
        Ok(RangeBody {
            reader: Watchdog::new(
                response
                    .into_body()
                    .into_with_config()
                    .limit(u64::MAX)
                    .reader(),
                &self.timeouts,
            ),
            remaining: wanted,
        })
    }
}

fn content_length(response: &ureq::http::Response<Body>) -> Option<u64> {
    response
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::{classify_call_error, BaseUrl, FetchError};

    #[test]
    fn tls_and_certificate_errors_are_not_retried() {
        let certificate = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        for error in [
            ureq::Error::Io(certificate),
            ureq::Error::Tls("handshake"),
            ureq::Error::BodyExceedsLimit(10),
        ] {
            assert!(matches!(
                classify_call_error("u", error),
                FetchError::Fatal(_)
            ));
        }
        for error in [
            ureq::Error::ConnectionFailed,
            ureq::Error::HostNotFound,
            ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionReset)),
        ] {
            assert!(matches!(
                classify_call_error("u", error),
                FetchError::Transient(_)
            ));
        }
    }

    #[test]
    fn base_url_requires_https_except_loopback() {
        assert!(BaseUrl::parse("https://cdn.13thpandemic.net/").is_ok());
        assert!(BaseUrl::parse("http://127.0.0.1:8080").is_ok());
        assert!(BaseUrl::parse("http://localhost/site").is_ok());
        assert!(BaseUrl::parse("http://cdn.13thpandemic.net").is_err());
        assert!(BaseUrl::parse("ftp://cdn.13thpandemic.net").is_err());
        assert!(BaseUrl::parse("not a url").is_err());
        assert!(BaseUrl::parse("https://cdn.example/x?y=1").is_err());
        let base = BaseUrl::parse("https://cdn.example/site/").unwrap();
        assert_eq!(
            base.object("channel/stable.json"),
            "https://cdn.example/site/channel/stable.json"
        );
    }

    #[test]
    fn redirects_stay_on_the_same_origin() {
        let base = BaseUrl::parse("https://cdn.example:8443/site").unwrap();
        assert_eq!(
            base.redirect("/other/x.pack").unwrap(),
            "https://cdn.example:8443/other/x.pack"
        );
        assert!(base.redirect("https://CDN.example:8443/y").is_ok());
        assert!(base.redirect("https://evil.example/y").is_err());
        assert!(base.redirect("http://cdn.example:8443/y").is_err());
        assert!(base.redirect("https://cdn.example/y").is_err());
        assert!(base.redirect("//evil.example/y").is_err());
        assert!(base.redirect("relative/y").is_err());
    }
}
