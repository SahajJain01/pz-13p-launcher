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

use crate::fsutil::{
    copy_atomic, ensure_site_has_no_keys, is_temp_name, now_secs, rfc3339, write_atomic, SiteLock,
};

pub const PLATFORM: &str = "windows-x86_64";

#[derive(Clone, Debug)]
pub struct LauncherOptions {
    pub bundle: PathBuf,
    pub site: PathBuf,
    pub version: String,
    pub base_url: String,
    pub notes: String,
    /// Replace an existing, different `launcher/<version>/` installer.
    pub force: bool,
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

/// Strict semantic version `MAJOR.MINOR.PATCH[-PRERELEASE]` (no build metadata): numeric
/// parts without leading zeros, pre-release identifiers of `[0-9A-Za-z-]` separated by dots.
/// Tauri's updater parses `version` as semver, so anything else breaks every update check.
pub fn validate_version(version: &str) -> Result<()> {
    fn numeric(part: &str) -> bool {
        !part.is_empty()
            && part.bytes().all(|b| b.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
            && part.parse::<u64>().is_ok()
    }
    fn identifier(part: &str) -> bool {
        !part.is_empty()
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && (!part.bytes().all(|b| b.is_ascii_digit()) || numeric(part))
    }
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    let ok = version.len() <= 64
        && parts.len() == 3
        && parts.iter().all(|part| numeric(part))
        && pre.is_none_or(|pre| pre.split('.').all(identifier));
    if !ok {
        bail!(
            "bad --version {version:?}: expected a semantic version MAJOR.MINOR.PATCH or MAJOR.MINOR.PATCH-PRERELEASE, such as 0.5.0 or 0.5.0-beta.1"
        );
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

/// Finds the one Tauri NSIS installer for `version` in `bundle`. Tauri names it
/// `<product>_<version>_<arch>-setup.exe`, so the name must contain `_<version>_`; a bundle
/// holding only another version's installer is refused (publishing it under `version` would
/// make every launcher reinstall the same build forever).
fn find_installer(bundle: &Path, version: &str) -> Result<PathBuf> {
    let installers: Vec<PathBuf> = fs::read_dir(bundle)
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
    let tag = format!("_{version}_");
    let mut matching: Vec<PathBuf> = installers
        .iter()
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains(&tag))
        })
        .cloned()
        .collect();
    match matching.len() {
        1 => Ok(matching.remove(0)),
        0 if installers.is_empty() => bail!(
            "no *-setup.exe in {} (build with `bun run tauri build`, output in src-tauri/target/release/bundle/nsis; a staging build with `bun run tauri build --debug` writes to src-tauri/target/debug/bundle/nsis)",
            bundle.display()
        ),
        0 => {
            let names: Vec<String> = installers
                .iter()
                .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
                .collect();
            bail!(
                "no installer for version {version} in {}: found {} but Tauri names installers <product>_<version>_x64-setup.exe; check --version against the build",
                bundle.display(),
                names.join(", ")
            )
        }
        _ => bail!(
            "several *-setup.exe files for version {version} in {}; keep only one",
            bundle.display()
        ),
    }
}

/// SHA-256 of a file, or `None` when it cannot be read.
fn file_sha256(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    pack_core::hash_reader(std::io::BufReader::new(file))
        .ok()
        .map(|(_, sha)| sha)
}

/// Refuses to replace `launcher/<version>/` contents: installers are served as immutable, so
/// caches could pair an old installer with a new signature. An identical re-run is allowed.
fn check_existing_version(
    dir: &Path,
    installer: &Path,
    dest: &Path,
    dest_sig: &Path,
    signature: &str,
) -> Result<bool> {
    let existing: Vec<String> = match fs::read_dir(dir) {
        Ok(entries) => entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_owned))
            .filter(|n| !is_temp_name(n))
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("reading {}", dir.display())),
    };
    if existing.is_empty() {
        return Ok(false);
    }
    let same_installer = file_sha256(dest).is_some_and(|sha| Some(sha) == file_sha256(installer));
    let same_sig = fs::read_to_string(dest_sig).is_ok_and(|text| text.trim() == signature);
    let only_ours = existing.len() == 2;
    if same_installer && same_sig && only_ours {
        return Ok(true);
    }
    bail!(
        "{} already holds a different launcher build ({}); installers are cached as immutable, so publish a new version number, or pass --force to replace it anyway",
        dir.display(),
        existing.join(", ")
    )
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

    ensure_site_has_no_keys(&options.site)?;

    let _lock = SiteLock::acquire(&options.site)?;
    let dir = options.site.join("launcher").join(&options.version);
    let dest = dir.join(&file_name);
    let dest_sig = dir.join(format!("{file_name}.sig"));
    let identical = if options.force {
        false
    } else {
        check_existing_version(&dir, &installer, &dest, &dest_sig, &signature)?
    };
    if !identical {
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        copy_atomic(&installer, &dest)?;
        write_atomic(&dest_sig, signature.as_bytes())?;
    }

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
