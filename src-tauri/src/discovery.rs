use std::{fs, path::PathBuf, sync::LazyLock};

use regex::Regex;
use serde::Serialize;

use crate::error::{BackendError, BackendResult};

pub(crate) const APPID: &str = "108600";
pub(crate) const WORKSHOP_ID: &str = "3487726294";

#[derive(Clone, Copy)]
pub(crate) struct WorkshopId<'a>(&'a str);

impl<'a> WorkshopId<'a> {
    pub(crate) fn parse(value: &'a str) -> BackendResult<Self> {
        if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
            Ok(Self(value))
        } else {
            Err(BackendError::InvalidPath(
                "Workshop id must contain only ASCII digits".to_owned(),
            ))
        }
    }

    pub(crate) const fn as_str(self) -> &'a str {
        self.0
    }
}

#[derive(Serialize)]
pub(crate) struct DetectResp {
    pub(crate) steam_root: String,
    pub(crate) workshop_path: String,
}

#[cfg(windows)]
pub(crate) fn steam_root_from_registry() -> Option<String> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let steam = hkcu.open_subkey("Software\\Valve\\Steam").ok()?;
    steam.get_value::<String, _>("SteamPath").ok()
}

/// The Steam registry only exists on Windows, the sole production target. Other hosts (the Linux
/// development shell) have no registry, so discovery falls back to the conventional default.
#[cfg(not(windows))]
pub(crate) fn steam_root_from_registry() -> Option<String> {
    None
}

pub(crate) fn steam_root() -> String {
    steam_root_from_registry().unwrap_or_else(|| "C:/Program Files (x86)/Steam".to_owned())
}

/// Compiled once (NS-20). The pattern is a constant, so `None` is unreachable in practice;
/// it keeps the previous "fall back to the default library" behaviour without a panic.
static LIBRARY_PATH_PATTERN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"path"\s*"([^"]+)"#).ok());

pub(crate) fn parse_libraryfolders(steam_root: &str) -> Vec<PathBuf> {
    let mut libraries = vec![PathBuf::from(steam_root).join("steamapps")];
    let vdf = libraries[0].join("libraryfolders.vdf");
    let Ok(contents) = fs::read_to_string(vdf) else {
        return libraries;
    };
    let Some(path_pattern) = LIBRARY_PATH_PATTERN.as_ref() else {
        return libraries;
    };
    for capture in path_pattern.captures_iter(&contents) {
        let library = PathBuf::from(&capture[1]).join("steamapps");
        if library.exists() && !libraries.contains(&library) {
            libraries.push(library);
        }
    }
    libraries
}

/// The Workshop item directory as found on disk (AR-7). Convert to the Windows wire form
/// only at the IPC edge ([`DetectResp`]).
pub(crate) fn find_workshop_item(steam_root: &str, workshop_id: WorkshopId<'_>) -> Option<PathBuf> {
    parse_libraryfolders(steam_root)
        .into_iter()
        .map(|library| {
            library
                .join("workshop")
                .join("content")
                .join(APPID)
                .join(workshop_id.as_str())
        })
        .find(|candidate| candidate.is_dir())
}

pub(crate) fn pz_install_dir(steam_root: &str) -> Option<PathBuf> {
    parse_libraryfolders(steam_root)
        .into_iter()
        .map(|library| library.join("common").join("ProjectZomboid"))
        .find(|candidate| candidate.is_dir())
}

pub(crate) fn auto_detect(workshop_id: &str) -> DetectResp {
    let steam_root = steam_root();
    auto_detect_at_root(steam_root, workshop_id, |uri| {
        let _ = open::that(uri);
    })
}

pub(crate) fn auto_detect_at_root(
    steam_root: String,
    workshop_id: &str,
    open_workshop: impl FnOnce(&str),
) -> DetectResp {
    let Ok(workshop_id) = WorkshopId::parse(workshop_id) else {
        return DetectResp {
            steam_root,
            workshop_path: String::new(),
        };
    };
    if pz_install_dir(&steam_root).is_none() {
        return DetectResp {
            steam_root,
            workshop_path: String::new(),
        };
    }

    let workshop_path = find_workshop_item(&steam_root, workshop_id)
        .map(|path| path.to_string_lossy().replace('/', "\\"))
        .unwrap_or_default();
    if workshop_path.is_empty() {
        open_workshop(&format!(
            "steam://url/CommunityFilePage/{}",
            workshop_id.as_str()
        ));
    }
    DetectResp {
        steam_root,
        workshop_path,
    }
}

pub(crate) fn workshop_uri(workshop_id: &str) -> BackendResult<String> {
    let workshop_id = WorkshopId::parse(workshop_id)?;
    Ok(format!(
        "steam://url/CommunityFilePage/{}",
        workshop_id.as_str()
    ))
}
