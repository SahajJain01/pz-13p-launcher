use std::fs;

use tempfile::TempDir;

use crate::optimization::{apply_to_root, optimization_status_at_root, StatusKind};

use super::helpers::{fixture_roots, write};

#[test]
fn optimization_status_maps_missing_source_to_source_changed() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid");
    write(&source.join("a.txt"), b"optimized");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    fs::remove_dir_all(&source).expect("source fixture should be removed");

    // When
    let status = optimization_status_at_root(&workshop, &game)
        .expect("missing source should produce a typed status");

    // Then
    assert_eq!(status.state, StatusKind::SourceChanged);
}

#[test]
fn optimization_status_propagates_invalid_source_root_errors() {
    // Given
    let temp = TempDir::new().expect("temporary fixture should be created");
    let (workshop, game) = fixture_roots(&temp);
    let source = workshop.join("mods/13thPandemic/ProjectZomboid");
    write(&source.join("a.txt"), b"optimized");
    apply_to_root(&workshop, &game).expect("optimization apply should succeed");
    fs::remove_dir_all(&source).expect("source fixture should be removed");
    write(&source, b"not a directory");

    // When
    let status = optimization_status_at_root(&workshop, &game);

    // Then
    assert!(status.is_err());
}
