// The updater/distribution consistency rules, shared with the unit tests in the crate.
#[path = "src/updater_config.rs"]
mod updater_config;

fn main() {
    check_updater_config();
    tauri_build::build()
}

/// `plugins.updater.endpoints` in tauri.conf.json must be exactly
/// `<distribution.json base_url>/launcher/latest.json`, and https (plain http only to a
/// loopback host in a debug build). A failure stops the build:
/// - a mismatched host would update the launcher from somewhere other than the pack;
/// - in a release build the updater plugin refuses a non-https endpoint when it parses its
///   configuration, so the launcher would not start, and a release launcher also refuses a
///   plain-http pack base URL (`distribution.rs`).
///
/// Staging builds against the local loopback server are debug builds
/// (`bun run tauri build --debug`); release builds need production https values.
fn check_updater_config() {
    println!("cargo:rerun-if-changed=distribution.json");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=src/updater_config.rs");
    // The plugin refuses non-https endpoints under `not(debug_assertions)`, so key on the
    // same condition (not the profile name: a custom profile may turn assertions off).
    let debug_build = std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some();
    let read = |path: &str| {
        std::fs::read_to_string(path).unwrap_or_else(|error| panic!("cannot read {path}: {error}"))
    };
    if let Err(error) = updater_config::check(
        &read("tauri.conf.json"),
        &read("distribution.json"),
        debug_build,
    ) {
        panic!("updater configuration: {error}");
    }
}
