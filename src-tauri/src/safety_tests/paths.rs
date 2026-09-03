use crate::paths::NormalizedRelativePath;

#[test]
fn manifest_relative_paths_reject_traversal_and_absolute_inputs() {
    // Given / When
    let traversal = NormalizedRelativePath::parse("../outside.txt");
    let absolute = NormalizedRelativePath::parse(r"C:\outside.txt");

    // Then
    assert!(traversal.is_err());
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
