use std::{fs, path::Path, path::PathBuf};

use tempfile::TempDir;

pub(super) fn write(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("fixture parent should be created");
    }
    fs::write(path, contents).expect("fixture should be written");
}

pub(super) fn fixture_roots(temp: &TempDir) -> (PathBuf, PathBuf) {
    let workshop = temp.path().join("workshop");
    let game = temp.path().join("game");
    fs::create_dir_all(&workshop).expect("workshop fixture should be created");
    fs::create_dir_all(&game).expect("game fixture should be created");
    (workshop, game)
}
