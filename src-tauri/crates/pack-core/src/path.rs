//! Manifest path rules.
//!
//! A manifest path is `/`-separated, relative to the install root, starts with
//! `mods/13thPandemic/`, is not the launcher state directory `mods/13thPandemic/Launcher` or
//! anything under it (matched case-insensitively, because Windows resolves it that way), and has
//! no component Windows would reinterpret: reserved device names (with or without extension),
//! trailing dots or spaces, `:` (alternate data streams), other characters Windows forbids, or
//! control characters. Paths across a manifest must not collide case-insensitively, and no path
//! may be a directory prefix of another.

use std::collections::BTreeMap;

use crate::error::{PackError, PackResult};
use crate::limits::MAX_PATH_BYTES;

/// Every manifest path starts with this exact (case-sensitive) prefix.
pub const PACK_PREFIX: &str = "mods/13thPandemic/";
/// Launcher state directory; nothing under it may appear in a manifest.
pub const LAUNCHER_STATE_DIR: &str = "mods/13thPandemic/Launcher";

const RESERVED_BASE_NAMES: [&str; 6] = ["con", "prn", "aux", "nul", "conin$", "conout$"];

fn invalid(path: &str, reason: &'static str) -> PackError {
    PackError::Path {
        path: path.to_owned(),
        reason,
    }
}

/// Case-folds a path for collision checks: per-character Unicode lowercase of the full path.
pub fn fold_case(path: &str) -> String {
    path.chars().flat_map(char::to_lowercase).collect()
}

/// Validates one manifest path. See the module docs for the rules.
pub fn validate_manifest_path(path: &str) -> PackResult<()> {
    if path.is_empty() {
        return Err(invalid(path, "empty"));
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(invalid(path, "longer than the path limit"));
    }
    if path.contains('\\') {
        return Err(invalid(path, "contains a backslash"));
    }
    let Some(rest) = path.strip_prefix(PACK_PREFIX) else {
        return Err(invalid(path, "not under mods/13thPandemic/"));
    };
    if rest.is_empty() {
        return Err(invalid(path, "names the pack directory itself"));
    }
    let folded = fold_case(path);
    let state = fold_case(LAUNCHER_STATE_DIR);
    if folded == state || folded.starts_with(&format!("{state}/")) {
        return Err(invalid(path, "inside the launcher state directory"));
    }
    for component in path.split('/') {
        validate_component(path, component)?;
    }
    Ok(())
}

fn validate_component(path: &str, component: &str) -> PackResult<()> {
    if component.is_empty() {
        return Err(invalid(path, "empty component"));
    }
    if component == "." || component == ".." {
        return Err(invalid(path, "dot component"));
    }
    if component.ends_with('.') || component.ends_with(' ') {
        return Err(invalid(path, "component ends with a dot or space"));
    }
    if component.contains(':') {
        return Err(invalid(path, "contains ':'"));
    }
    if component
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(invalid(path, "contains a character Windows forbids"));
    }
    if is_reserved_name(component) {
        return Err(invalid(path, "Windows reserved device name"));
    }
    Ok(())
}

/// True for Windows reserved device names (`CON`, `NUL`, `COM1`, `LPT¹`, `CONIN$`, ...), case
/// insensitive, with or without an extension and with trailing spaces before the extension.
pub fn is_reserved_name(component: &str) -> bool {
    let base = component.split('.').next().unwrap_or("");
    let base = fold_case(base.trim_end_matches(' '));
    if RESERVED_BASE_NAMES.contains(&base.as_str()) {
        return true;
    }
    for prefix in ["com", "lpt"] {
        if let Some(suffix) = base.strip_prefix(prefix) {
            let mut chars = suffix.chars();
            if let (Some(digit), None) = (chars.next(), chars.next()) {
                if digit.is_ascii_digit() || matches!(digit, '¹' | '²' | '³') {
                    return true;
                }
            }
        }
    }
    false
}

/// Validates every path and rejects case-insensitive duplicates and file/directory conflicts
/// (`a/b` listed as a file while `A/b/c` is also listed).
pub fn check_path_set<'a, I>(paths: I) -> PackResult<()>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut folded: BTreeMap<String, &'a str> = BTreeMap::new();
    for path in paths {
        validate_manifest_path(path)?;
        if let Some(previous) = folded.insert(fold_case(path), path) {
            return Err(PackError::PathCollision {
                first: previous.to_owned(),
                second: path.to_owned(),
            });
        }
    }
    // In sorted order, a path that is a directory prefix of others is immediately followed by
    // entries starting with `<path>/`, unless a sibling such as `<path>-x` (which sorts between
    // because '-' < '/') intervenes, so check each path's `/`-prefixed range directly.
    for (key, original) in &folded {
        let dir = format!("{key}/");
        if let Some((_, child)) = folded.range(dir.clone()..).next() {
            if fold_case(child).starts_with(&dir) {
                return Err(PackError::PathCollision {
                    first: (*original).to_owned(),
                    second: (*child).to_owned(),
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(path: &str) {
        validate_manifest_path(path).unwrap_or_else(|error| panic!("{path}: {error}"));
    }

    fn bad(path: &str) {
        assert!(
            matches!(validate_manifest_path(path), Err(PackError::Path { .. })),
            "accepted {path:?}"
        );
    }

    #[test]
    fn accepts_ordinary_pack_paths() {
        ok("mods/13thPandemic/Zomboid/options.ini");
        ok("mods/13thPandemic/Launcher.xml");
        ok("mods/13thPandemic/Launcher2/x");
        ok("mods/13thPandemic/Zomboid/Lua/a b/c.lua");
        ok("mods/13thPandemic/.hidden");
        ok("mods/13thPandemic/Zomboid/console.txt");
        ok("mods/13thPandemic/Zomboid/COM10.txt");
        ok("mods/13thPandemic/Zomboid/connect.txt");
        ok("mods/13thPandemic/Zomboid/naïve.txt");
    }

    #[test]
    fn rejects_traversal_and_shape_attacks() {
        for path in [
            "",
            "/mods/13thPandemic/a",
            "mods/13thPandemic/../a",
            "mods/13thPandemic/a/../../b",
            "mods/13thPandemic/./a",
            "mods/13thPandemic//a",
            "mods/13thPandemic/a/",
            "mods/13thPandemic/",
            "mods/13thPandemic",
            "mods/13thPandemic\\..\\a",
            "mods/13thPandemic/a\\b",
            "mods/other/a",
            "Mods/13thPandemic/a",
            "a/mods/13thPandemic/a",
            "C:/mods/13thPandemic/a",
            "mods/13thPandemic/C:/a",
            "mods/13thPandemic/file.txt:stream",
            "mods/13thPandemic/a\0b",
            "mods/13thPandemic/a\nb",
            "mods/13thPandemic/a*b",
            "mods/13thPandemic/a?b",
            "mods/13thPandemic/a<b",
            "mods/13thPandemic/a>b",
            "mods/13thPandemic/a|b",
            "mods/13thPandemic/a\"b",
        ] {
            bad(path);
        }
        bad(&format!("mods/13thPandemic/{}", "a".repeat(MAX_PATH_BYTES)));
    }

    #[test]
    fn rejects_launcher_state_in_any_case() {
        for path in [
            "mods/13thPandemic/Launcher",
            "mods/13thPandemic/Launcher/optimizations.json",
            "mods/13thPandemic/launcher/maintenance.lock",
            "mods/13thPandemic/LAUNCHER/backup/x",
        ] {
            bad(path);
        }
    }

    #[test]
    fn rejects_trailing_dots_and_spaces() {
        for path in [
            "mods/13thPandemic/a.",
            "mods/13thPandemic/a ",
            "mods/13thPandemic/dir./x",
            "mods/13thPandemic/dir /x",
            "mods/13thPandemic/...",
        ] {
            bad(path);
        }
    }

    #[test]
    fn rejects_windows_reserved_names() {
        for name in [
            "CON",
            "con",
            "Prn",
            "AUX",
            "NUL",
            "nul.txt",
            "COM1",
            "com9.log",
            "LPT1",
            "lpt0",
            "COM¹",
            "LPT³.x",
            "CONIN$",
            "conout$",
            "NUL .txt",
            "aux.tar.gz",
        ] {
            bad(&format!("mods/13thPandemic/Zomboid/{name}"));
            bad(&format!("mods/13thPandemic/{name}/x"));
        }
        assert!(!is_reserved_name("CONSOLE"));
        assert!(!is_reserved_name("COM"));
        assert!(!is_reserved_name("LPT10"));
    }

    #[test]
    fn rejects_case_insensitive_collisions() {
        let error = check_path_set([
            "mods/13thPandemic/Zomboid/A.txt",
            "mods/13thPandemic/zomboid/a.TXT",
        ])
        .unwrap_err();
        assert!(matches!(error, PackError::PathCollision { .. }));
        assert!(matches!(
            check_path_set(["mods/13thPandemic/Ä", "mods/13thPandemic/ä"]),
            Err(PackError::PathCollision { .. })
        ));
        check_path_set(["mods/13thPandemic/a", "mods/13thPandemic/b"]).unwrap();
    }

    #[test]
    fn rejects_file_directory_conflicts() {
        for set in [
            ["mods/13thPandemic/a", "mods/13thPandemic/a/b"],
            ["mods/13thPandemic/a/b/c", "mods/13thPandemic/A"],
            ["mods/13thPandemic/a", "mods/13thPandemic/A/b"],
        ] {
            assert!(
                matches!(check_path_set(set), Err(PackError::PathCollision { .. })),
                "{set:?}"
            );
        }
        // A sibling that sorts between `a` and `a/...` must not hide the conflict.
        assert!(matches!(
            check_path_set([
                "mods/13thPandemic/a",
                "mods/13thPandemic/a-x",
                "mods/13thPandemic/a/b",
            ]),
            Err(PackError::PathCollision { .. })
        ));
        check_path_set(["mods/13thPandemic/a", "mods/13thPandemic/a-x/b"]).unwrap();
    }

    #[test]
    fn set_check_validates_each_path() {
        assert!(matches!(
            check_path_set(["mods/13thPandemic/a", "mods/13thPandemic/../x"]),
            Err(PackError::Path { .. })
        ));
    }
}
