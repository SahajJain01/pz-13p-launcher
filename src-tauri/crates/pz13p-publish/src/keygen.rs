//! `keygen`: create the pack-signing keypair.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use pack_core::{encode_public_key, encode_signing_key, generate_signing_key};

pub const KEY_FILE: &str = "pack-signing.key";
pub const PUBLIC_FILE: &str = "pack-signing.pub";

pub struct KeyFiles {
    pub key: PathBuf,
    pub public: PathBuf,
    pub public_key: String,
    /// Set when restricting the key file's permissions did not fully succeed.
    pub permission_warning: Option<String>,
}

/// True when `dir` looks like a site web root: it holds publisher state (`.publisher/`),
/// `channel/stable.json`, or both `packs/` and `manifests/`.
fn looks_like_site(dir: &Path) -> bool {
    dir.join(crate::fsutil::PUBLISHER_DIR).is_dir()
        || crate::site::channel_path(dir).is_file()
        || (dir.join("packs").is_dir() && dir.join("manifests").is_dir())
}

/// Refuses an output folder inside `site` (when given) or inside any folder that looks like a
/// site, so the private key can never be served by the web server.
fn check_out_dir(out: &Path, site: Option<&Path>) -> Result<()> {
    if let Some(site) = site {
        crate::fsutil::ensure_outside_site("key folder", out, site)?;
    }
    let resolved = crate::fsutil::canonical_lenient(out)?;
    if let Some(root) = resolved.ancestors().find(|dir| looks_like_site(dir)) {
        bail!(
            "key folder {} is inside {}, which looks like a site web root (it has .publisher, channel or packs+manifests); keep keys outside the site (for example C:\\pz13p\\keys)",
            out.display(),
            root.display()
        );
    }
    Ok(())
}

/// Writes `<out>/pack-signing.key` (base64 seed, owner-only) and `<out>/pack-signing.pub`;
/// refuses to overwrite an existing key, and refuses an `out` inside `site` or inside any
/// folder that looks like a site.
pub fn keygen(out: &Path, site: Option<&Path>) -> Result<KeyFiles> {
    check_out_dir(out, site)?;
    fs::create_dir_all(out).with_context(|| format!("creating {}", out.display()))?;
    let key_path = out.join(KEY_FILE);
    if fs::symlink_metadata(&key_path).is_ok() {
        bail!(
            "{} already exists; refusing to overwrite a signing key (move it away first if you really mean to replace it)",
            key_path.display()
        );
    }
    let key = generate_signing_key();
    let public_key = encode_public_key(&key.verifying_key());

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&key_path)
        .with_context(|| format!("creating {}", key_path.display()))?;
    file.write_all(encode_signing_key(&key).as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    drop(file);
    let permission_warning = restrict(&key_path);

    let public_path = out.join(PUBLIC_FILE);
    crate::fsutil::write_atomic(&public_path, format!("{public_key}\n").as_bytes())?;
    Ok(KeyFiles {
        key: key_path,
        public: public_path,
        public_key,
        permission_warning,
    })
}

/// On Windows, best effort: drop inherited ACEs and grant only the current user full control
/// via `icacls` (run directly, not through a shell). Unix already created the file 0600.
#[cfg(windows)]
fn restrict(path: &Path) -> Option<String> {
    let Ok(user) = std::env::var("USERNAME") else {
        return Some("USERNAME is not set; key file permissions left as inherited".to_owned());
    };
    let status = std::process::Command::new("icacls")
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("{user}:F"))
        .stdout(std::process::Stdio::null())
        .status();
    match status {
        Ok(status) if status.success() => None,
        Ok(status) => Some(format!(
            "icacls exited with {status}; check the key file's permissions"
        )),
        Err(error) => Some(format!(
            "could not run icacls ({error}); check the key file's permissions"
        )),
    }
}

#[cfg(not(windows))]
fn restrict(_path: &Path) -> Option<String> {
    None
}
