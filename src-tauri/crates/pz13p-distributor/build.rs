#[path = "src/build_check.rs"]
mod build_check;

use std::path::Path;

fn main() {
    let release = std::env::var("PROFILE").is_ok_and(|profile| profile == "release");
    // Set by tauri's build script: `true` without `custom-protocol` (the dev server is used).
    let tauri_dev = tauri_build::is_dev();
    let dist_index =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../distributor/dist/index.html");
    if !tauri_dev {
        // Only an embedding build depends on the built frontend.
        println!("cargo:rerun-if-changed={}", dist_index.display());
    }
    if let Some(problem) = build_check::frontend_problem(release, tauri_dev, dist_index.is_file()) {
        eprintln!("error: {problem}");
        std::process::exit(1);
    }
    tauri_build::build()
}
