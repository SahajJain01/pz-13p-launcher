//! `publish.toml`: the settings `publish.bat` uses, so the owner never types arguments.
//!
//! ```toml
//! pack = 'C:\Zomboid\server-pack'
//! site = 'C:\caddy\site'
//! signing_key = 'C:\pz13p-keys\pack-signing.key'
//! seed_globs = ["mods/13thPandemic/Zomboid/options.ini", "mods/13thPandemic/Zomboid/Lua/**"]
//! # Only while rotating the pack key: the old key's pack-signing.pub (or the base64 key).
//! previous_public_key = 'C:\pz13p\keys\old\pack-signing.pub'
//! ```
//!
//! Relative paths are resolved against the folder holding the config file.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishConfig {
    pub pack: Option<PathBuf>,
    pub site: Option<PathBuf>,
    pub signing_key: Option<PathBuf>,
    pub seed_globs: Option<Vec<String>>,
    /// Pack key rotation: the previous public key (base64) or a path to its `.pub` file.
    pub previous_public_key: Option<String>,
}

impl PublishConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut config: Self =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        let base = path.parent().unwrap_or(Path::new("."));
        for field in [&mut config.pack, &mut config.site, &mut config.signing_key] {
            if let Some(value) = field.as_mut() {
                if value.is_relative() {
                    *value = base.join(&*value);
                }
            }
        }
        // A relative path to an existing .pub file resolves like the other paths; anything
        // else (a base64 key) is kept as written.
        if let Some(value) = config.previous_public_key.as_mut() {
            let candidate = base.join(value.as_str());
            if Path::new(value.as_str()).is_relative() && candidate.is_file() {
                *value = candidate.to_string_lossy().into_owned();
            }
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_example_and_resolves_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publish.toml");
        fs::write(
            &path,
            "pack = 'pack'\nsite = '/srv/site'\nsigning_key = 'keys/pack-signing.key'\n",
        )
        .unwrap();
        let config = PublishConfig::load(&path).unwrap();
        assert_eq!(config.pack.unwrap(), dir.path().join("pack"));
        assert_eq!(config.site.unwrap(), PathBuf::from("/srv/site"));
        assert_eq!(
            config.signing_key.unwrap(),
            dir.path().join("keys/pack-signing.key")
        );
        assert!(config.seed_globs.is_none());
        assert!(config.previous_public_key.is_none());

        fs::create_dir_all(dir.path().join("old")).unwrap();
        fs::write(dir.path().join("old/pack-signing.pub"), "k\n").unwrap();
        fs::write(&path, "previous_public_key = 'old/pack-signing.pub'\n").unwrap();
        assert_eq!(
            PathBuf::from(
                PublishConfig::load(&path)
                    .unwrap()
                    .previous_public_key
                    .unwrap()
            ),
            dir.path().join("old/pack-signing.pub")
        );
        fs::write(&path, "previous_public_key = 'AAAA'\n").unwrap();
        assert_eq!(
            PublishConfig::load(&path)
                .unwrap()
                .previous_public_key
                .unwrap(),
            "AAAA"
        );

        fs::write(&path, "pak = 'x'\n").unwrap();
        assert!(PublishConfig::load(&path).is_err());
    }

    #[test]
    fn shipped_example_parses() {
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../publisher/publish.example.toml");
        let config = PublishConfig::load(&example).unwrap();
        assert!(config.pack.is_some() && config.site.is_some() && config.signing_key.is_some());
        assert_eq!(
            config.seed_globs.unwrap(),
            crate::publish::DEFAULT_SEED_GLOBS
        );
    }
}
