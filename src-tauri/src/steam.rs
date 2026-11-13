//! Starting Project Zomboid through Steam (AR-11).
//!
//! This module knows only a Steam root, the app id, the Data folder used as `-cachedir` and
//! the agent preference. It has no Workshop discovery, so it survives the move to a
//! launcher-owned install root unchanged.
use std::{path::Path, process::Command, thread, time::Duration};

use sysinfo::System;

const SERVER_IP: &str = "13thpandemic.mywire.org";
const SERVER_PORT: u16 = 16261;
// Give a freshly started Steam client time to accept `-applaunch`.
const BOOTSTRAP_WAIT: Duration = Duration::from_secs(3);

/// The exact `steam.exe` argv (AGENTS.md SAFETY CONTRACT). The cachedir is sent in Windows
/// form whatever separators the caller used.
pub(crate) fn launch_args(appid: &str, cachedir: &Path, use_agent: bool) -> Vec<String> {
    let cachedir = cachedir.to_string_lossy().replace('/', "\\");
    let mut arguments = vec!["-applaunch".to_owned(), appid.to_owned()];
    if use_agent {
        arguments.extend(["-agentlib:zbNative".to_owned(), "--".to_owned()]);
    }
    arguments.extend([
        format!("-cachedir={cachedir}"),
        format!("-connect={SERVER_IP}"),
        format!("-port={SERVER_PORT}"),
    ]);
    arguments
}

pub(crate) fn is_running(system: &System) -> bool {
    system
        .processes()
        .values()
        .any(|process| process.name().eq_ignore_ascii_case("steam.exe"))
}

/// Starts Steam first when it is not running, then asks it to launch the game.
pub(crate) fn launch(
    steam_root: &str,
    steam_running: bool,
    appid: &str,
    cachedir: &Path,
    use_agent: bool,
) -> Result<(), String> {
    let steam_exe = Path::new(steam_root).join("steam.exe");
    let bootstrap_error = if steam_running {
        None
    } else {
        let bootstrap = Command::new(&steam_exe).spawn().err();
        thread::sleep(BOOTSTRAP_WAIT);
        bootstrap
    };
    Command::new(&steam_exe)
        .args(launch_args(appid, cachedir, use_agent))
        .spawn()
        .map(|_| ())
        .map_err(|error| launch_error_message(&error, bootstrap_error.as_ref()))
}

/// Folds a failed Steam bootstrap spawn into the launch error instead of discarding it.
pub(crate) fn launch_error_message(
    launch: &std::io::Error,
    bootstrap: Option<&std::io::Error>,
) -> String {
    match bootstrap {
        Some(bootstrap) => {
            format!("Failed to launch Steam/PZ: {launch} (starting Steam first also failed: {bootstrap})")
        }
        None => format!("Failed to launch Steam/PZ: {launch}"),
    }
}
