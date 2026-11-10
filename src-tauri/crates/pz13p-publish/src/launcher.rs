//! `launcher`: publish a signed Tauri NSIS installer for the launcher's self-update.
//!
//! Writes `launcher/<version>/<installer>` (+ `.sig`) and replaces `launcher/latest.json`
//! last, in the Tauri v2 static updater format:
//! `{ version, notes, pub_date, platforms: { "windows-x86_64": { signature, url } } }`.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::BTreeMap;

use crate::fsutil::{copy_atomic, now_secs, rfc3339, write_atomic, SiteLock};

pub const PLATFORM: &str = "windows-x86_64";

#[derive(Clone, Debug)]
pub struct LauncherOptions {
    pub bundle: PathBuf,
    pub site: PathBuf,
    pub version: String,
    pub base_url: String,
    pub notes: String,
}

#[derive(Debug, Serialize)]
pub struct Platform {
    pub signature: String,
    pub url: String,
}

#[derive(Debug, Serialize)]
pub struct Latest {
    pub version: String,
    pub notes: String,
    pub pub_date: String,
    pub platforms: BTreeMap<String, Platform>,
}

#[derive(Debug)]
pub struct LauncherSummary {
    pub installer: PathBuf,
    pub url: String,
    pub latest: PathBuf,
}

fn validate_version(version: &str) -> Result<()> {
    let ok = !version.is_empty()
        && version.len() <= 64
        && version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'));
    if !ok {
        bail!("bad --version {version:?}: expected a semantic version such as 0.5.0");
    }
    Ok(())
}

/// Percent-encodes one URL path segment (RFC 3986 unreserved characters pass through).
pub fn encode_segment(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn find_installer(bundle: &Path, version: &str) -> Result<PathBuf> {
    let mut candidates: Vec<PathBuf> = fs::read_dir(bundle)
        .with_context(|| format!("reading bundle folder {}", bundle.display()))?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().ends_with("-setup.exe"))
        })
        .collect();
    if candidates.len() > 1 {
        candidates.retain(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains(&format!("_{version}_")))
        });
    }
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => bail!(
            "no *-setup.exe for version {version} in {} (build with `bun run tauri build`; the NSIS output is in src-tauri/target/release/bundle/nsis)",
            bundle.display()
        ),
        _ => bail!(
            "several *-setup.exe files for version {version} in {}; keep only one",
            bundle.display()
        ),
    }
}

pub fn publish_launcher(options: &LauncherOptions) -> Result<LauncherSummary> {
    validate_version(&options.version)?;
    let base = options.base_url.trim_end_matches('/');
    // Plain HTTP only for local staging servers; the shipped updater requires HTTPS.
    let local = ["http://localhost", "http://127.0.0.1"]
        .iter()
        .any(|prefix| base.starts_with(prefix));
    if !base.starts_with("https://") && !local {
        bail!("--base-url must start with https:// (the Tauri updater refuses plain HTTP)");
    }
    if !options.site.is_dir() {
        bail!("site folder {} does not exist", options.site.display());
    }
    let installer = find_installer(&options.bundle, &options.version)?;
    let file_name = installer
        .file_name()
        .and_then(|n| n.to_str())
        .context("installer file name is not valid Unicode")?
        .to_owned();
    let sig_path = installer.with_file_name(format!("{file_name}.sig"));
    let signature = fs::read_to_string(&sig_path)
        .with_context(|| {
            format!(
                "reading {} (build with the updater signing key set so Tauri writes the .sig)",
                sig_path.display()
            )
        })?
        .trim()
        .to_owned();
    if signature.is_empty() {
        bail!("{} is empty", sig_path.display());
    }

    let _lock = SiteLock::acquire(&options.site)?;
    let dir = options.site.join("launcher").join(&options.version);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let dest = dir.join(&file_name);
    copy_atomic(&installer, &dest)?;
    write_atomic(&dir.join(format!("{file_name}.sig")), signature.as_bytes())?;

    let url = format!(
        "{base}/launcher/{}/{}",
        encode_segment(&options.version),
        encode_segment(&file_name)
    );
    let latest = Latest {
        version: options.version.clone(),
        notes: options.notes.clone(),
        pub_date: rfc3339(now_secs()),
        platforms: BTreeMap::from([(
            PLATFORM.to_owned(),
            Platform {
                signature,
                url: url.clone(),
            },
        )]),
    };
    let latest_path = options.site.join("launcher").join("latest.json");
    write_atomic(&latest_path, &serde_json::to_vec_pretty(&latest)?)?;
    Ok(LauncherSummary {
        installer: dest,
        url,
        latest: latest_path,
    })
}
