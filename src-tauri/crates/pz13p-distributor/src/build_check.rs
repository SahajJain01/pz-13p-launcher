//! Build-time rule for the embedded frontend, shared by `build.rs` (which enforces it) and
//! the unit tests (which pin it).
//!
//! Without Tauri's `custom-protocol` feature, `tauri::generate_context!` embeds nothing and
//! the window loads the Vite dev server (`devUrl`, http://localhost:1430). That is right for
//! a debug run next to `bun run distributor:dev`, and wrong for any release exe: it would
//! open blank and try the network. So a release build must embed `distributor/dist`.

/// Why the build must stop, or `None` when it may go on.
///
/// - `release`: the Cargo profile is `release` (`PROFILE`).
/// - `tauri_dev`: tauri is compiled without `custom-protocol` (`DEP_TAURI_DEV`, the same
///   switch `tauri::generate_context!` uses).
/// - `dist_built`: `distributor/dist/index.html` exists.
pub fn frontend_problem(release: bool, tauri_dev: bool, dist_built: bool) -> Option<String> {
    if release && tauri_dev {
        return Some(
            "a release build of pz13p-distributor without the `custom-protocol` feature would \
             load http://localhost:1430 instead of the embedded app. Build the exe with \
             `bun run distributor:exe` (or pass `--features custom-protocol`)."
                .to_owned(),
        );
    }
    if !tauri_dev && !dist_built {
        return Some(
            "distributor/dist/index.html is missing, so there is nothing to embed. Run \
             `bun run distributor:build` first (`bun run distributor:exe` does both)."
                .to_owned(),
        );
    }
    None
}

#[cfg(test)]
mod tests {
    use super::frontend_problem;

    #[test]
    fn a_release_build_must_embed_the_built_frontend() {
        // `bun run distributor:exe`: release + custom-protocol + built dist.
        assert_eq!(frontend_problem(true, false, true), None);
        // Plain `cargo build --release` / `cargo xwin build --release`: refused.
        let problem = frontend_problem(true, true, true).unwrap();
        assert!(problem.contains("localhost:1430") && problem.contains("bun run distributor:exe"));
        // Embedding with no built frontend: refused with the command to run.
        let problem = frontend_problem(true, false, false).unwrap();
        assert!(problem.contains("bun run distributor:build"));
        assert!(frontend_problem(false, false, false).is_some());
    }

    #[test]
    fn debug_builds_may_use_the_dev_server() {
        // cargo test / clippy / check / run: no dist needed.
        assert_eq!(frontend_problem(false, true, false), None);
        assert_eq!(frontend_problem(false, true, true), None);
        assert_eq!(frontend_problem(false, false, true), None);
    }
}
