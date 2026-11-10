use crate::paths::NormalizedRelativePath;

#[test]
fn manifest_relative_paths_reject_traversal_and_absolute_inputs() {
    // Given / When
    let traversal = NormalizedRelativePath::parse("../outside.txt");
    let rooted = NormalizedRelativePath::parse("/outside.txt");

    // Then
    assert!(traversal.is_err());
    assert!(rooted.is_err());
}

// Drive-letter paths are only absolute under Windows path semantics; on other hosts
// `C:\outside.txt` is a single relative file name, so this check is Windows-only.
#[cfg(windows)]
#[test]
fn manifest_relative_paths_reject_windows_drive_absolute_inputs() {
    // Given / When
    let absolute = NormalizedRelativePath::parse(r"C:\outside.txt");

    // Then
    assert!(absolute.is_err());
}

#[cfg(windows)]
#[test]
fn reparse_chain_keeps_the_supplied_windows_drive_prefix() {
    use std::{cell::RefCell, path::Path, path::PathBuf};

    use crate::paths::walk_reparse_chain;

    // Given
    let inspected = RefCell::new(Vec::<PathBuf>::new());

    // When
    let result = walk_reparse_chain(Path::new(r"Z:\Workshop\item"), |path| {
        inspected.borrow_mut().push(path.to_path_buf());
        Ok(())
    });

    // Then
    assert!(result.is_ok());
    assert_eq!(
        inspected.into_inner(),
        [
            PathBuf::from(r"Z:\"),
            PathBuf::from(r"Z:\Workshop"),
            PathBuf::from(r"Z:\Workshop\item"),
        ]
    );
}

// NS-14: the reparse-tree walk must not recurse once per directory level; a deep Data
// tree previously overflowed the stack (which aborts the process inside spawn_blocking).
#[test]
fn reparse_tree_walk_handles_deep_trees_on_a_small_stack() {
    use crate::paths::reject_reparse_tree;

    // Given
    let temp = tempfile::TempDir::new().expect("temporary fixture should be created");
    let mut deep = temp.path().join("deep");
    for _ in 0..1_000 {
        deep.push("d");
    }
    std::fs::create_dir_all(&deep).expect("deep fixture should be created");
    std::fs::write(deep.join("leaf.txt"), b"leaf").expect("leaf should be written");
    let root = temp.path().join("deep");

    // When: a 64 KiB stack is far below what 1,000 recursive frames need.
    let result = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || reject_reparse_tree(&root).is_ok())
        .expect("walker thread should start")
        .join();

    // Then
    assert_eq!(result.ok(), Some(true));
}

#[test]
fn clear_data_root_removes_a_deep_tree() {
    use crate::cleanup::{clear_data_root, CleanupMode};

    // Given
    let temp = tempfile::TempDir::new().expect("temporary fixture should be created");
    let data = temp.path().join("Zomboid");
    let mut deep = data.join("Saves");
    for _ in 0..1_000 {
        deep.push("d");
    }
    std::fs::create_dir_all(&deep).expect("deep fixture should be created");

    // When
    let result = clear_data_root(&data, CleanupMode::Everything);

    // Then
    assert_eq!(result.expect("deep tree should clear").removed, 1);
    assert!(!data.join("Saves").exists());
}

#[test]
fn pack_root_layout_is_byte_identical_to_the_workshop_layout() {
    // Given
    let root = std::path::Path::new("D:/Steam/workshop/3487726294");
    let pack = crate::paths::PackRoot::from_workshop(root);
    let modpack = root.join("mods").join("13thPandemic");

    // Then (AR-9): the cachedir, archive, launcher state and backups never move.
    assert_eq!(pack.root(), root);
    assert_eq!(pack.data_root(), modpack.join("Zomboid"));
    assert_eq!(pack.archive_path(), modpack.join("Launcher.xml"));
    assert_eq!(pack.launcher_root(), modpack.join("Launcher"));
    assert_eq!(
        pack.backup_root(),
        modpack
            .join("Launcher")
            .join("backup")
            .join("ProjectZomboid")
    );
    assert_eq!(pack.legacy_source_root(), modpack.join("ProjectZomboid"));
}

#[test]
fn settings_key_is_the_canonical_root_identity() {
    // Given
    let temp = tempfile::TempDir::new().expect("temporary fixture should be created");
    let workshop = temp.path().join("Workshop");
    std::fs::create_dir_all(&workshop).expect("workshop fixture should be created");
    let identity = crate::paths::root_identity(&workshop).expect("identity should resolve");

    // When
    let key = crate::paths::PackRoot::from_workshop(&workshop.join("."))
        .settings_key()
        .expect("settings key should resolve");

    // Then (AR-10): the stored key is unchanged, lower-cased only on Windows.
    let expected = if cfg!(windows) {
        identity.to_lowercase()
    } else {
        identity
    };
    assert_eq!(key, expected);
}
