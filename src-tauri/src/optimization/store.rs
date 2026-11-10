use std::{fs, io::Write, path::Path, path::PathBuf};

use crate::{
    error::{BackendError, BackendResult},
    paths::{ensure_existing_components_safe, reject_reparse_tree, PackRoot},
};

use super::{
    integrity,
    model::{Manifest, CLEANUP_FILE, MANIFEST_FILE, PENDING_FILE, PENDING_TEMP_FILE},
};

pub(super) fn manifest_path(pack: &PackRoot) -> PathBuf {
    pack.launcher_root().join(MANIFEST_FILE)
}

pub(super) fn pending_path(pack: &PackRoot) -> PathBuf {
    pack.launcher_root().join(PENDING_FILE)
}

fn pending_temp_path(pack: &PackRoot) -> PathBuf {
    pack.launcher_root().join(PENDING_TEMP_FILE)
}

fn cleanup_path(pack: &PackRoot) -> PathBuf {
    pack.launcher_root().join(CLEANUP_FILE)
}

pub(super) fn read_manifest(pack: &PackRoot) -> BackendResult<Option<Manifest>> {
    read_at(pack, &manifest_path(pack))
}

pub(super) fn read_pending(pack: &PackRoot) -> BackendResult<Option<Manifest>> {
    read_at(pack, &pending_path(pack))
}

/// Which optimization state files are active, after repairing interrupted publication.
pub(super) struct ActiveState {
    cleanup: bool,
    pending: bool,
    committed: bool,
}

impl ActiveState {
    /// A half-finished cleanup still counts as applied state, so restore finishes it.
    pub(super) const fn has_state(&self) -> bool {
        self.cleanup || self.pending || self.committed
    }

    /// A half-finished cleanup has nothing left to roll back.
    pub(super) const fn has_pending(&self) -> bool {
        !self.cleanup && self.pending
    }
}

/// Inspects the manifest state files (NS-15). Not a pure read: unless a cleanup marker is
/// present it first runs [`repair_publication`], which can finish or discard an interrupted
/// publication (NS-9).
pub(super) fn recover_active_state(pack: &PackRoot) -> BackendResult<ActiveState> {
    if cleanup_exists(pack)? {
        reject_active_markers_during_cleanup(pack)?;
        return Ok(ActiveState {
            cleanup: true,
            pending: false,
            committed: false,
        });
    }
    repair_publication(pack)?;
    let pending = read_pending(pack)?.is_some();
    let committed = read_manifest(pack)?.is_some();
    if pending && committed {
        Err(BackendError::InvalidManifest(
            "committed and pending manifests cannot coexist".to_owned(),
        ))
    } else {
        Ok(ActiveState {
            cleanup: false,
            pending,
            committed,
        })
    }
}

fn read_at(pack: &PackRoot, path: &Path) -> BackendResult<Option<Manifest>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            return Err(BackendError::InvalidManifest(format!(
                "{} is not a regular file",
                path.display()
            )))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return read_absent_state(pack, path)
        }
        Err(error) => return Err(BackendError::io("inspect", path, error)),
    }
    ensure_existing_components_safe(pack.root(), path)?;
    let contents = fs::read(path).map_err(|error| BackendError::io("read", path, error))?;
    let manifest: Manifest = serde_json::from_slice(&contents)
        .map_err(|error| BackendError::InvalidManifest(error.to_string()))?;
    manifest.validate()?;
    integrity::validate(pack, &contents, &manifest)?;
    Ok(Some(manifest))
}

fn read_absent_state(pack: &PackRoot, requested: &Path) -> BackendResult<Option<Manifest>> {
    let alternate = if requested == pending_path(pack) {
        manifest_path(pack)
    } else {
        pending_path(pack)
    };
    if fs::symlink_metadata(&alternate).is_ok() {
        return Ok(None);
    }
    for partial in [
        integrity::path(pack),
        integrity::temporary_path(pack),
        pending_temp_path(pack),
    ] {
        match fs::symlink_metadata(&partial) {
            Ok(_) => {
                return Err(BackendError::InvalidManifest(
                    "partial optimization ownership state requires recovery".to_owned(),
                ))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(BackendError::io("inspect", &partial, error)),
        }
    }
    Ok(None)
}

pub(super) fn write_pending(pack: &PackRoot, manifest: &Manifest) -> BackendResult<()> {
    let launcher = pack.launcher_root();
    ensure_existing_components_safe(pack.root(), &launcher)?;
    fs::create_dir_all(&launcher)
        .map_err(|error| BackendError::io("create launcher directory", &launcher, error))?;
    let temporary = pending_temp_path(pack);
    let owner_temporary = integrity::temporary_path(pack);
    remove_file_if_exists(pack, &temporary, "remove stale pending manifest")?;
    remove_file_if_exists(pack, &owner_temporary, "remove stale ownership sidecar")?;
    let bytes = serde_json::to_vec_pretty(manifest)
        .map_err(|error| BackendError::InvalidManifest(error.to_string()))?;
    ensure_existing_components_safe(pack.root(), &temporary)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| BackendError::io("create pending manifest", &temporary, error))?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|error| BackendError::io("write pending manifest", &temporary, error))?;
    integrity::write_temporary(pack, &bytes, manifest)?;
    let pending = pending_path(pack);
    ensure_existing_components_safe(pack.root(), &temporary)?;
    ensure_existing_components_safe(pack.root(), &pending)?;
    fs::rename(&temporary, &pending)
        .map_err(|error| BackendError::io("commit pending manifest", &pending, error))?;
    integrity::commit_temporary(pack)?;
    read_pending(pack).map(|_| ())
}

pub(super) fn repair_publication(pack: &PackRoot) -> BackendResult<()> {
    let committed = manifest_path(pack);
    let pending = pending_path(pack);
    let manifest_temporary = pending_temp_path(pack);
    let owner = integrity::path(pack);
    let owner_temporary = integrity::temporary_path(pack);
    let committed_exists = path_exists(&committed)?;
    let pending_exists = path_exists(&pending)?;
    let manifest_temporary_exists = path_exists(&manifest_temporary)?;
    let owner_exists = path_exists(&owner)?;
    let owner_temporary_exists = path_exists(&owner_temporary)?;

    if committed_exists && pending_exists {
        return Err(BackendError::InvalidManifest(
            "committed and pending manifests cannot coexist".to_owned(),
        ));
    }
    if committed_exists || pending_exists {
        let active = if committed_exists {
            &committed
        } else {
            &pending
        };
        if owner_exists {
            remove_file_if_exists(pack, &manifest_temporary, "remove stale temporary manifest")?;
            remove_file_if_exists(
                pack,
                &owner_temporary,
                "remove stale temporary ownership sidecar",
            )?;
            return Ok(());
        }
        if owner_temporary_exists {
            let validation = read_unowned_manifest(pack, active).and_then(|(bytes, manifest)| {
                integrity::validate_temporary(pack, &bytes, &manifest)
            });
            if let Err(error) = validation {
                if pending_exists && is_unverified_temporary_state(&error) {
                    return remove_pending_state(pack);
                }
                remove_file_if_exists(
                    pack,
                    &owner_temporary,
                    "discard invalid temporary ownership sidecar",
                )?;
                return Err(error);
            }
            integrity::commit_temporary(pack)?;
            remove_file_if_exists(pack, &manifest_temporary, "remove stale temporary manifest")?;
            return Ok(());
        }
        if pending_exists {
            return discard_unowned_pending_state(pack);
        }
        return Err(BackendError::InvalidManifest(
            "committed manifest ownership sidecar is missing".to_owned(),
        ));
    }

    if manifest_temporary_exists && owner_temporary_exists {
        let validation = read_unowned_manifest(pack, &manifest_temporary)
            .and_then(|(bytes, manifest)| integrity::validate_temporary(pack, &bytes, &manifest));
        if let Err(error) = validation {
            if is_unverified_temporary_state(&error) {
                return remove_pending_state(pack);
            }
            return Err(error);
        }
        ensure_existing_components_safe(pack.root(), &manifest_temporary)?;
        ensure_existing_components_safe(pack.root(), &pending)?;
        fs::rename(&manifest_temporary, &pending)
            .map_err(|error| BackendError::io("recover pending manifest", &pending, error))?;
        integrity::commit_temporary(pack)?;
        return Ok(());
    }
    if manifest_temporary_exists || owner_temporary_exists {
        return remove_pending_state(pack);
    }
    if owner_exists {
        return Err(BackendError::InvalidManifest(
            "ownership sidecar exists without an optimization manifest".to_owned(),
        ));
    }
    Ok(())
}

/// A published pending manifest whose owner sidecar (and its temporary) has vanished.
///
/// Apply commits the owner sidecar before it touches the Game folder, so this state means
/// the sidecar was removed afterwards (antivirus, user, partial copy) and installed files
/// may already have replaced originals that now exist only in the backup set. The pending
/// manifest cannot be trusted for rollback without its proof, so fail closed and keep
/// both the manifest and the backups (NS-1). Only when there is no backup to lose is the
/// unverified state discarded, which also finishes an interrupted `remove_pending_state`
/// (it deletes the backups first) and drops forged created-only manifests.
fn discard_unowned_pending_state(pack: &PackRoot) -> BackendResult<()> {
    if backups_present(pack)? {
        return Err(BackendError::InvalidManifest(
            unowned_pending_recovery_message(pack),
        ));
    }
    remove_pending_state(pack)
}

/// The fail-closed NS-1 error blocks Status, Apply, Play and both Delete commands, so it must
/// name the kept backups and a concrete way out. Steam's file verification restores the
/// overwritten vanilla Game files but does not remove files Apply added, and the pending
/// manifest is the only list of those, so the user removes them before deleting it. Only
/// then are the unverifiable Launcher state files safe to remove.
fn unowned_pending_recovery_message(pack: &PackRoot) -> String {
    format!(
        "pending manifest ownership sidecar is missing; optimization backups were kept for manual recovery in {backups}. \
         To recover: in Steam, open Project Zomboid > Properties > Installed Files > Verify integrity of game files. \
         Verify restores overwritten game files but does not remove files the optimization added: \
         delete from the Project Zomboid folder every file listed as created (\"state\": \"created\", path in \"relative_path\") in {pending}. \
         Then delete {pending} and the folder {backups}, and click Refresh.",
        backups = pack.backup_root().display(),
        pending = pending_path(pack).display(),
    )
}

fn backups_present(pack: &PackRoot) -> BackendResult<bool> {
    let backups = pack.backup_root();
    ensure_existing_components_safe(pack.root(), &backups)?;
    match fs::symlink_metadata(&backups) {
        Ok(metadata) if metadata.is_dir() => {
            let mut entries = fs::read_dir(&backups)
                .map_err(|error| BackendError::io("scan optimization backups", &backups, error))?;
            Ok(entries.next().is_some())
        }
        // Anything other than a plain directory is unexpected: keep it and fail closed.
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(BackendError::io("inspect", &backups, error)),
    }
}

fn is_unverified_temporary_state(error: &BackendError) -> bool {
    matches!(
        error,
        BackendError::InvalidManifest(_)
            | BackendError::InvalidPath(_)
            | BackendError::RootMismatch
    )
}

fn read_unowned_manifest(pack: &PackRoot, path: &Path) -> BackendResult<(Vec<u8>, Manifest)> {
    ensure_existing_components_safe(pack.root(), path)?;
    let metadata =
        fs::symlink_metadata(path).map_err(|error| BackendError::io("inspect", path, error))?;
    if !metadata.is_file() {
        return Err(BackendError::InvalidManifest(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let bytes = fs::read(path).map_err(|error| BackendError::io("read", path, error))?;
    let manifest: Manifest = serde_json::from_slice(&bytes)
        .map_err(|error| BackendError::InvalidManifest(error.to_string()))?;
    manifest.validate()?;
    Ok((bytes, manifest))
}

pub(super) fn commit_pending(pack: &PackRoot) -> BackendResult<()> {
    read_pending(pack)?.ok_or_else(|| {
        BackendError::InvalidManifest("pending optimization manifest is missing".to_owned())
    })?;
    let pending = pending_path(pack);
    let committed = manifest_path(pack);
    ensure_existing_components_safe(pack.root(), &pending)?;
    ensure_existing_components_safe(pack.root(), &committed)?;
    fs::rename(&pending, &committed)
        .map_err(|error| BackendError::io("commit optimization manifest", &committed, error))
}

pub(super) fn remove_pending_state(pack: &PackRoot) -> BackendResult<()> {
    remove_backups(pack)?;
    remove_file_if_exists(pack, &integrity::path(pack), "remove ownership sidecar")?;
    remove_file_if_exists(
        pack,
        &integrity::temporary_path(pack),
        "remove temporary ownership sidecar",
    )?;
    remove_file_if_exists(
        pack,
        &pending_temp_path(pack),
        "remove temporary pending manifest",
    )?;
    remove_file_if_exists(pack, &pending_path(pack), "remove pending manifest")
}

pub(super) fn finalize_manifest_state(pack: &PackRoot) -> BackendResult<()> {
    begin_cleanup(pack, &manifest_path(pack))?;
    finish_cleanup(pack)
}

pub(super) fn finalize_pending_state(pack: &PackRoot) -> BackendResult<()> {
    begin_cleanup(pack, &pending_path(pack))?;
    finish_cleanup(pack)
}

pub(super) fn resume_cleanup(pack: &PackRoot) -> BackendResult<bool> {
    if !cleanup_exists(pack)? {
        return Ok(false);
    }
    reject_active_markers_during_cleanup(pack)?;
    finish_cleanup(pack)?;
    Ok(true)
}

fn begin_cleanup(pack: &PackRoot, active: &Path) -> BackendResult<()> {
    let cleanup = cleanup_path(pack);
    ensure_existing_components_safe(pack.root(), active)?;
    ensure_existing_components_safe(pack.root(), &cleanup)?;
    fs::rename(active, &cleanup)
        .map_err(|error| BackendError::io("begin optimization state cleanup", &cleanup, error))
}

fn finish_cleanup(pack: &PackRoot) -> BackendResult<()> {
    remove_backups(pack)?;
    remove_file_if_exists(pack, &integrity::path(pack), "remove ownership sidecar")?;
    remove_file_if_exists(
        pack,
        &integrity::temporary_path(pack),
        "remove temporary ownership sidecar",
    )?;
    remove_file_if_exists(
        pack,
        &cleanup_path(pack),
        "finish optimization state cleanup",
    )
}

fn cleanup_exists(pack: &PackRoot) -> BackendResult<bool> {
    let cleanup = cleanup_path(pack);
    match fs::symlink_metadata(&cleanup) {
        Ok(metadata) if metadata.is_file() => {
            ensure_existing_components_safe(pack.root(), &cleanup)?;
            Ok(true)
        }
        Ok(_) => Err(BackendError::InvalidManifest(
            "cleanup marker is not a regular file".to_owned(),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(BackendError::io("inspect", &cleanup, error)),
    }
}

fn reject_active_markers_during_cleanup(pack: &PackRoot) -> BackendResult<()> {
    if path_exists(&manifest_path(pack))? || path_exists(&pending_path(pack))? {
        Err(BackendError::InvalidManifest(
            "cleanup and active optimization manifests cannot coexist".to_owned(),
        ))
    } else {
        Ok(())
    }
}

fn path_exists(path: &Path) -> BackendResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(BackendError::io("inspect", path, error)),
    }
}

fn remove_backups(pack: &PackRoot) -> BackendResult<()> {
    let backups = pack.backup_root();
    ensure_existing_components_safe(pack.root(), &backups)?;
    let exists = match fs::symlink_metadata(&backups) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(BackendError::io("inspect", &backups, error)),
    };
    if exists {
        reject_reparse_tree(&backups)?;
        ensure_existing_components_safe(pack.root(), &backups)?;
        fs::remove_dir_all(&backups)
            .map_err(|error| BackendError::io("remove optimization backups", &backups, error))?;
    }
    Ok(())
}

fn remove_file_if_exists(
    pack: &PackRoot,
    path: &Path,
    operation: &'static str,
) -> BackendResult<()> {
    ensure_existing_components_safe(pack.root(), path)?;
    let exists = match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(BackendError::io("inspect", path, error)),
    };
    if exists {
        ensure_existing_components_safe(pack.root(), path)?;
        fs::remove_file(path).map_err(|error| BackendError::io(operation, path, error))?;
    }
    Ok(())
}
