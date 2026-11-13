//! Locating, walking and hashing the pack folder.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use pack_core::path::{LAUNCHER_STATE_DIR, PACK_PREFIX};
use pack_core::{check_path_set, validate_manifest_path, PackError, Sha256Stream};
use rayon::prelude::*;

use crate::fsutil::{human_bytes, is_link_or_reparse};
use crate::observe::{ObserverHandle, ProgressUpdate};

/// How the `--pack` argument was laid out.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layout {
    /// Contains `mods/13thPandemic/` (install-root layout).
    InstallRoot,
    /// Contains `mods/13thPandemic/` and sits in `.../workshop/content/108600/<id>`.
    WorkshopItem,
    /// Is the `.../mods/13thPandemic` folder itself.
    PackFolder,
}

impl Layout {
    pub fn describe(self) -> &'static str {
        match self {
            Layout::InstallRoot => "install-root layout: contains mods/13thPandemic",
            Layout::WorkshopItem => "Steam Workshop item folder: contains mods/13thPandemic",
            Layout::PackFolder => "the mods/13thPandemic folder itself",
        }
    }
}

/// The resolved pack source.
#[derive(Clone, Debug)]
pub struct Source {
    /// The `mods/13thPandemic` directory; manifest paths are `mods/13thPandemic/<relative>`.
    pub pack_dir: PathBuf,
    pub layout: Layout,
}

const PACK_DIR_NAME: &str = "13thPandemic";

fn find_child_dir(parent: &Path, name: &str) -> Option<PathBuf> {
    // Exact name first, then a case-insensitive match (Windows folders keep their case, but a
    // copied tree may not).
    let exact = parent.join(name);
    if fs::symlink_metadata(&exact).is_ok_and(|meta| meta.is_dir()) {
        return Some(exact);
    }
    fs::read_dir(parent).ok()?.flatten().find_map(|entry| {
        let matches = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(name));
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        (matches && is_dir).then(|| entry.path())
    })
}

/// Resolves `--pack` to the `mods/13thPandemic` folder.
pub fn locate(pack: &Path) -> Result<Source> {
    let meta = fs::symlink_metadata(pack)
        .with_context(|| format!("pack folder {} not found", pack.display()))?;
    if is_link_or_reparse(&meta) {
        bail!(
            "pack folder {} is a link or junction; point --pack at the real folder",
            pack.display()
        );
    }
    if !meta.is_dir() {
        bail!("pack folder {} is not a folder", pack.display());
    }
    if let Some(mods) = find_child_dir(pack, "mods") {
        if let Some(pack_dir) = find_child_dir(&mods, PACK_DIR_NAME) {
            let workshop = pack
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "108600");
            let layout = if workshop {
                Layout::WorkshopItem
            } else {
                Layout::InstallRoot
            };
            return Ok(Source { pack_dir, layout });
        }
    }
    let is_pack_dir = pack
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(PACK_DIR_NAME));
    if is_pack_dir {
        return Ok(Source {
            pack_dir: pack.to_path_buf(),
            layout: Layout::PackFolder,
        });
    }
    bail!(
        "{} does not look like the pack: expected a folder containing mods\\13thPandemic \
         (install root or Steam Workshop item), or the 13thPandemic folder itself",
        pack.display()
    )
}

/// One regular file to publish.
#[derive(Clone, Debug)]
pub struct ScannedFile {
    /// Manifest path (`mods/13thPandemic/...`).
    pub path: String,
    pub abs: PathBuf,
}

/// Result of walking the pack folder.
#[derive(Debug, Default)]
pub struct Scan {
    /// Sorted by manifest path.
    pub files: Vec<ScannedFile>,
    /// Links/reparse points and special files that were skipped (manifest-style paths).
    pub skipped: Vec<String>,
    /// The launcher state folder (`mods/13thPandemic/Launcher`) was present and skipped.
    pub skipped_launcher_state: bool,
    /// Paths the release format refuses, with the reason.
    pub invalid: Vec<(String, String)>,
}

/// Walks `source.pack_dir` without following links.
pub fn scan(source: &Source) -> Result<Scan> {
    let mut out = Scan::default();
    let prefix = PACK_PREFIX.trim_end_matches('/');
    let mut stack = vec![(source.pack_dir.clone(), prefix.to_owned())];
    while let Some((dir, rel)) = stack.pop() {
        let entries = fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?;
        for entry in entries {
            let entry = entry.with_context(|| format!("reading {}", dir.display()))?;
            let abs = entry.path();
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                out.invalid.push((
                    format!("{rel}/{}", entry.file_name().to_string_lossy()),
                    "file name is not valid Unicode".to_owned(),
                ));
                continue;
            };
            let path = format!("{rel}/{name}");
            let meta =
                fs::symlink_metadata(&abs).with_context(|| format!("reading {}", abs.display()))?;
            if is_link_or_reparse(&meta) {
                out.skipped.push(path);
            } else if meta.is_dir() {
                if path.eq_ignore_ascii_case(LAUNCHER_STATE_DIR) {
                    out.skipped_launcher_state = true;
                } else {
                    stack.push((abs, path));
                }
            } else if meta.is_file() {
                match validate_manifest_path(&path) {
                    Ok(()) => out.files.push(ScannedFile { path, abs }),
                    Err(error) => out.invalid.push((path, reason(&error))),
                }
            } else {
                out.skipped.push(path);
            }
        }
    }
    out.files.sort_by(|a, b| a.path.cmp(&b.path));
    if let Err(error) = check_path_set(out.files.iter().map(|f| f.path.as_str())) {
        out.invalid.push((String::new(), error.to_string()));
    }
    out.skipped.sort();
    out.invalid.sort();
    Ok(out)
}

fn reason(error: &PackError) -> String {
    match error {
        PackError::Path { reason, .. } => (*reason).to_owned(),
        other => other.to_string(),
    }
}

/// Live progress counters printed every ~2 s by [`Progress::run`] (and handed to the
/// observer, if any, every ~100 ms).
pub struct Progress {
    label: &'static str,
    total_files: u64,
    total_bytes: u64,
    files: AtomicU64,
    bytes: AtomicU64,
    done: AtomicBool,
    quiet: bool,
    observer: Option<ObserverHandle>,
}

impl Progress {
    pub fn new(label: &'static str, total_files: u64, total_bytes: u64, quiet: bool) -> Self {
        Self {
            label,
            total_files,
            total_bytes,
            files: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            done: AtomicBool::new(false),
            quiet,
            observer: None,
        }
    }

    /// Also reports to `observer` about every 100 ms and once at the end.
    pub fn observed(mut self, observer: Option<ObserverHandle>) -> Self {
        self.observer = observer;
        self
    }

    pub fn add_bytes(&self, bytes: u64) {
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn add_file(&self) {
        self.files.fetch_add(1, Ordering::Relaxed);
    }

    /// Runs `work` while a reporter thread prints a progress line every ~2 s. A panic in
    /// `work` still stops the reporter (drop guard), so the scope joins and the panic
    /// propagates instead of hanging forever.
    pub fn run<T>(&self, work: impl FnOnce() -> T) -> T {
        struct Done<'a>(&'a AtomicBool);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let start = Instant::now();
        let result = std::thread::scope(|scope| {
            let _done = Done(&self.done);
            scope.spawn(|| {
                let mut last = Instant::now();
                while !self.done.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                    self.notify(start);
                    if last.elapsed() >= Duration::from_secs(2) {
                        last = Instant::now();
                        self.print(start);
                    }
                }
            });
            work()
        });
        self.print(start);
        self.notify(start);
        result
    }

    fn notify(&self, start: Instant) {
        if let Some(observer) = &self.observer {
            observer.0.progress(&ProgressUpdate {
                label: self.label,
                files: self.files.load(Ordering::Relaxed),
                total_files: self.total_files,
                bytes: self.bytes.load(Ordering::Relaxed),
                total_bytes: self.total_bytes,
                elapsed: start.elapsed(),
            });
        }
    }

    fn print(&self, start: Instant) {
        if self.quiet {
            return;
        }
        let files = self.files.load(Ordering::Relaxed);
        let bytes = self.bytes.load(Ordering::Relaxed);
        let secs = start.elapsed().as_secs_f64().max(0.001);
        eprintln!(
            "  {}: {files}/{} files, {}/{}, {}/s",
            self.label,
            self.total_files,
            human_bytes(bytes),
            human_bytes(self.total_bytes),
            human_bytes((bytes as f64 / secs) as u64)
        );
    }
}

/// Streaming SHA-256 of every file in parallel; returns `(size, sha256)` per file in order.
pub fn hash_files(files: &[ScannedFile], quiet: bool) -> Result<Vec<(u64, String)>> {
    hash_files_observed(files, quiet, None)
}

/// [`hash_files`] that also reports progress to `observer`.
pub fn hash_files_observed(
    files: &[ScannedFile],
    quiet: bool,
    observer: Option<ObserverHandle>,
) -> Result<Vec<(u64, String)>> {
    let total_bytes = files
        .iter()
        .filter_map(|f| fs::metadata(&f.abs).ok())
        .map(|m| m.len())
        .sum();
    let progress =
        Progress::new("hashing", files.len() as u64, total_bytes, quiet).observed(observer);
    progress.run(|| {
        files
            .par_iter()
            .map(|file| {
                let result = hash_one(&file.abs, &progress)
                    .with_context(|| format!("hashing {}", file.abs.display()));
                progress.add_file();
                result
            })
            .collect()
    })
}

fn hash_one(path: &Path, progress: &Progress) -> Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256Stream::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        progress.add_bytes(read as u64);
    }
    Ok(hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn locate_accepts_root_workshop_item_and_pack_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        touch(&root.join("mods/13thPandemic/mod.info"), b"x");
        let source = locate(&root).unwrap();
        assert_eq!(source.layout, Layout::InstallRoot);
        assert_eq!(source.pack_dir, root.join("mods/13thPandemic"));

        let item = dir.path().join("workshop/content/108600/3500000000");
        touch(&item.join("mods/13thPandemic/mod.info"), b"x");
        assert_eq!(locate(&item).unwrap().layout, Layout::WorkshopItem);

        let pack = locate(&root.join("mods/13thPandemic")).unwrap();
        assert_eq!(pack.layout, Layout::PackFolder);
        assert_eq!(pack.pack_dir, root.join("mods/13thPandemic"));

        assert!(locate(&root.join("mods")).is_err());
        assert!(locate(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn scan_skips_launcher_state_and_links_and_lists_invalid_paths() {
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("mods/13thPandemic");
        touch(&pack.join("mod.info"), b"x");
        touch(&pack.join("Zomboid/Lua/a.lua"), b"x");
        touch(&pack.join("Launcher/optimizations.json"), b"{}");
        touch(&pack.join("Launcher.xml"), b"zip");
        touch(&pack.join("bad name."), b"x");
        touch(&pack.join("NUL.txt"), b"x");
        #[cfg(unix)]
        std::os::unix::fs::symlink(pack.join("mod.info"), pack.join("link.info")).unwrap();

        let source = locate(dir.path()).unwrap();
        let scan = scan(&source).unwrap();
        let paths: Vec<_> = scan.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "mods/13thPandemic/Launcher.xml",
                "mods/13thPandemic/Zomboid/Lua/a.lua",
                "mods/13thPandemic/mod.info",
            ]
        );
        assert!(scan.skipped_launcher_state);
        #[cfg(unix)]
        assert_eq!(scan.skipped, ["mods/13thPandemic/link.info"]);
        let invalid: Vec<_> = scan.invalid.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            invalid,
            ["mods/13thPandemic/NUL.txt", "mods/13thPandemic/bad name."]
        );
    }

    #[test]
    fn a_panic_in_progress_work_propagates_instead_of_hanging() {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let progress = Progress::new("Hashing", 1, 1, true);
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                progress.run(|| panic!("work failed"))
            }));
            let _ = sender.send(outcome.is_err());
        });
        let panicked = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("Progress::run hung after a panic in work");
        assert!(panicked);
    }

    #[test]
    fn hashes_match_one_shot() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        let content = vec![7u8; 600_000];
        fs::write(&file, &content).unwrap();
        let hashed = hash_files(
            &[ScannedFile {
                path: "mods/13thPandemic/a".to_owned(),
                abs: file,
            }],
            true,
        )
        .unwrap();
        assert_eq!(hashed, [(600_000, pack_core::sha256_hex(&content))]);
    }
}
