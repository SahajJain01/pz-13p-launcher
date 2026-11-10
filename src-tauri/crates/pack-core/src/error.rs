use std::fmt;

/// Every way release data can fail validation or verification.
///
/// Any error from this crate means "do not trust this input": the caller must abort before
/// mutating the install root.
#[derive(Debug)]
pub enum PackError {
    /// JSON did not parse or did not match the schema (unknown fields are rejected).
    Json(String),
    /// Unsupported `format` value.
    Format(u32),
    /// A structural rule of the channel or manifest was violated.
    Invalid(String),
    /// A manifest path failed the path rules.
    Path { path: String, reason: &'static str },
    /// Two manifest paths collide case-insensitively, or one is a directory prefix of the other.
    PathCollision { first: String, second: String },
    /// A size or count limit was exceeded.
    Limit(String),
    /// The channel signature is malformed or does not verify.
    Signature(String),
    /// A key could not be parsed.
    Key(String),
    /// Content does not hash to the expected value.
    HashMismatch { expected: String, actual: String },
    /// Content has the wrong length.
    SizeMismatch { expected: u64, actual: u64 },
    /// A blob reference does not lie inside the supplied range bytes.
    OutOfRange(String),
    /// Compression or decompression failed.
    Codec(String),
}

pub type PackResult<T> = Result<T, PackError>;

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(message) => write!(f, "malformed release JSON: {message}"),
            Self::Format(format) => write!(f, "unsupported release format {format}"),
            Self::Invalid(message) => write!(f, "invalid release data: {message}"),
            Self::Path { path, reason } => write!(f, "invalid manifest path {path:?}: {reason}"),
            Self::PathCollision { first, second } => {
                write!(f, "manifest paths {first:?} and {second:?} collide")
            }
            Self::Limit(message) => write!(f, "release limit exceeded: {message}"),
            Self::Signature(message) => write!(f, "channel signature rejected: {message}"),
            Self::Key(message) => write!(f, "invalid key: {message}"),
            Self::HashMismatch { expected, actual } => {
                write!(f, "SHA-256 mismatch: expected {expected}, got {actual}")
            }
            Self::SizeMismatch { expected, actual } => {
                write!(f, "size mismatch: expected {expected} bytes, got {actual}")
            }
            Self::OutOfRange(message) => write!(f, "blob outside fetched range: {message}"),
            Self::Codec(message) => write!(f, "codec error: {message}"),
        }
    }
}

impl std::error::Error for PackError {}

impl From<serde_json::Error> for PackError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error.to_string())
    }
}
