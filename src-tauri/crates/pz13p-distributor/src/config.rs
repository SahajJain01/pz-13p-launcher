//! `publish.toml` next to the exe: the same file (and parser) the CLI's `publish.bat` uses.
//!
//! Reading goes through [`PublishConfig::load`] (relative paths, unknown keys refused, exactly
//! like the CLI). Writing edits only `pack`, `site` and `signing_key` in place with
//! `toml_edit`, so comments, `seed_globs`, `previous_public_key` and anything else survive. A
//! missing file is created from the shipped `publish.example.toml` (its comments document
//! every key); keys the owner has not chosen yet are left out rather than kept as example
//! placeholders.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use pz13p_publish::config::PublishConfig;
use pz13p_publish::fsutil::write_atomic;
use pz13p_publish::publish::DEFAULT_SEED_GLOBS;
use serde::Serialize;

pub const CONFIG_FILE: &str = "publish.toml";
/// Development override for the config location (the dev exe lives in target/debug).
pub const CONFIG_ENV: &str = "PZ13P_DISTRIBUTOR_CONFIG";

const TEMPLATE: &str = include_str!("../../../../publisher/publish.example.toml");

/// `publish.toml` next to the running exe (portable: the folder is the installation), or
/// the path in [`CONFIG_ENV`].
pub fn default_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os(CONFIG_ENV).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let exe = std::env::current_exe().context("locating the Distributor exe")?;
    let dir = exe
        .parent()
        .context("the Distributor exe has no parent folder")?;
    Ok(dir.join(CONFIG_FILE))
}

/// The three paths the app edits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Field {
    Pack,
    Site,
    SigningKey,
}

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Field::Pack => "pack",
            Field::Site => "site",
            Field::SigningKey => "signing_key",
        }
    }

    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "pack" => Field::Pack,
            "site" => Field::Site,
            "signingKey" | "signing_key" => Field::SigningKey,
            other => bail!("unknown setting {other:?}"),
        })
    }
}

/// What the UI shows about `publish.toml`.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigView {
    pub path: String,
    pub exists: bool,
    /// The file exists but cannot be read or parsed (the CLI would refuse it too).
    pub error: Option<String>,
    pub pack: Option<String>,
    pub site: Option<String>,
    pub signing_key: Option<String>,
    pub seed_globs: Vec<String>,
    /// `seed_globs` is not set, so the publisher default applies.
    pub seed_globs_default: bool,
    /// `previous_public_key` is set (pack key rotation in progress).
    pub previous_public_key: bool,
}

/// Loads `path`; a missing file is an empty config, not an error.
pub fn load(path: &Path) -> (Option<PublishConfig>, ConfigView) {
    let mut view = ConfigView {
        path: path.display().to_string(),
        exists: path.is_file(),
        ..ConfigView::default()
    };
    let config = if view.exists {
        match PublishConfig::load(path) {
            Ok(config) => config,
            Err(error) => {
                view.error = Some(format!("{error:#}"));
                return (None, default_globs(view));
            }
        }
    } else {
        PublishConfig::default()
    };
    let show = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string());
    view.pack = show(&config.pack);
    view.site = show(&config.site);
    view.signing_key = show(&config.signing_key);
    view.previous_public_key = config.previous_public_key.is_some();
    match &config.seed_globs {
        Some(globs) => view.seed_globs = globs.clone(),
        None => view = default_globs(view),
    }
    (Some(config), view)
}

fn default_globs(mut view: ConfigView) -> ConfigView {
    view.seed_globs = DEFAULT_SEED_GLOBS.iter().map(|g| (*g).to_owned()).collect();
    view.seed_globs_default = true;
    view
}

/// A TOML string for a Windows path: a literal string (no escapes, as the example
/// recommends) when possible, else an escaped basic string.
fn path_value(path: &str) -> toml_edit::Value {
    let literal_ok = !path.contains('\'') && !path.chars().any(char::is_control);
    if literal_ok {
        if let Ok(value) = format!("'{path}'").parse::<toml_edit::Value>() {
            return value;
        }
    }
    toml_edit::Value::from(path)
}

/// Sets `field` to `value` (an absolute path) in the file at `path`, keeping everything else.
/// The result must load with the CLI's parser before it replaces the file.
pub fn save_field(path: &Path, field: Field, value: &Path) -> Result<()> {
    if !value.is_absolute() {
        bail!("{} must be an absolute path", value.display());
    }
    let Some(text) = value.to_str() else {
        bail!("{} is not valid Unicode", value.display());
    };
    let existing = match fs::read_to_string(path) {
        Ok(existing) => Some(existing),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    let fresh = existing.is_none();
    let source = existing.unwrap_or_else(|| TEMPLATE.to_owned());
    let mut doc: toml_edit::Document = source
        .parse()
        .with_context(|| format!("parsing {}", path.display()))?;
    if fresh {
        // The template's example paths are not the owner's choice.
        for other in [Field::Pack, Field::Site, Field::SigningKey] {
            if other != field {
                doc.remove(other.key());
            }
        }
    }
    let mut new_value = path_value(text);
    if let Some(old) = doc.get(field.key()).and_then(toml_edit::Item::as_value) {
        *new_value.decor_mut() = old.decor().clone();
    }
    doc[field.key()] = toml_edit::Item::Value(new_value);
    let rendered = doc.to_string();
    // Check with the CLI's own parser before replacing anything.
    let probe = path.with_file_name(format!(
        ".{}.check.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(CONFIG_FILE)
    ));
    fs::write(&probe, &rendered).with_context(|| format!("writing {}", probe.display()))?;
    let checked = PublishConfig::load(&probe);
    let _ = fs::remove_file(&probe);
    checked.context("the edited publish.toml would not load")?;
    write_atomic(path, rendered.as_bytes())
}
