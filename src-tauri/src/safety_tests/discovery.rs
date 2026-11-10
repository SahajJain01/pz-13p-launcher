use std::{cell::Cell, fs};

use tempfile::TempDir;

use crate::discovery::{auto_detect_at_root, workshop_uri};

#[test]
fn workshop_boundaries_reject_non_numeric_ids_before_path_or_uri_use() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let opened = Cell::new(false);

    // When
    let response = auto_detect_at_root(
        temp.path().to_string_lossy().to_string(),
        "../outside",
        |_| opened.set(true),
    );
    let uri = workshop_uri(r"C:\outside");

    // Then
    assert!(response.workshop_path.is_empty());
    assert!(!opened.get());
    assert!(uri.is_err());
}

#[test]
fn auto_detect_does_not_open_workshop_for_a_stale_appmanifest() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let steamapps = temp.path().join("steamapps");
    fs::create_dir_all(&steamapps).expect("steamapps fixture should be created");
    fs::write(steamapps.join("appmanifest_108600.acf"), b"stale")
        .expect("stale manifest fixture should be written");
    let opened = Cell::new(false);

    // When
    let response = auto_detect_at_root(
        temp.path().to_string_lossy().to_string(),
        "3487726294",
        |_| opened.set(true),
    );

    // Then
    assert!(response.workshop_path.is_empty());
    assert!(!opened.get());
}

#[test]
fn auto_detect_opens_valid_workshop_only_when_game_directory_exists() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    fs::create_dir_all(temp.path().join("steamapps/common/ProjectZomboid"))
        .expect("game fixture should be created");
    let opened_uri = std::cell::RefCell::new(String::new());

    // When
    let response = auto_detect_at_root(
        temp.path().to_string_lossy().to_string(),
        "3487726294",
        |uri| {
            opened_uri.replace(uri.to_owned());
        },
    );

    // Then
    assert!(response.workshop_path.is_empty());
    assert_eq!(
        opened_uri.into_inner(),
        "steam://url/CommunityFilePage/3487726294"
    );
}

#[test]
fn auto_detect_reports_the_workshop_item_in_windows_wire_form() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    fs::create_dir_all(temp.path().join("steamapps/common/ProjectZomboid"))
        .expect("game fixture should be created");
    let item = temp
        .path()
        .join("steamapps/workshop/content/108600/3487726294");
    fs::create_dir_all(&item).expect("workshop fixture should be created");
    let opened = Cell::new(false);

    // When
    let response = auto_detect_at_root(
        temp.path().to_string_lossy().to_string(),
        "3487726294",
        |_| opened.set(true),
    );

    // Then: discovery returns a PathBuf; only the IPC edge converts separators (AR-7).
    assert_eq!(
        response.workshop_path,
        item.to_string_lossy().replace('/', "\\")
    );
    assert!(!opened.get());
}
