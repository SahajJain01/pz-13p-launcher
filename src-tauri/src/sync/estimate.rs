//! Read-only update check (`check_pack_update`): the verified channel pointer plus an estimate
//! of what the next sync would download. Takes no lock and writes nothing.
//!
//! The estimate is the compressed size of every distinct blob the channel manifest needs that
//! the installed manifest does not already provide and that is not already staged. It does not
//! scan the install tree, so local repairs (player-edited managed files) and merged range gaps
//! are not included; the real figure comes from `sync`.

use std::{collections::BTreeSet, path::Path, sync::atomic::AtomicBool};

use pack_core::limits::MAX_MANIFEST_JSON_BYTES;

use super::{
    fetch_channel_with,
    http::{BaseUrl, FetchError, HttpClient},
    state::StateDir,
    with_retries, ChannelInfo, InstalledState, SyncConfig,
};
use crate::{
    error::{BackendError, BackendResult},
    paths::{canonical_directory, long_path, PackRoot},
};

/// The channel release and how far the install at `root` is from it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct UpdateCheck {
    pub(crate) channel: ChannelInfo,
    /// `installed.json` at the root (read without the lock), if any.
    pub(crate) installed: Option<InstalledState>,
    /// The installed release is complete and equals the channel release.
    pub(crate) up_to_date: bool,
    /// Estimated bytes the next sync downloads (0 when up to date or when the channel is
    /// older).
    pub(crate) download_bytes: u64,
    /// The channel is older than the installed state (`sync` would refuse the downgrade).
    pub(crate) channel_older: bool,
}

/// Fetches and verifies the channel, then estimates the download for the install at `root`
/// (`None`, or a missing folder, means a fresh install). Errors: `Network` when the channel or
/// manifest cannot be fetched, `PackIntegrity` when they fail verification.
pub(crate) fn check_update(root: Option<&Path>, config: &SyncConfig) -> BackendResult<UpdateCheck> {
    let client = HttpClient::new(BaseUrl::parse(&config.base_url)?, config.timeouts);
    let cancel = AtomicBool::new(false);
    let channel = fetch_channel_with(&client, config, &cancel)?;
    let channel = ChannelInfo {
        release: channel.release,
        published_at: channel.published_at,
        manifest_sha256: channel.manifest_sha256,
    };
    let state = match root {
        Some(root) if std::fs::symlink_metadata(root).is_ok() => {
            let root = canonical_directory(root)?;
            Some(StateDir::new(&PackRoot::from_workshop(&long_path(&root))))
        }
        _ => None,
    };
    let installed = match &state {
        Some(state) => state.load_installed_lenient()?.0,
        None => None,
    };
    let complete = installed.as_ref().and_then(|installed| {
        (installed.in_progress.is_none() && installed.interrupted.is_empty())
            .then_some(installed.release.as_ref())
            .flatten()
    });
    if complete.is_some_and(|release| release.manifest_sha256 == channel.manifest_sha256) {
        return Ok(UpdateCheck {
            channel,
            installed,
            up_to_date: true,
            download_bytes: 0,
            channel_older: false,
        });
    }
    if installed
        .as_ref()
        .is_some_and(|installed| super::channel_is_older(installed, &channel.published_at))
    {
        return Ok(UpdateCheck {
            channel,
            installed,
            up_to_date: false,
            download_bytes: 0,
            channel_older: true,
        });
    }

    let stored = match &state {
        Some(state) => state.stored_manifest_bytes(&channel.manifest_sha256)?,
        None => None,
    };
    let bytes = match stored {
        Some(bytes) => bytes,
        None => with_retries(config, &cancel, || {
            client.get_small(
                &pack_core::manifest_object_path(&channel.release),
                MAX_MANIFEST_JSON_BYTES,
            )
        })
        .map_err(FetchError::into_inner)?,
    };
    let manifest =
        pack_core::decode_manifest(&bytes, &channel.manifest_sha256).map_err(|error| {
            BackendError::PackIntegrity(format!("manifest {} rejected: {error}", channel.release))
        })?;
    if manifest.release != channel.release {
        return Err(BackendError::PackIntegrity(format!(
            "manifest names release {:?}, channel says {:?}",
            manifest.release, channel.release
        )));
    }

    let mut have: BTreeSet<String> = BTreeSet::new();
    if let (Some(state), Some(installed)) = (&state, &installed) {
        if let Some(release) = &installed.release {
            if let Some(old) = state.load_manifest(release)? {
                have.extend(old.files.iter().map(|file| file.sha256.clone()));
            }
        }
    }
    let staging = state.as_ref().map(StateDir::staging);
    let mut counted = BTreeSet::new();
    let mut download_bytes = 0_u64;
    for file in &manifest.files {
        if file.size == 0 || have.contains(&file.sha256) || !counted.insert(&file.sha256) {
            continue;
        }
        let staged = staging
            .as_ref()
            .is_some_and(|dir| dir.join(&file.sha256).is_file());
        if !staged {
            download_bytes = download_bytes.saturating_add(file.blob.length);
        }
    }
    Ok(UpdateCheck {
        channel,
        installed,
        up_to_date: false,
        download_bytes,
        channel_older: false,
    })
}
