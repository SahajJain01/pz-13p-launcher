//! Site-level tests: publish, re-publish, dry run, interrupted publish, prune, keygen, launcher.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use pack_core::{
    decode_public_key, decode_signing_key, parse_channel, read_blob, Manifest, Mode, VerifyingKey,
};

use crate::keygen::{keygen, KEY_FILE};
use crate::launcher::{publish_launcher, LauncherOptions};
use crate::prune::prune;
use crate::publish::{publish, PublishOptions};
use crate::site;

struct Fixture {
    _dir: tempfile::TempDir,
    pack: PathBuf,
    site: PathBuf,
    key: PathBuf,
    verifying: VerifyingKey,
}

fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

fn text(seed: u64, len: usize) -> Vec<u8> {
    format!("line {seed}\n").repeat(len / 8).into_bytes()
}

fn put(root: &Path, rel: &str, bytes: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("pack");
    let site = dir.path().join("site");
    fs::create_dir_all(&site).unwrap();
    let base = "mods/13thPandemic";
    put(&pack, &format!("{base}/mod.info"), b"name=13th Pandemic\n");
    put(&pack, &format!("{base}/Launcher.xml"), &noise(1, 3_000));
    put(&pack, &format!("{base}/Zomboid/options.ini"), b"fov=90\n");
    put(&pack, &format!("{base}/Zomboid/Lua/a.lua"), &text(2, 5_000));
    put(
        &pack,
        &format!("{base}/Zomboid/Lua/sub/b.lua"),
        &text(3, 700),
    );
    put(
        &pack,
        &format!("{base}/Zomboid/Mods/m1/info.txt"),
        &text(4, 9_000),
    );
    put(
        &pack,
        &format!("{base}/Zomboid/Mods/m1/tex.png"),
        &noise(5, 6_000),
    );
    put(
        &pack,
        &format!("{base}/Zomboid/Mods/m2/tex.png"),
        &noise(5, 6_000),
    );
    put(&pack, &format!("{base}/Zomboid/Mods/m2/empty.txt"), b"");
    put(&pack, &format!("{base}/Zomboid/Mods/m3/empty.txt"), b"");
    for n in 0..12 {
        put(
            &pack,
            &format!("{base}/Zomboid/Mods/m3/f{n}.bin"),
            &noise(100 + n, 2_500),
        );
    }
    let files = keygen(&dir.path().join("keys"), None).unwrap();
    let verifying = decode_public_key(&files.public_key).unwrap();
    Fixture {
        pack,
        site,
        key: files.key,
        verifying,
        _dir: dir,
    }
}

fn options(fx: &Fixture, release: &str) -> PublishOptions {
    let mut options = PublishOptions::new(fx.pack.clone(), fx.site.clone(), fx.key.clone());
    options.release = Some(release.to_owned());
    options.quiet = true;
    options.pack_target_bytes = 8 * 1024;
    options
}

/// Verifies the channel and manifest and rebuilds every file from the packs.
fn reconstruct(site_dir: &Path, key: &VerifyingKey) -> (Manifest, BTreeMap<String, Vec<u8>>) {
    let channel = parse_channel(&fs::read(site::channel_path(site_dir)).unwrap(), key).unwrap();
    let manifest =
        site::read_manifest(site_dir, &channel.release, Some(&channel.manifest_sha256)).unwrap();
    let files = rebuild(site_dir, &manifest);
    (manifest, files)
}

fn rebuild(site_dir: &Path, manifest: &Manifest) -> BTreeMap<String, Vec<u8>> {
    let mut packs = BTreeMap::new();
    for pack in &manifest.packs {
        let bytes = fs::read(site::pack_path(site_dir, &pack.id)).unwrap();
        assert_eq!(bytes.len() as u64, pack.size);
        assert_eq!(pack_core::sha256_hex(&bytes), pack.id);
        packs.insert(pack.id.clone(), bytes);
    }
    manifest
        .files
        .iter()
        .map(|file| {
            if file.blob.is_empty_blob() {
                assert_eq!(
                    (file.size, file.sha256.as_str()),
                    (0, pack_core::EMPTY_SHA256)
                );
                return (file.path.clone(), Vec::new());
            }
            let content = read_blob(
                &packs[&file.blob.pack],
                0,
                &file.blob,
                file.size,
                &file.sha256,
            )
            .unwrap();
            (file.path.clone(), content)
        })
        .collect()
}

fn source_files(pack: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![pack.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path.strip_prefix(pack).unwrap();
                let rel: Vec<_> = rel.iter().map(|p| p.to_str().unwrap()).collect();
                out.insert(rel.join("/"), fs::read(&path).unwrap());
            }
        }
    }
    out
}

/// Every file under `dir` with its bytes.
fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    source_files(dir)
}

fn pack_files(site_dir: &Path) -> BTreeSet<String> {
    fs::read_dir(site_dir.join("packs"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn publish_round_trips_every_file_byte_exact() {
    let fx = fixture();
    let summary = publish(&options(&fx, "r1")).unwrap();
    assert!(summary.published);
    assert_eq!(summary.files, 22);
    assert!(summary.new_packs.len() > 1, "small target rolls packs");
    // Two identical tex.png files share one blob; the two empty files need none.
    assert_eq!(summary.new_blobs, 19);
    assert_eq!(summary.empty_files, 2);

    let (manifest, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(manifest.release, "r1");
    assert_eq!(files, source_files(&fx.pack));
    let public = fx.key.with_file_name(crate::keygen::PUBLIC_FILE);
    let checked = crate::verify::verify(&fx.site, public.to_str().unwrap()).unwrap();
    assert_eq!((checked.release.as_str(), checked.files), ("r1", 22));
    // A damaged pack fails verification.
    let victim = site::pack_path(&fx.site, &manifest.packs[0].id);
    let mut bytes = fs::read(&victim).unwrap();
    bytes[0] ^= 1;
    fs::write(&victim, bytes).unwrap();
    assert!(crate::verify::verify(&fx.site, public.to_str().unwrap()).is_err());
    let modes: BTreeMap<&str, Mode> = manifest
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.mode))
        .collect();
    assert_eq!(modes["mods/13thPandemic/Zomboid/options.ini"], Mode::Seed);
    assert_eq!(modes["mods/13thPandemic/Zomboid/Lua/a.lua"], Mode::Seed);
    assert_eq!(modes["mods/13thPandemic/Zomboid/Lua/sub/b.lua"], Mode::Seed);
    assert_eq!(modes["mods/13thPandemic/Launcher.xml"], Mode::Managed);
    assert_eq!(modes["mods/13thPandemic/mod.info"], Mode::Managed);
    // Both codecs are exercised: noise stays raw, text compresses.
    let codecs: BTreeSet<_> = manifest.files.iter().map(|f| f.blob.codec).collect();
    assert_eq!(codecs.len(), 2);
    let empty: Vec<_> = manifest.files.iter().filter(|f| f.size == 0).collect();
    assert_eq!(empty.len(), 2);
    assert!(empty.iter().all(|f| f.blob == pack_core::BlobRef::empty()));
    assert!(manifest
        .packs
        .iter()
        .all(|p| p.id != pack_core::EMPTY_SHA256 && p.size > 0));

    let history = site::read_history(&fx.site).unwrap();
    assert!(!history.incomplete);
    assert_eq!(history.releases.len(), 1);
    assert_eq!(history.releases[0].release, "r1");
    // No temp files left behind.
    assert!(snapshot(&fx.site).keys().all(|k| !k.ends_with(".tmp")));
}

#[test]
fn second_publish_writes_only_new_blobs_and_reuses_old_refs() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    let (first, _) = reconstruct(&fx.site, &fx.verifying);
    let packs_before = pack_files(&fx.site);
    let site_before = snapshot(&fx.site);

    let base = fx.pack.join("mods/13thPandemic");
    fs::write(base.join("mod.info"), b"name=13th Pandemic v2\n").unwrap();
    fs::write(base.join("Zomboid/Mods/m3/f3.bin"), noise(999, 2_500)).unwrap();
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m4/new.txt",
        &text(9, 3_000),
    );
    // New path with old content: reuses the existing blob.
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m4/copy.bin",
        &noise(104, 2_500),
    );
    fs::remove_file(base.join("Zomboid/Mods/m3/f7.bin")).unwrap();

    let summary = publish(&options(&fx, "r2")).unwrap();
    assert_eq!((summary.added, summary.changed, summary.removed), (2, 2, 1));
    assert_eq!(summary.new_blobs, 3);
    let (second, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(files, source_files(&fx.pack));

    // Old packs are untouched; only the new packs were added.
    let packs_after = pack_files(&fx.site);
    let added: BTreeSet<String> = packs_after.difference(&packs_before).cloned().collect();
    let expected: BTreeSet<String> = summary
        .new_packs
        .iter()
        .map(|(id, _)| format!("{id}.pack"))
        .collect();
    assert_eq!(added, expected);
    for (path, bytes) in &site_before {
        if path.starts_with("packs/") || path.starts_with("manifests/") {
            assert_eq!(
                &fs::read(fx.site.join(path)).unwrap(),
                bytes,
                "{path} changed"
            );
        }
    }
    // New packs hold exactly the three new blobs.
    let new_ids: BTreeSet<&str> = summary
        .new_packs
        .iter()
        .map(|(id, _)| id.as_str())
        .collect();
    let in_new: BTreeSet<&str> = second
        .files
        .iter()
        .filter(|f| new_ids.contains(f.blob.pack.as_str()))
        .map(|f| f.sha256.as_str())
        .collect();
    assert_eq!(in_new.len(), 3);
    // Unchanged files keep the exact blob reference from the first release.
    let old: BTreeMap<&str, &pack_core::FileEntry> =
        first.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let mut reused = 0;
    for file in &second.files {
        if let Some(prev) = old.get(file.path.as_str()) {
            if prev.sha256 == file.sha256 {
                assert_eq!(prev.blob, file.blob, "{}", file.path);
                reused += 1;
            }
        }
    }
    assert_eq!(reused, 19);
    let copy = second
        .files
        .iter()
        .find(|f| f.path.ends_with("m4/copy.bin"))
        .unwrap();
    assert_eq!(
        copy.blob,
        old["mods/13thPandemic/Zomboid/Mods/m3/f4.bin"].blob
    );

    // Unchanged pack folder: nothing published.
    let again = publish(&options(&fx, "r3")).unwrap();
    assert!(!again.published);
    assert!(again.unchanged);
    assert!(!site::manifest_path(&fx.site, "r3").exists());
    // Reusing a published release id is refused.
    let error = publish(&{
        let mut o = options(&fx, "r1");
        o.force = true;
        o
    })
    .unwrap_err();
    assert!(error.to_string().contains("already published"));
}

#[test]
fn dry_run_writes_nothing() {
    let fx = fixture();
    let mut dry = options(&fx, "r1");
    dry.dry_run = true;
    let summary = publish(&dry).unwrap();
    assert!(!summary.published);
    assert_eq!(summary.files, 22);
    assert!(snapshot(&fx.site).is_empty());
    assert_eq!(fs::read_dir(&fx.site).unwrap().count(), 0);

    publish(&options(&fx, "r1")).unwrap();
    put(&fx.pack, "mods/13thPandemic/extra.txt", b"extra");
    let before = snapshot(&fx.site);
    let mut dry = options(&fx, "r2");
    dry.dry_run = true;
    let summary = publish(&dry).unwrap();
    assert_eq!((summary.added, summary.new_blobs), (1, 1));
    assert_eq!(snapshot(&fx.site), before);
}

#[test]
fn failure_before_channel_swap_leaves_old_channel_valid() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    let channel_before = fs::read(site::channel_path(&fx.site)).unwrap();
    let (_, files_before) = reconstruct(&fx.site, &fx.verifying);

    put(&fx.pack, "mods/13thPandemic/mod.info", b"changed");
    let mut failing = options(&fx, "r2");
    failing.fail_before_channel = true;
    let error = publish(&failing).unwrap_err();
    assert!(error.to_string().contains("injected failure"));

    assert_eq!(
        fs::read(site::channel_path(&fx.site)).unwrap(),
        channel_before
    );
    let (manifest, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(manifest.release, "r1");
    assert_eq!(files, files_before);
    assert_eq!(site::read_history(&fx.site).unwrap().releases.len(), 1);

    // The lock was released. The failed run's manifest is never replaced: a retry with the
    // same release id is refused, and one with a new id succeeds.
    let error = publish(&options(&fx, "r2")).unwrap_err();
    assert!(
        error.to_string().contains("already has a manifest"),
        "{error:#}"
    );
    publish(&options(&fx, "r2b")).unwrap();
    let (manifest, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(manifest.release, "r2b");
    assert_eq!(files, source_files(&fx.pack));
}

#[test]
fn publish_refuses_a_channel_signed_by_another_key_and_invalid_paths() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    let other = keygen(&fx.site.parent().unwrap().join("other"), None).unwrap();
    let mut wrong = options(&fx, "r2");
    wrong.signing_key = other.key;
    wrong.force = true;
    let error = format!("{:#}", publish(&wrong).unwrap_err());
    assert!(error.contains("does not verify"), "{error}");

    put(&fx.pack, "mods/13thPandemic/bad:name.txt", b"x");
    put(&fx.pack, "mods/13thPandemic/AUX.lua", b"x");
    put(&fx.pack, "mods/13thPandemic/caf\u{e9}.txt", b"x");
    put(&fx.pack, "mods/13thPandemic/PROGRA~1/a.txt", b"x");
    let error = publish(&options(&fx, "r2")).unwrap_err().to_string();
    assert!(error.contains("4 path(s) cannot be published"), "{error}");
    assert!(error.contains("mods/13thPandemic/caf\u{e9}.txt"), "{error}");
    assert!(
        error.contains("mods/13thPandemic/PROGRA~1/a.txt"),
        "{error}"
    );
    assert!(error.contains("mods/13thPandemic/AUX.lua"), "{error}");
    assert!(error.contains("mods/13thPandemic/bad:name.txt"), "{error}");
}

#[test]
fn key_rotation_replaces_a_channel_signed_by_the_previous_key_only_when_named() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    let new = keygen(&fx.site.parent().unwrap().join("new-keys"), None).unwrap();
    let new_verifying = decode_public_key(&new.public_key).unwrap();
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m1/added.txt",
        b"new\n",
    );

    // Without the previous key: unchanged refusal, nothing written.
    let mut rotate = options(&fx, "r2");
    rotate.signing_key = new.key.clone();
    let error = format!("{:#}", publish(&rotate).unwrap_err());
    assert!(error.contains("--previous-public-key"), "{error}");
    reconstruct(&fx.site, &fx.verifying);

    // A wrong previous key is refused too.
    let unrelated = keygen(&fx.site.parent().unwrap().join("unrelated"), None).unwrap();
    rotate.previous_public_key = Some(unrelated.public_key.clone());
    let error = format!("{:#}", publish(&rotate).unwrap_err());
    assert!(error.contains("verifies neither"), "{error}");

    // The previous key as a .pub path (or base64) allows the replacement; the new channel is
    // signed by the new key only.
    let old_pub = fx.key.with_file_name("pack-signing.pub");
    assert!(old_pub.is_file());
    rotate.previous_public_key = Some(old_pub.to_string_lossy().into_owned());
    let summary = publish(&rotate).unwrap();
    assert!(summary.published);
    assert_eq!(summary.previous_release.as_deref(), Some("r1"));
    let (manifest, files) = reconstruct(&fx.site, &new_verifying);
    assert_eq!(manifest.release, "r2");
    assert_eq!(files, source_files(&fx.pack));
    let channel = fs::read(site::channel_path(&fx.site)).unwrap();
    assert!(parse_channel(&channel, &fx.verifying).is_err());

    // Afterwards the new key alone publishes normally; the old key is now refused.
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m1/added2.txt",
        b"newer\n",
    );
    let mut next = options(&fx, "r3");
    next.signing_key = new.key.clone();
    publish(&next).unwrap();
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m1/added3.txt",
        b"newest\n",
    );
    let error = format!("{:#}", publish(&options(&fx, "r4")).unwrap_err());
    assert!(error.contains("does not verify"), "{error}");
}

#[test]
fn publish_refuses_a_signing_key_or_key_files_inside_the_pack_folder() {
    let fx = fixture();
    // The signing key inside the pack folder (even outside mods/13thPandemic).
    let inside = fx.pack.join("keys");
    let keys = keygen(&inside, None).unwrap();
    let mut options_inside = options(&fx, "r1");
    options_inside.signing_key = keys.key.clone();
    let error = format!("{:#}", publish(&options_inside).unwrap_err());
    assert!(error.contains("inside the pack folder"), "{error}");
    assert!(!site::channel_path(&fx.site).exists());
    fs::remove_dir_all(&inside).unwrap();

    // Key-looking files in the pack content are listed and refused.
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/pack-signing.key",
        b"secret",
    );
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m1/server.PEM",
        b"secret",
    );
    put(&fx.pack, "mods/13thPandemic/cert.pfx", b"secret");
    put(&fx.pack, "mods/13thPandemic/id.p12", b"secret");
    let error = format!("{:#}", publish(&options(&fx, "r1")).unwrap_err());
    assert!(error.contains("4 file(s)"), "{error}");
    for path in [
        "mods/13thPandemic/Zomboid/pack-signing.key",
        "mods/13thPandemic/Zomboid/Mods/m1/server.PEM",
        "mods/13thPandemic/cert.pfx",
        "mods/13thPandemic/id.p12",
    ] {
        assert!(error.contains(path), "{path}: {error}");
    }
    assert!(!site::channel_path(&fx.site).exists());
}

#[test]
fn concurrent_publish_is_refused_by_the_site_lock() {
    let fx = fixture();
    let _held = crate::fsutil::SiteLock::acquire(&fx.site).unwrap();
    let error = publish(&options(&fx, "r1")).unwrap_err().to_string();
    assert!(error.contains("another pz13p-publish run"), "{error}");
}

#[test]
fn prune_keeps_every_pack_the_newest_releases_need() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    // m3 fills several packs on its own; dropping it makes those packs r1-only.
    fs::remove_dir_all(fx.pack.join("mods/13thPandemic/Zomboid/Mods/m3")).unwrap();
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m5/a.txt",
        &text(50, 4_000),
    );
    publish(&options(&fx, "r2")).unwrap();
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m5/b.txt",
        &noise(51, 9_000),
    );
    publish(&options(&fx, "r3")).unwrap();
    // Debris: an orphan pack, a stale temp file and a manifest from a failed publish.
    let orphan = format!("{}.pack", "ab".repeat(32));
    fs::write(fx.site.join("packs").join(&orphan), b"orphan").unwrap();
    fs::write(fx.site.join("packs/.x.pack.1.0.tmp"), b"partial").unwrap();

    let manifests: Vec<Manifest> = ["r2", "r3"]
        .iter()
        .map(|r| site::read_manifest(&fx.site, r, None).unwrap())
        .collect();

    let dry = prune(&fx.site, 2, true, false).unwrap();
    assert_eq!(dry.deleted_releases, ["r1"]);
    assert!(site::manifest_path(&fx.site, "r1").exists());

    let summary = prune(&fx.site, 2, false, false).unwrap();
    assert_eq!(summary.kept_releases, ["r2", "r3"]);
    assert_eq!(summary.deleted_releases, ["r1"]);
    assert!(summary.deleted_packs.contains(&"ab".repeat(32)));
    assert_eq!(summary.deleted_temp_files.len(), 1);
    assert!(!site::manifest_path(&fx.site, "r1").exists());
    // The orphan plus the m3-only packs are gone; r2/r3 still rebuild completely.
    assert!(
        summary.deleted_packs.len() >= 3,
        "{:?}",
        summary.deleted_packs
    );
    for manifest in &manifests {
        rebuild(&fx.site, manifest);
    }
    let (live, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(live.release, "r3");
    assert_eq!(files, source_files(&fx.pack));
    let releases: Vec<_> = site::read_history(&fx.site)
        .unwrap()
        .releases
        .into_iter()
        .map(|h| h.release)
        .collect();
    assert_eq!(releases, ["r2", "r3"]);

    // --keep 1 still keeps the live release, and refuses 0.
    prune(&fx.site, 1, false, false).unwrap();
    reconstruct(&fx.site, &fx.verifying);
    assert!(prune(&fx.site, 0, false, false).is_err());
}

#[test]
fn keygen_refuses_to_overwrite_and_restricts_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let files = keygen(dir.path(), None).unwrap();
    let key_text = fs::read_to_string(&files.key).unwrap();
    let key = decode_signing_key(&key_text).unwrap();
    assert_eq!(
        pack_core::encode_public_key(&key.verifying_key()),
        files.public_key
    );
    assert_eq!(
        fs::read_to_string(&files.public).unwrap().trim(),
        files.public_key
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&files.key).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let error = keygen(dir.path(), None).err().unwrap();
    assert!(error.to_string().contains("refusing to overwrite"));
    assert_eq!(
        fs::read_to_string(dir.path().join(KEY_FILE)).unwrap(),
        key_text
    );
}

#[test]
fn launcher_writes_installer_and_tauri_latest_json() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("nsis");
    let site_dir = dir.path().join("site");
    fs::create_dir_all(&site_dir).unwrap();
    let exe = "13th Pandemic Launcher_0.5.0_x64-setup.exe";
    put(&bundle, exe, &noise(7, 10_000));
    put(
        &bundle,
        &format!("{exe}.sig"),
        b"dW50cnVzdGVkIGNvbW1lbnQ=\n",
    );
    put(
        &bundle,
        "13th Pandemic Launcher_0.4.2_x64-setup.exe",
        b"old",
    );

    let summary = publish_launcher(&LauncherOptions {
        bundle: bundle.clone(),
        site: site_dir.clone(),
        version: "0.5.0".to_owned(),
        base_url: "https://cdn.example.net/".to_owned(),
        notes: "Self-hosted pack".to_owned(),
        force: false,
    })
    .unwrap();
    assert_eq!(
        fs::read(site_dir.join("launcher/0.5.0").join(exe)).unwrap(),
        noise(7, 10_000)
    );
    assert_eq!(
        fs::read_to_string(site_dir.join("launcher/0.5.0").join(format!("{exe}.sig"))).unwrap(),
        "dW50cnVzdGVkIGNvbW1lbnQ="
    );
    let latest: serde_json::Value =
        serde_json::from_slice(&fs::read(site_dir.join("launcher/latest.json")).unwrap()).unwrap();
    let object = latest.as_object().unwrap();
    let keys: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from(["version", "notes", "pub_date", "platforms"])
    );
    assert_eq!(latest["version"], "0.5.0");
    assert_eq!(latest["notes"], "Self-hosted pack");
    let pub_date = latest["pub_date"].as_str().unwrap();
    assert!(
        pub_date.len() == 20 && pub_date.ends_with('Z'),
        "{pub_date}"
    );
    let platforms = latest["platforms"].as_object().unwrap();
    assert_eq!(platforms.len(), 1);
    let win = &platforms["windows-x86_64"];
    assert_eq!(win.as_object().unwrap().len(), 2);
    assert_eq!(win["signature"], "dW50cnVzdGVkIGNvbW1lbnQ=");
    let url =
        "https://cdn.example.net/launcher/0.5.0/13th%20Pandemic%20Launcher_0.5.0_x64-setup.exe";
    assert_eq!(win["url"], url);
    assert_eq!(summary.url, url);

    // Missing signature and plain-HTTP base URLs are refused.
    fs::remove_file(bundle.join(format!("{exe}.sig"))).unwrap();
    let mut options = LauncherOptions {
        bundle,
        site: site_dir,
        version: "0.5.0".to_owned(),
        base_url: "https://cdn.example.net".to_owned(),
        notes: String::new(),
        force: false,
    };
    assert!(publish_launcher(&options).is_err());
    options.base_url = "http://cdn.example.net".to_owned();
    assert!(publish_launcher(&options)
        .unwrap_err()
        .to_string()
        .contains("https://"));
}

#[test]
fn a_pack_of_only_empty_files_publishes_with_no_packs() {
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("pack");
    let site_dir = dir.path().join("site");
    fs::create_dir_all(&site_dir).unwrap();
    put(&pack, "mods/13thPandemic/a.txt", b"");
    put(&pack, "mods/13thPandemic/b/c.txt", b"");
    let key = keygen(&dir.path().join("keys"), None).unwrap();
    let mut options = PublishOptions::new(pack, site_dir.clone(), key.key);
    options.release = Some("empty".to_owned());
    options.quiet = true;
    let summary = publish(&options).unwrap();
    assert!(summary.published && summary.new_packs.is_empty());
    let (manifest, files) = reconstruct(&site_dir, &decode_public_key(&key.public_key).unwrap());
    assert!(manifest.packs.is_empty());
    assert!(files.values().all(Vec::is_empty));
}

// ---- Review round 1 ----

fn history_releases(site_dir: &Path) -> Vec<String> {
    site::read_history(site_dir)
        .unwrap()
        .releases
        .into_iter()
        .map(|h| h.release)
        .collect()
}

/// r1 and r2 published (r2 live), then r3 fails before its channel swap.
fn site_with_orphan(fx: &Fixture) -> (Manifest, Manifest, Manifest) {
    publish(&options(fx, "r1")).unwrap();
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m5/a.txt",
        &text(50, 4_000),
    );
    publish(&options(fx, "r2")).unwrap();
    put(
        &fx.pack,
        "mods/13thPandemic/Zomboid/Mods/m6/orphan.bin",
        &noise(60, 9_000),
    );
    let mut failing = options(fx, "r3");
    failing.fail_before_channel = true;
    publish(&failing).unwrap_err();
    let read = |r: &str| site::read_manifest(&fx.site, r, None).unwrap();
    (read("r1"), read("r2"), read("r3"))
}

#[test]
fn prune_never_counts_orphan_manifests_toward_keep_and_deletes_them() {
    let fx = fixture();
    let (r1, r2, r3) = site_with_orphan(&fx);
    let r3_only: BTreeSet<String> = {
        let older: BTreeSet<&str> = r1
            .packs
            .iter()
            .chain(&r2.packs)
            .map(|p| p.id.as_str())
            .collect();
        r3.packs
            .iter()
            .filter(|p| !older.contains(p.id.as_str()))
            .map(|p| p.id.clone())
            .collect()
    };
    assert!(!r3_only.is_empty(), "the orphan wrote packs of its own");

    let dry = prune(&fx.site, 2, true, false).unwrap();
    assert_eq!(dry.kept_releases, ["r1", "r2"]);
    assert_eq!(dry.deleted_releases, ["r3"]);
    assert_eq!(dry.orphan_releases, ["r3"]);
    assert!(site::manifest_path(&fx.site, "r3").exists());

    let summary = prune(&fx.site, 2, false, false).unwrap();
    assert_eq!(summary.kept_releases, ["r1", "r2"]);
    assert_eq!(summary.deleted_releases, ["r3"]);
    assert!(summary.failed.is_empty());
    assert!(!site::manifest_path(&fx.site, "r3").exists());
    let deleted: BTreeSet<String> = summary.deleted_packs.iter().cloned().collect();
    assert_eq!(deleted, r3_only);
    rebuild(&fx.site, &r1);
    let (live, _) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(live.release, "r2");
    assert_eq!(history_releases(&fx.site), ["r1", "r2"]);

    // --keep 1 now drops r1 and keeps the live r2.
    let summary = prune(&fx.site, 1, false, false).unwrap();
    assert_eq!(
        (summary.kept_releases, summary.deleted_releases),
        (vec!["r2".to_owned()], vec!["r1".to_owned()])
    );
    reconstruct(&fx.site, &fx.verifying);
}

/// Without any history, prune never guesses from file times: it deletes no release or pack,
/// whatever the manifests' modification times say, until `--accept-history`.
#[test]
fn prune_without_history_deletes_nothing_until_accepted() {
    let fx = fixture();
    let (r1, _, _) = site_with_orphan(&fx);
    fs::remove_file(site::history_path(&fx.site)).unwrap();
    let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3_600);
    fs::File::options()
        .write(true)
        .open(site::manifest_path(&fx.site, "r1"))
        .unwrap()
        .set_modified(future)
        .unwrap();
    let before = pack_files(&fx.site);
    let summary = prune(&fx.site, 1, false, false).unwrap();
    assert_eq!(
        summary.history_incomplete.as_deref(),
        Some(site::HISTORY_MISSING)
    );
    assert_eq!(summary.kept_releases, ["r2"]);
    assert_eq!(summary.unlisted_releases, ["r1", "r3"]);
    assert!(summary.deleted_releases.is_empty() && summary.deleted_packs.is_empty());
    assert_eq!(pack_files(&fx.site), before);
    let history = site::read_history(&fx.site).unwrap();
    assert!(history.incomplete);
    assert_eq!(history_releases(&fx.site), ["r2"]);
    rebuild(&fx.site, &r1);
    reconstruct(&fx.site, &fx.verifying);
}

/// Makes `dir` read-only; returns false when that does not stop deletions (running as root).
#[cfg(unix)]
fn make_read_only(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    let probe = dir.join(".probe");
    if fs::write(&probe, b"x").is_ok() {
        let _ = fs::remove_file(probe);
        make_writable(dir);
        return false;
    }
    true
}

#[cfg(unix)]
fn make_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn prune_skips_files_it_cannot_delete_and_finishes_on_the_next_run() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    fs::remove_dir_all(fx.pack.join("mods/13thPandemic/Zomboid/Mods/m3")).unwrap();
    publish(&options(&fx, "r2")).unwrap();
    let r2 = site::read_manifest(&fx.site, "r2", None).unwrap();

    // A manifest that cannot be deleted keeps its packs and its history entry.
    let manifests = fx.site.join("manifests");
    if !make_read_only(&manifests) {
        eprintln!("skipped: running with permissions that ignore read-only folders");
        return;
    }
    let summary = prune(&fx.site, 1, false, false).unwrap();
    make_writable(&manifests);
    assert_eq!(summary.failed.len(), 1, "{:?}", summary.failed);
    assert!(summary.deleted_releases.is_empty());
    assert!(summary.deleted_packs.is_empty());
    assert!(site::manifest_path(&fx.site, "r1").exists());
    assert_eq!(history_releases(&fx.site), ["r1", "r2"]);
    rebuild(
        &fx.site,
        &site::read_manifest(&fx.site, "r1", None).unwrap(),
    );

    // Packs that cannot be deleted are skipped; the manifest and history still move on.
    let packs = fx.site.join("packs");
    assert!(make_read_only(&packs));
    let summary = prune(&fx.site, 1, false, false).unwrap();
    make_writable(&packs);
    assert_eq!(summary.deleted_releases, ["r1"]);
    assert!(!summary.failed.is_empty());
    assert!(summary.deleted_packs.is_empty());
    assert_eq!(history_releases(&fx.site), ["r2"]);
    rebuild(&fx.site, &r2);

    // The next run removes what was left.
    let summary = prune(&fx.site, 1, false, false).unwrap();
    assert!(summary.failed.is_empty());
    assert!(!summary.deleted_packs.is_empty());
    let (live, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(live.release, "r2");
    assert_eq!(files, source_files(&fx.pack));
}

fn launcher_bundle(dir: &Path, exe: &str, bytes: &[u8]) -> PathBuf {
    let bundle = dir.join("nsis");
    put(&bundle, exe, bytes);
    put(&bundle, &format!("{exe}.sig"), b"c2lnbmF0dXJl\n");
    bundle
}

fn launcher_options(bundle: &Path, site_dir: &Path, version: &str) -> LauncherOptions {
    LauncherOptions {
        bundle: bundle.to_path_buf(),
        site: site_dir.to_path_buf(),
        version: version.to_owned(),
        base_url: "https://cdn.example.net".to_owned(),
        notes: String::new(),
        force: false,
    }
}

#[test]
fn launcher_refuses_an_installer_named_for_another_version() {
    let dir = tempfile::tempdir().unwrap();
    let site_dir = dir.path().join("site");
    fs::create_dir_all(&site_dir).unwrap();
    let bundle = launcher_bundle(dir.path(), "PZ Launcher_0.5.0_x64-setup.exe", b"exe");
    let error = publish_launcher(&launcher_options(&bundle, &site_dir, "0.6.0"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("no installer for version 0.6.0"), "{error}");
    assert!(error.contains("PZ Launcher_0.5.0_x64-setup.exe"), "{error}");
    assert!(!site_dir.join("launcher").exists());
    // The matching version works.
    publish_launcher(&launcher_options(&bundle, &site_dir, "0.5.0")).unwrap();
    // A name without the `_<version>_` tag is refused even when it is the only one.
    let other = tempfile::tempdir().unwrap();
    let bundle = launcher_bundle(other.path(), "launcher-setup.exe", b"exe");
    assert!(publish_launcher(&launcher_options(&bundle, &site_dir, "0.7.0")).is_err());
}

#[test]
fn launcher_requires_a_semantic_version() {
    use crate::launcher::validate_version;
    for good in [
        "0.5.0",
        "1.2.3",
        "10.20.30",
        "1.0.0-beta.1",
        "1.0.0-rc-1",
        "0.0.0-0",
    ] {
        validate_version(good).unwrap_or_else(|e| panic!("{good}: {e}"));
    }
    for bad in [
        "",
        "1.0",
        "1",
        "1.0.0.0",
        "01.0.0",
        "1.02.0",
        "1.0.0-",
        "1.0.0-beta..1",
        "1.0.0-01",
        "1.0.0+build",
        "v1.0.0",
        "1.0.0-beta_1",
        "1.0.x",
    ] {
        assert!(validate_version(bad).is_err(), "{bad:?} accepted");
    }
}

#[test]
fn launcher_never_silently_replaces_a_published_version() {
    let dir = tempfile::tempdir().unwrap();
    let site_dir = dir.path().join("site");
    fs::create_dir_all(&site_dir).unwrap();
    let exe = "PZ Launcher_0.5.0_x64-setup.exe";
    let bundle = launcher_bundle(dir.path(), exe, b"first build");
    let options = launcher_options(&bundle, &site_dir, "0.5.0");
    publish_launcher(&options).unwrap();
    // An identical re-run succeeds (only latest.json is rewritten).
    publish_launcher(&options).unwrap();

    put(&bundle, exe, b"second build");
    let error = publish_launcher(&options).unwrap_err().to_string();
    assert!(error.contains("--force"), "{error}");
    let published = site_dir.join("launcher/0.5.0").join(exe);
    assert_eq!(fs::read(&published).unwrap(), b"first build");
    // A changed signature alone is also a different build.
    put(&bundle, exe, b"first build");
    put(&bundle, &format!("{exe}.sig"), b"b3RoZXI=\n");
    assert!(publish_launcher(&options).is_err());

    put(&bundle, exe, b"second build");
    let mut forced = options.clone();
    forced.force = true;
    publish_launcher(&forced).unwrap();
    assert_eq!(fs::read(&published).unwrap(), b"second build");
}

#[test]
fn keys_are_refused_inside_the_site() {
    let fx = fixture();
    // keygen into the site (explicit --site, or a folder that looks like a site) is refused.
    let error = keygen(&fx.site.join("keys"), Some(&fx.site))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("inside the site folder"), "{error}");
    assert!(!fx.site.join("keys").exists());
    publish(&options(&fx, "r1")).unwrap();
    let error = keygen(&fx.site.join("deep/keys"), None)
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("looks like a site"), "{error}");
    keygen(&fx.site.parent().unwrap().join("keys2"), Some(&fx.site)).unwrap();

    // publish refuses a signing key inside the site, through a differently spelled path too.
    let inside = fx.site.join("private");
    fs::create_dir_all(&inside).unwrap();
    fs::copy(&fx.key, inside.join("signing.txt")).unwrap();
    let mut opts = options(&fx, "r2");
    opts.force = true;
    opts.signing_key = fx.site.join("packs/../private/signing.txt");
    let error = publish(&opts).unwrap_err().to_string();
    assert!(error.contains("inside the site folder"), "{error}");
    fs::remove_dir_all(&inside).unwrap();

    // A stray key file anywhere in the site blocks publish and launcher.
    put(&fx.site, "launcher/old/pack-signing.key", b"secret");
    let mut opts = options(&fx, "r2");
    opts.force = true;
    let error = publish(&opts).unwrap_err().to_string();
    assert!(error.contains("contains key files"), "{error}");
    let bundle = launcher_bundle(
        fx.site.parent().unwrap(),
        "PZ Launcher_0.5.0_x64-setup.exe",
        b"exe",
    );
    let error = publish_launcher(&launcher_options(&bundle, &fx.site, "0.5.0"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("contains key files"), "{error}");
    assert!(!fx.site.join("launcher/0.5.0").exists());
}

#[test]
fn a_damaged_pack_of_the_same_size_is_never_reused() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    let public = fx.key.with_file_name(crate::keygen::PUBLIC_FILE);
    let public = public.to_str().unwrap().to_owned();
    let (first, _) = reconstruct(&fx.site, &fx.verifying);
    let flip = |id: &str| {
        let path = site::pack_path(&fx.site, id);
        let mut bytes = fs::read(&path).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0x55;
        fs::write(&path, bytes).unwrap();
    };

    // Live-manifest reuse: the damaged pack's blobs are stored again.
    flip(&first.packs[0].id);
    assert!(crate::verify::verify(&fx.site, &public).is_err());
    let mut again = options(&fx, "r2");
    again.force = true;
    publish(&again).unwrap();
    crate::verify::verify(&fx.site, &public).unwrap();
    let (_, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(files, source_files(&fx.pack));

    // store_pack: a fresh publish onto a site whose same-id pack file is damaged rewrites it.
    // With no live release every blob is new, packed exactly as in r1.
    let victim = first.packs[1].id.clone();
    flip(&victim);
    for dir in ["channel", "manifests", ".publisher"] {
        fs::remove_dir_all(fx.site.join(dir)).unwrap();
    }
    publish(&options(&fx, "r3")).unwrap();
    let (third, files) = reconstruct(&fx.site, &fx.verifying);
    assert!(third.packs.iter().any(|p| p.id == victim));
    assert_eq!(files, source_files(&fx.pack));
    crate::verify::verify(&fx.site, &public).unwrap();
}

// ---- Review round 2 ----

/// N-1 repro: r2 went live but its history entry was never written (publish died after the
/// channel swap). The next publish must count r2 as a real release, so prune keeps it.
#[test]
fn a_live_release_missing_from_history_is_reconciled_and_never_pruned_as_an_orphan() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    put(&fx.pack, "mods/13thPandemic/v2.txt", &noise(70, 9_000));
    publish(&options(&fx, "r2")).unwrap();
    let r2 = site::read_manifest(&fx.site, "r2", None).unwrap();
    // Simulate the crash window: r2 is live, history only has r1.
    let mut history = site::read_history(&fx.site).unwrap();
    history.releases.retain(|h| h.release != "r2");
    site::write_history(&fx.site, &history).unwrap();

    // prune alone (dry run) already counts the live r2 and writes nothing.
    let dry = prune(&fx.site, 3, true, false).unwrap();
    assert_eq!(dry.kept_releases, ["r1", "r2"]);
    assert!(dry.orphan_releases.is_empty());
    assert_eq!(history_releases(&fx.site), ["r1"]);

    put(&fx.pack, "mods/13thPandemic/v3.txt", &noise(71, 9_000));
    publish(&options(&fx, "r3")).unwrap();
    assert_eq!(history_releases(&fx.site), ["r1", "r2", "r3"]);
    let entry = site::read_history(&fx.site).unwrap().releases.remove(1);
    let channel_r2_sha =
        pack_core::sha256_hex(&fs::read(site::manifest_path(&fx.site, "r2")).unwrap());
    assert_eq!(entry.manifest_sha256, channel_r2_sha);

    let dry = prune(&fx.site, 3, true, false).unwrap();
    assert_eq!(dry.kept_releases, ["r1", "r2", "r3"]);
    assert!(dry.deleted_releases.is_empty() && dry.orphan_releases.is_empty());
    let summary = prune(&fx.site, 2, false, false).unwrap();
    assert_eq!(summary.kept_releases, ["r2", "r3"]);
    assert_eq!(summary.deleted_releases, ["r1"]);
    assert!(summary.orphan_releases.is_empty());
    rebuild(&fx.site, &r2);
}

/// prune on its own also puts the missing live release back (non-dry) before ranking.
#[test]
fn prune_reconciles_a_live_release_missing_from_history() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    put(&fx.pack, "mods/13thPandemic/v2.txt", &noise(72, 9_000));
    publish(&options(&fx, "r2")).unwrap();
    let mut history = site::read_history(&fx.site).unwrap();
    history.releases.truncate(1);
    site::write_history(&fx.site, &history).unwrap();
    let summary = prune(&fx.site, 5, false, false).unwrap();
    assert_eq!(summary.kept_releases, ["r1", "r2"]);
    assert_eq!(history_releases(&fx.site), ["r1", "r2"]);
}

/// Review round 3 (controller ruling): a lost history is never rebuilt from file times. The
/// next publish records only the live release, marks the history incomplete, and prune deletes
/// no release or pack (only temp leftovers) until `--accept-history`, which then prunes per the
/// listed history: unlisted manifests (a real older release and an orphan alike) are deleted.
#[test]
fn lost_history_with_an_orphan_and_a_real_older_release_waits_for_accept_history() {
    let fx = fixture();
    let (r1, r2, _o3) = site_with_orphan(&fx);
    fs::remove_file(site::history_path(&fx.site)).unwrap();
    put(&fx.pack, "mods/13thPandemic/v4.txt", &noise(74, 9_000));
    publish(&options(&fx, "r4")).unwrap();
    let history = site::read_history(&fx.site).unwrap();
    assert!(history.incomplete);
    assert_eq!(history.reason(), site::HISTORY_MISSING);
    assert_eq!(history_releases(&fx.site), ["r2", "r4"]);
    let raw = fs::read_to_string(site::history_path(&fx.site)).unwrap();
    assert!(raw.contains("\"incomplete\": true"), "{raw}");

    let leftover = fx.site.join("manifests").join(".leftover.tmp");
    fs::write(&leftover, b"x").unwrap();
    assert!(crate::fsutil::is_temp_name(".leftover.tmp"));
    let manifests_before = site::manifests_on_disk(&fx.site).unwrap();
    let packs_before = pack_files(&fx.site);

    for dry_run in [true, false] {
        let summary = prune(&fx.site, 2, dry_run, false).unwrap();
        assert_eq!(
            summary.history_incomplete.as_deref(),
            Some(site::HISTORY_MISSING)
        );
        assert_eq!(summary.kept_releases, ["r2", "r4"]);
        assert_eq!(summary.unlisted_releases, ["r1", "r3"]);
        assert!(summary.deleted_releases.is_empty() && summary.orphan_releases.is_empty());
        assert!(summary.deleted_packs.is_empty() && summary.freed_bytes == 0);
        assert_eq!(summary.deleted_temp_files, std::slice::from_ref(&leftover));
        assert_eq!(site::manifests_on_disk(&fx.site).unwrap(), manifests_before);
        assert_eq!(pack_files(&fx.site), packs_before);
    }
    assert!(
        !leftover.exists(),
        "a plain prune still removes temp leftovers"
    );
    assert!(site::read_history(&fx.site).unwrap().incomplete);
    // A later publish keeps the flag.
    put(&fx.pack, "mods/13thPandemic/v5.txt", &noise(75, 9_000));
    publish(&options(&fx, "r5")).unwrap();
    assert!(site::read_history(&fx.site).unwrap().incomplete);
    assert!(prune(&fx.site, 1, false, false)
        .unwrap()
        .deleted_releases
        .is_empty());

    // The owner checked the list and accepts it: prune now follows the listed history.
    let dry = prune(&fx.site, 2, true, true).unwrap();
    assert!(dry.accepted_history && dry.history_incomplete.is_none());
    assert_eq!(dry.kept_releases, ["r4", "r5"]);
    assert_eq!(dry.deleted_releases, ["r2", "r1", "r3"]);
    assert_eq!(dry.orphan_releases, ["r1", "r3"]);
    assert!(
        site::read_history(&fx.site).unwrap().incomplete,
        "dry run writes nothing"
    );

    let summary = prune(&fx.site, 3, false, true).unwrap();
    assert!(summary.accepted_history);
    assert_eq!(summary.kept_releases, ["r2", "r4", "r5"]);
    assert_eq!(summary.deleted_releases, ["r1", "r3"]);
    assert_eq!(summary.orphan_releases, ["r1", "r3"]);
    let history = site::read_history(&fx.site).unwrap();
    assert!(!history.incomplete && history.incomplete_reason.is_none());
    assert_eq!(history_releases(&fx.site), ["r2", "r4", "r5"]);
    rebuild(&fx.site, &r2);
    assert!(!site::manifest_path(&fx.site, &r1.release).exists());
    // Complete again: a plain prune works normally.
    let summary = prune(&fx.site, 2, false, false).unwrap();
    assert_eq!(summary.deleted_releases, ["r2"]);
    reconstruct(&fx.site, &fx.verifying);
}

/// An unparsable history is treated as lost: kept aside, replaced by the live release only,
/// marked incomplete.
#[test]
fn an_unreadable_history_is_kept_aside_and_marked_incomplete() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    put(&fx.pack, "mods/13thPandemic/v2.txt", &noise(76, 9_000));
    publish(&options(&fx, "r2")).unwrap();
    fs::write(site::history_path(&fx.site), b"{ not json").unwrap();
    let mut dry = options(&fx, "r3");
    dry.dry_run = true;
    put(&fx.pack, "mods/13thPandemic/v3.txt", &noise(77, 9_000));
    publish(&dry).unwrap();
    assert_eq!(
        fs::read(site::history_path(&fx.site)).unwrap(),
        b"{ not json"
    );

    publish(&options(&fx, "r3")).unwrap();
    let history = site::read_history(&fx.site).unwrap();
    assert!(history.incomplete);
    assert!(
        history.reason().starts_with(site::HISTORY_UNREADABLE),
        "{}",
        history.reason()
    );
    assert_eq!(history_releases(&fx.site), ["r2", "r3"]);
    let kept: Vec<_> = fs::read_dir(fx.site.join(".publisher"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("history.unreadable-")
        })
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read(&kept[0]).unwrap(), b"{ not json");
    assert!(prune(&fx.site, 1, false, false)
        .unwrap()
        .deleted_releases
        .is_empty());
    assert!(site::manifest_path(&fx.site, "r1").exists());
}

/// Histories written by earlier builds (a bare array) still load, as complete.
#[test]
fn a_legacy_array_history_still_loads() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    let history = site::read_history(&fx.site).unwrap();
    let legacy = serde_json::to_vec(&history.releases).unwrap();
    fs::write(site::history_path(&fx.site), legacy).unwrap();
    let loaded = site::read_history(&fx.site).unwrap();
    assert!(!loaded.incomplete);
    assert_eq!(loaded.releases, history.releases);
    let summary = prune(&fx.site, 1, false, false).unwrap();
    assert!(summary.history_incomplete.is_none());
}

/// O-1: a failure after the channel swap says the release IS LIVE, and is repaired next run.
#[test]
fn failure_after_channel_swap_reports_the_release_as_live() {
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    put(&fx.pack, "mods/13thPandemic/v2.txt", &noise(75, 9_000));
    let mut failing = options(&fx, "r2");
    failing.fail_after_channel = true;
    let error = publish(&failing).unwrap_err();
    let live = error
        .downcast_ref::<crate::publish::LiveButIncomplete>()
        .expect("typed post-swap error");
    assert_eq!(live.release, "r2");
    let text = error.to_string();
    assert!(
        text.contains("release r2 IS LIVE; post-publish bookkeeping failed: injected failure after channel swap; re-run publish or prune to reconcile"),
        "{text}"
    );
    // The channel really is r2, and the history does not have it yet.
    let (manifest, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(manifest.release, "r2");
    assert_eq!(files, source_files(&fx.pack));
    assert_eq!(history_releases(&fx.site), ["r1"]);
    // The lock was released; the next run (here a no-change publish) reconciles the history.
    // A dry run reports the gap but repairs nothing.
    let mut dry = options(&fx, "r3");
    dry.dry_run = true;
    assert!(!publish(&dry).unwrap().history_repaired);
    assert_eq!(history_releases(&fx.site), ["r1"]);
    let again = publish(&options(&fx, "r3")).unwrap();
    assert!(!again.published);
    assert!(again.unchanged && again.history_repaired);
    assert_eq!(history_releases(&fx.site), ["r1", "r2"]);
    // Once recorded, a further no-change publish has nothing to repair.
    assert!(!publish(&options(&fx, "r3")).unwrap().history_repaired);
    // An ordinary failure is not the typed error.
    let mut before = options(&fx, "r4");
    before.force = true;
    before.fail_before_channel = true;
    let error = publish(&before).unwrap_err();
    assert!(error
        .downcast_ref::<crate::publish::LiveButIncomplete>()
        .is_none());
}

/// O-3: `--dry-run` and the no-change path read no pack bytes. An unreadable live pack (same
/// size) does not stop them; a real publish that reuses it checks it and re-stores its blobs.
#[cfg(unix)]
#[test]
fn dry_run_and_no_change_never_open_the_live_packs() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    publish(&options(&fx, "r1")).unwrap();
    let (first, _) = reconstruct(&fx.site, &fx.verifying);
    let victim = site::pack_path(&fx.site, &first.packs[0].id);
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(&victim).is_ok() {
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o644)).unwrap();
        eprintln!("skipped: running with permissions that ignore file modes");
        return;
    }
    // No changes: nothing published, no pack read.
    let same = publish(&options(&fx, "r2")).unwrap();
    assert!(!same.published);
    // Dry run with a change: succeeds and counts every old blob as reused (size check only).
    put(&fx.pack, "mods/13thPandemic/v2.txt", &noise(76, 9_000));
    let mut dry = options(&fx, "r2");
    dry.dry_run = true;
    let summary = publish(&dry).unwrap();
    assert_eq!((summary.added, summary.new_blobs), (1, 1));
    assert!(!site::manifest_path(&fx.site, "r2").exists());

    // A real publish verifies what it reuses: the unreadable pack fails the check and its
    // blobs are stored again (into a new pack; the unreadable file is left alone or replaced).
    let summary = publish(&options(&fx, "r2")).unwrap();
    assert!(summary.published);
    assert!(summary.new_blobs > 1, "{}", summary.new_blobs);
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o644)).unwrap();
    let (second, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(second.release, "r2");
    assert_eq!(files, source_files(&fx.pack));
}

// ---- Review round 4 ----

fn ids(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// The single completeness rule publish and prune share (`site::history_gap`).
#[test]
fn history_gap_treats_an_empty_history_with_manifests_on_disk_as_incomplete() {
    use site::{history_gap, History, HistoryEntry, HistoryLoss};
    let empty = History::default();
    let listed = History {
        releases: vec![HistoryEntry {
            release: "r1".to_owned(),
            manifest_sha256: "0".repeat(64),
            published_at: "2026-01-01T00:00:00Z".to_owned(),
        }],
        ..History::default()
    };
    let missing = Some(&HistoryLoss::Missing);
    let unreadable = HistoryLoss::Unreadable {
        error: "bad".to_owned(),
        bytes: Vec::new(),
    };
    let disk = ids(&["r1", "r2"]);
    let none = BTreeSet::new();
    assert_eq!(
        history_gap(&empty, missing, &disk).as_deref(),
        Some(site::HISTORY_MISSING)
    );
    assert_eq!(
        history_gap(&empty, None, &disk).as_deref(),
        Some(site::HISTORY_EMPTY)
    );
    assert!(history_gap(&empty, Some(&unreadable), &none)
        .unwrap()
        .starts_with(site::HISTORY_UNREADABLE));
    // Nothing on disk: an empty history is simply a new site.
    assert_eq!(history_gap(&empty, missing, &none), None);
    assert_eq!(history_gap(&empty, None, &none), None);
    // A history that lists releases is trusted (unlisted manifests are orphans).
    assert_eq!(history_gap(&listed, None, &disk), None);
}

/// N-A: an empty history file (a legacy `[]`, or the current format with no releases) while
/// manifests exist is incomplete: prune deletes nothing, and publish marks it too.
#[test]
fn an_empty_history_file_with_manifests_on_disk_is_incomplete() {
    for empty in [&b"[]"[..], br#"{"incomplete": false, "releases": []}"#] {
        let fx = fixture();
        publish(&options(&fx, "r1")).unwrap();
        put(&fx.pack, "mods/13thPandemic/v2.txt", &noise(80, 9_000));
        publish(&options(&fx, "r2")).unwrap();
        fs::write(site::history_path(&fx.site), empty).unwrap();
        let packs_before = pack_files(&fx.site);

        let dry = prune(&fx.site, 1, true, false).unwrap();
        assert_eq!(dry.history_incomplete.as_deref(), Some(site::HISTORY_EMPTY));
        assert!(dry.deleted_releases.is_empty() && dry.deleted_packs.is_empty());
        assert_eq!(dry.kept_releases, ["r2"]);
        assert_eq!(dry.unlisted_releases, ["r1"]);
        assert_eq!(fs::read(site::history_path(&fx.site)).unwrap(), empty);

        let summary = prune(&fx.site, 1, false, false).unwrap();
        assert!(summary.deleted_releases.is_empty() && summary.deleted_packs.is_empty());
        assert!(site::manifest_path(&fx.site, "r1").exists());
        assert_eq!(pack_files(&fx.site), packs_before);
        let history = site::read_history(&fx.site).unwrap();
        assert!(history.incomplete);
        assert_eq!(history.reason(), site::HISTORY_EMPTY);
        assert_eq!(history_releases(&fx.site), ["r2"]);

        // publish applies the same rule on its own.
        fs::write(site::history_path(&fx.site), empty).unwrap();
        put(&fx.pack, "mods/13thPandemic/v3.txt", &noise(81, 9_000));
        publish(&options(&fx, "r3")).unwrap();
        let history = site::read_history(&fx.site).unwrap();
        assert!(history.incomplete);
        assert_eq!(history.reason(), site::HISTORY_EMPTY);
        assert_eq!(history_releases(&fx.site), ["r2", "r3"]);
    }
}

/// N-B: history and channel both lost. publish marks the history incomplete exactly as prune
/// would, so the older real releases are never deleted as orphans.
#[test]
fn publish_marks_a_missing_history_incomplete_even_without_a_channel() {
    let fx = fixture();
    publish(&options(&fx, "r2")).unwrap();
    put(&fx.pack, "mods/13thPandemic/v3.txt", &noise(82, 9_000));
    publish(&options(&fx, "r3")).unwrap();
    fs::remove_file(site::history_path(&fx.site)).unwrap();
    fs::remove_file(site::channel_path(&fx.site)).unwrap();

    put(&fx.pack, "mods/13thPandemic/v4.txt", &noise(83, 9_000));
    publish(&options(&fx, "r4")).unwrap();
    let history = site::read_history(&fx.site).unwrap();
    assert!(history.incomplete);
    assert_eq!(history.reason(), site::HISTORY_MISSING);
    assert_eq!(history_releases(&fx.site), ["r4"]);

    for dry_run in [true, false] {
        let summary = prune(&fx.site, 5, dry_run, false).unwrap();
        assert_eq!(
            summary.history_incomplete.as_deref(),
            Some(site::HISTORY_MISSING)
        );
        assert!(summary.deleted_releases.is_empty() && summary.orphan_releases.is_empty());
        assert_eq!(summary.unlisted_releases, ["r2", "r3"]);
    }
    assert!(site::manifest_path(&fx.site, "r2").exists());
    assert!(site::manifest_path(&fx.site, "r3").exists());
}

/// O-a: `--accept-history` in the run that first finds the history incomplete is ignored: the
/// list is printed, the flag saved, nothing (not even a temp file) deleted. Only a later run,
/// after the owner has seen the list, accepts it.
#[test]
fn accept_history_needs_the_incomplete_flag_saved_by_an_earlier_run() {
    let fx = fixture();
    site_with_orphan(&fx);
    fs::remove_file(site::history_path(&fx.site)).unwrap();
    let leftover = fx.site.join("manifests").join(".leftover.tmp");
    fs::write(&leftover, b"x").unwrap();
    let manifests_before = site::manifests_on_disk(&fx.site).unwrap();
    let packs_before = pack_files(&fx.site);

    // Dry run: refused, and nothing is saved, so a real run still has to come first.
    let dry = prune(&fx.site, 1, true, true).unwrap();
    assert!(dry.accept_refused && !dry.accepted_history);
    assert_eq!(
        dry.history_incomplete.as_deref(),
        Some(site::HISTORY_MISSING)
    );
    assert_eq!(dry.unlisted_releases, ["r1", "r3"]);
    assert!(dry.deleted_releases.is_empty() && dry.deleted_temp_files.is_empty());
    assert!(!site::history_path(&fx.site).exists());

    let first = prune(&fx.site, 1, false, true).unwrap();
    assert!(first.accept_refused && !first.accepted_history);
    assert!(first.deleted_releases.is_empty() && first.deleted_packs.is_empty());
    assert!(first.deleted_temp_files.is_empty() && leftover.exists());
    assert_eq!(site::manifests_on_disk(&fx.site).unwrap(), manifests_before);
    assert_eq!(pack_files(&fx.site), packs_before);
    let history = site::read_history(&fx.site).unwrap();
    assert!(history.incomplete, "the flag is saved for the next run");

    // The flag was saved by the run above: now the acceptance takes effect.
    let second = prune(&fx.site, 1, false, true).unwrap();
    assert!(second.accepted_history && !second.accept_refused);
    assert_eq!(second.kept_releases, ["r2"]);
    assert_eq!(second.deleted_releases, ["r1", "r3"]);
    assert!(!site::read_history(&fx.site).unwrap().incomplete);
    reconstruct(&fx.site, &fx.verifying);
}

/// O-a with an unreadable history: the same-run `--accept-history` is refused too.
#[test]
fn accept_history_is_refused_in_the_run_that_finds_an_unreadable_history() {
    let fx = fixture();
    site_with_orphan(&fx);
    fs::write(site::history_path(&fx.site), b"garbage").unwrap();
    let summary = prune(&fx.site, 1, false, true).unwrap();
    assert!(summary.accept_refused);
    assert!(summary.deleted_releases.is_empty());
    assert!(site::manifest_path(&fx.site, "r1").exists());
    assert!(site::read_history(&fx.site).unwrap().incomplete);
}

/// O-b: `--release` never replaces an existing manifest, whatever the history says.
#[test]
fn publish_refuses_a_release_id_whose_manifest_exists() {
    let fx = fixture();
    let (_, _, r3) = site_with_orphan(&fx);
    let r3_path = site::manifest_path(&fx.site, "r3");
    let r1_path = site::manifest_path(&fx.site, "r1");
    let before = (fs::read(&r1_path).unwrap(), fs::read(&r3_path).unwrap());
    put(&fx.pack, "mods/13thPandemic/v9.txt", &noise(84, 9_000));
    // Complete history: r3 is an orphan, its id is still not reusable.
    for dry_run in [true, false] {
        let mut o = options(&fx, "r3");
        o.dry_run = dry_run;
        let error = publish(&o).unwrap_err();
        assert!(
            error.to_string().contains("already has a manifest"),
            "{error:#}"
        );
    }
    // Incomplete history: r1 is a real release the history no longer lists.
    fs::remove_file(site::history_path(&fx.site)).unwrap();
    let error = publish(&options(&fx, "r1")).unwrap_err();
    assert!(
        error.to_string().contains("already has a manifest"),
        "{error:#}"
    );
    assert_eq!(
        (fs::read(&r1_path).unwrap(), fs::read(&r3_path).unwrap()),
        before
    );
    assert_eq!(site::read_manifest(&fx.site, "r3", None).unwrap(), r3);
    let (live, _) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(live.release, "r2");
}

/// Round 5 (O-a residual): publish prints the same list of manifests not in the history that
/// prune prints (one shared function), so the owner has seen it before `--accept-history`.
#[test]
fn publish_lists_the_same_unlisted_manifests_as_prune() {
    let fx = fixture();
    site_with_orphan(&fx);
    fs::remove_file(site::history_path(&fx.site)).unwrap();
    put(&fx.pack, "mods/13thPandemic/v5.txt", &noise(90, 9_000));

    let mut dry = options(&fx, "r4");
    dry.dry_run = true;
    let published = publish(&dry).unwrap();
    let pruned = prune(&fx.site, 1, true, false).unwrap();
    assert_eq!(published.unlisted_releases, ["r1", "r3"]);
    assert_eq!(published.unlisted_releases, pruned.unlisted_releases);

    // A complete history lists nothing.
    publish(&options(&fx, "r4")).unwrap();
    let mut o = options(&fx, "r5");
    o.force = true;
    fs::write(
        site::history_path(&fx.site),
        br#"{"releases": [{"release": "r4", "manifest_sha256": "x", "published_at": "y"}]}"#,
    )
    .unwrap();
    assert!(publish(&o).unwrap().unlisted_releases.is_empty());

    let text = site::incomplete_listing(&["r2".to_owned()], &["r1".to_owned(), "r3".to_owned()]);
    assert!(text.contains("Releases in the history: r2."), "{text}");
    assert!(
        text.contains("Manifests not in the history (kept): r1, r3."),
        "{text}"
    );
    let none = site::incomplete_listing(&[], &[]);
    assert!(
        none.contains("history: none.") && none.contains("(kept): none."),
        "{none}"
    );
}

/// Round 5 (O-b residual): the publisher never creates a release id with upper case.
#[test]
fn publish_refuses_upper_case_release_ids() {
    let fx = fixture();
    for dry_run in [true, false] {
        let mut o = options(&fx, "R1");
        o.dry_run = dry_run;
        let error = publish(&o).unwrap_err();
        assert!(error.to_string().contains("upper-case"), "{error:#}");
        assert!(error.to_string().contains("\"r1\""), "{error:#}");
    }
    assert_eq!(fs::read_dir(&fx.site).unwrap().count(), 0);
    assert!(site::check_new_release_id("r1-b_2.x").is_ok());
    assert!(site::check_new_release_id("20261111-120000").is_ok());
    assert!(site::check_new_release_id("rC").is_err());
    // pack-core still accepts upper case (older sites).
    assert!(pack_core::validate_release_id("R1").is_ok());
}

/// Round 5 (O-b residual): release ids compare ignoring ASCII case (history, manifests on
/// disk, orphans), so `r1` and `R1` can never coexist and a manifest is never replaced on NTFS.
#[test]
fn release_ids_compare_ignoring_case() {
    let fx = fixture();
    site_with_orphan(&fx);
    // An older publisher recorded r1 as `R1`, and left the orphan as `R3.json.zst`.
    let history = fs::read_to_string(site::history_path(&fx.site)).unwrap();
    fs::write(
        site::history_path(&fx.site),
        history.replace("\"r1\"", "\"R1\""),
    )
    .unwrap();
    assert_eq!(history_releases(&fx.site), ["R1", "r2"]);
    fs::rename(
        site::manifest_path(&fx.site, "r3"),
        site::manifest_path(&fx.site, "R3"),
    )
    .unwrap();
    put(&fx.pack, "mods/13thPandemic/v6.txt", &noise(91, 9_000));

    let error = publish(&options(&fx, "r1")).unwrap_err();
    assert!(error.to_string().contains("already published"), "{error:#}");
    let error = publish(&options(&fx, "r3")).unwrap_err();
    assert!(
        error.to_string().contains("already has a manifest"),
        "{error:#}"
    );
    assert!(error.to_string().contains("R3.json.zst"), "{error:#}");

    let history = site::read_history(&fx.site).unwrap();
    assert!(history.contains("r1") && history.contains("R2"));
    let on_disk = site::manifests_on_disk(&fx.site).unwrap();
    let ranking = site::rank_releases(&on_disk, &history, Some("R2"));
    assert_eq!(ranking.ranked, ["r1", "r2"]);
    assert_eq!(ranking.orphans, ["R3"]);

    // Prune treats `R1` in the history as the real release r1, not as an orphan.
    let summary = prune(&fx.site, 1, false, false).unwrap();
    assert_eq!(summary.kept_releases, ["r2"]);
    assert_eq!(summary.deleted_releases, ["r1", "R3"]);
    assert_eq!(summary.orphan_releases, ["R3"]);
    assert_eq!(history_releases(&fx.site), ["r2"]);
    reconstruct(&fx.site, &fx.verifying);
}

#[cfg(unix)]
#[test]
fn prune_refuses_two_manifests_that_differ_only_in_case() {
    // Only possible on a case-sensitive file system: `r3.json.zst` and `R3.json.zst` side by
    // side are the same release id to every other comparison, so prune cannot tell which one
    // to keep. It must refuse before deleting anything.
    let fx = fixture();
    site_with_orphan(&fx);
    fs::copy(
        site::manifest_path(&fx.site, "r3"),
        site::manifest_path(&fx.site, "R3"),
    )
    .unwrap();
    let before = snapshot(&fx.site);
    let error = prune(&fx.site, 1, false, false).unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("R3.json.zst"), "{message}");
    assert!(message.contains("r3.json.zst"), "{message}");
    assert!(message.contains("differ only in case"), "{message}");
    assert_eq!(snapshot(&fx.site), before);
    let error = prune(&fx.site, 1, true, false).unwrap_err();
    assert!(format!("{error:#}").contains("differ only in case"));
}

#[test]
fn files_above_the_stream_threshold_are_encoded_from_the_file_and_round_trip() {
    let fx = fixture();
    // Every non-empty file is streamed: both codecs, shared content and pack rolling go
    // through the chunked encoder.
    let mut streamed = options(&fx, "r1");
    streamed.stream_encode_bytes = 1;
    let summary = publish(&streamed).unwrap();
    assert!(summary.published);
    assert_eq!(summary.new_blobs, 19);
    let (manifest, files) = reconstruct(&fx.site, &fx.verifying);
    assert_eq!(files, source_files(&fx.pack));
    let codecs: BTreeSet<_> = manifest.files.iter().map(|f| f.blob.codec).collect();
    assert_eq!(codecs.len(), 2, "noise stays raw, text compresses");

    // The in-memory encoder makes the same codec choices for the same files.
    let fx2 = fixture();
    publish(&options(&fx2, "r1")).unwrap();
    let (in_memory, _) = reconstruct(&fx2.site, &fx2.verifying);
    let choices = |m: &Manifest| -> BTreeMap<String, pack_core::Codec> {
        m.files
            .iter()
            .map(|f| (f.path.clone(), f.blob.codec))
            .collect()
    };
    assert_eq!(choices(&manifest), choices(&in_memory));
}

/// `(label, files, total files, bytes, total bytes)`.
type Sample = (&'static str, u64, u64, u64, u64);

/// Collects everything a GUI observer receives.
#[derive(Default)]
struct Recorder {
    labels: std::sync::Mutex<Vec<Sample>>,
    notes: std::sync::Mutex<Vec<String>>,
    stages: std::sync::Mutex<Vec<&'static str>>,
}

impl crate::observe::Observer for Recorder {
    fn progress(&self, update: &crate::observe::ProgressUpdate) {
        self.labels.lock().unwrap().push((
            update.label,
            update.files,
            update.total_files,
            update.bytes,
            update.total_bytes,
        ));
    }
    fn note(&self, text: &str) {
        self.notes.lock().unwrap().push(text.to_owned());
    }
    fn stage(&self, stage: &'static str) {
        self.stages.lock().unwrap().push(stage);
    }
}

#[test]
fn an_observer_gets_progress_notes_stages_and_the_changed_paths() {
    use crate::observe::{stage, ObserverHandle};
    let fx = fixture();
    let recorder = std::sync::Arc::new(Recorder::default());
    let handle = ObserverHandle(recorder.clone());
    let mut first = options(&fx, "r1");
    first.observer = Some(handle.clone());
    let summary = publish(&first).unwrap();
    assert!(summary.published);
    assert_eq!(summary.added_paths.len(), summary.files);
    assert_eq!(summary.layout, Some(crate::scan::Layout::InstallRoot));
    assert_eq!(summary.pack_dir, fx.pack.join("mods/13thPandemic"));
    assert_eq!(
        *recorder.stages.lock().unwrap(),
        [
            stage::WRITING_MANIFEST,
            stage::SWITCHING_CHANNEL,
            stage::BOOKKEEPING
        ]
    );
    let labels = recorder.labels.lock().unwrap().clone();
    // The last sample of each phase is complete.
    let last = |label: &str| *labels.iter().rev().find(|l| l.0 == label).unwrap();
    let hashing = last("hashing");
    assert_eq!((hashing.1, hashing.3), (hashing.2, hashing.4));
    assert_eq!(hashing.1, summary.files as u64);
    let compressing = last("compressing");
    assert_eq!(compressing.1, summary.new_blobs as u64);
    // Quiet runs still forward their notes to the observer.
    assert!(recorder
        .notes
        .lock()
        .unwrap()
        .iter()
        .any(|n| n.starts_with("Pack folder: ") && n.contains("install-root layout")));

    let base = fx.pack.join("mods/13thPandemic");
    fs::write(base.join("mod.info"), b"changed\n").unwrap();
    fs::remove_file(base.join("Zomboid/Mods/m3/f7.bin")).unwrap();
    put(&fx.pack, "mods/13thPandemic/new.txt", b"new");
    let mut dry = options(&fx, "r2");
    dry.dry_run = true;
    let summary = publish(&dry).unwrap();
    assert!(!summary.unchanged);
    assert_eq!(summary.added_paths, ["mods/13thPandemic/new.txt"]);
    assert_eq!(summary.changed_paths, ["mods/13thPandemic/mod.info"]);
    assert_eq!(
        summary.removed_paths,
        ["mods/13thPandemic/Zomboid/Mods/m3/f7.bin"]
    );
    assert_eq!((summary.added, summary.changed, summary.removed), (1, 1, 1));

    recorder.labels.lock().unwrap().clear();
    let verified = crate::verify::verify_observed(
        &fx.site,
        &pack_core::encode_public_key(&fx.verifying),
        Some(handle),
    )
    .unwrap();
    let labels = recorder.labels.lock().unwrap().clone();
    let done = labels.last().unwrap();
    assert_eq!(done.0, "verifying");
    assert_eq!(
        (done.1, done.3),
        (verified.packs as u64, verified.pack_bytes)
    );
}
