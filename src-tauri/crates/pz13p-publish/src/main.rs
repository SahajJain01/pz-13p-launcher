use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use pz13p_publish::config::PublishConfig;
use pz13p_publish::fsutil::human_bytes;
use pz13p_publish::launcher::{publish_launcher, LauncherOptions};
use pz13p_publish::publish::{publish, LiveButIncomplete, PublishOptions};
use pz13p_publish::{keygen, prune, verify};

/// Publish the 13th Pandemic pack and launcher updates into a static web root.
#[derive(Parser)]
#[command(name = "pz13p-publish", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create the pack-signing keypair (pack-signing.key + pack-signing.pub) in --out.
    Keygen {
        /// Folder for the key files (keep it off the web root and back it up).
        #[arg(long)]
        out: PathBuf,
        /// The site web root; --out inside it is refused. (A folder that looks like a site is
        /// always refused.)
        #[arg(long)]
        site: Option<PathBuf>,
    },
    /// Publish the pack folder as a new release.
    Publish {
        /// publish.toml with pack/site/signing_key/seed_globs; flags override it.
        #[arg(long)]
        config: Option<PathBuf>,
        /// Folder containing mods\13thPandemic (install root or Workshop item), or the
        /// 13thPandemic folder itself.
        #[arg(long)]
        pack: Option<PathBuf>,
        /// Web root folder served by Caddy (local or UNC path).
        #[arg(long)]
        site: Option<PathBuf>,
        /// pack-signing.key from `keygen`.
        #[arg(long)]
        signing_key: Option<PathBuf>,
        /// Pack key rotation only: the previous pack public key (its pack-signing.pub, or the
        /// base64 key). Lets this publish replace a live channel signed by that key; otherwise
        /// such a channel is refused. See docs/publishing.md, "Changing the pack key".
        #[arg(long)]
        previous_public_key: Option<String>,
        /// Release id (default: UTC time, YYYYMMDD-HHMMSS). Lower case only. Must be new: an id
        /// already published or with a manifest on disk (compared ignoring case) is refused.
        #[arg(long)]
        release: Option<String>,
        /// Glob of files installed as `seed` (only when missing); repeat for more. Replaces the
        /// configured/default list.
        #[arg(long = "seed-glob")]
        seed_globs: Vec<String>,
        /// Scan, hash and report; write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Publish even when nothing changed since the live release.
        #[arg(long)]
        force: bool,
        /// No progress output.
        #[arg(long)]
        quiet: bool,
    },
    /// Publish a launcher installer (Tauri NSIS *-setup.exe + .sig) for self-update.
    Launcher {
        /// Folder with the *-setup.exe and its .sig (target/release/bundle/nsis, or
        /// target/debug/bundle/nsis for a `tauri build --debug` staging build).
        #[arg(long)]
        bundle: PathBuf,
        #[arg(long)]
        site: PathBuf,
        /// Launcher version, e.g. 0.5.0.
        #[arg(long)]
        version: String,
        /// Public base URL of the site, e.g. https://cdn.13thpandemic.net
        #[arg(long)]
        base_url: String,
        /// Release notes shown in the update prompt.
        #[arg(long, default_value = "")]
        notes: String,
        /// Replace an existing, different installer already published under this version.
        #[arg(long)]
        force: bool,
    },
    /// Check the live release on a site end to end (signature, manifest, packs, every file).
    Verify {
        #[arg(long)]
        site: PathBuf,
        /// pack-signing.pub, or the base64 public key itself.
        #[arg(long)]
        public_key: String,
    },
    /// Delete manifests and packs not needed by the newest N releases.
    Prune {
        #[arg(long)]
        site: PathBuf,
        #[arg(long)]
        keep: usize,
        /// Report what would be deleted; delete nothing.
        #[arg(long)]
        dry_run: bool,
        /// Accept an incomplete publish history (lost, unreadable or empty) as complete: releases
        /// it does not list are treated as never published and deleted. Only takes effect once an
        /// earlier run saved the incomplete mark (and printed the list); otherwise it is ignored.
        #[arg(long)]
        accept_history: bool,
    },
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Keygen { out, site } => {
            let files = keygen::keygen(&out, site.as_deref())?;
            println!("Wrote {}", files.key.display());
            println!("Wrote {}", files.public.display());
            if let Some(warning) = files.permission_warning {
                eprintln!("warning: {warning}");
            }
            println!("Public key (an entry of pack_public_keys in distribution.json):");
            println!("{}", files.public_key);
            println!("Back up the .key file somewhere safe and never put it in the web root.");
        }
        Command::Publish {
            config,
            pack,
            site,
            signing_key,
            previous_public_key,
            release,
            seed_globs,
            dry_run,
            force,
            quiet,
        } => {
            let config = match &config {
                Some(path) => PublishConfig::load(path)?,
                None => PublishConfig::default(),
            };
            let pack = pack
                .or(config.pack)
                .context("missing --pack (or `pack` in publish.toml)")?;
            let site = site
                .or(config.site)
                .context("missing --site (or `site` in publish.toml)")?;
            let signing_key = signing_key
                .or(config.signing_key)
                .context("missing --signing-key (or `signing_key` in publish.toml)")?;
            let mut options = PublishOptions::new(pack, site, signing_key);
            options.previous_public_key = previous_public_key.or(config.previous_public_key);
            options.release = release;
            if !seed_globs.is_empty() {
                options.seed_globs = seed_globs;
            } else if let Some(globs) = config.seed_globs {
                options.seed_globs = globs;
            }
            options.dry_run = dry_run;
            options.force = force;
            options.quiet = quiet;
            let start = Instant::now();
            let summary = publish(&options)?;
            summary.print();
            println!("  took {:.1}s", start.elapsed().as_secs_f64());
        }
        Command::Launcher {
            bundle,
            site,
            version,
            base_url,
            notes,
            force,
        } => {
            let summary = publish_launcher(&LauncherOptions {
                bundle,
                site,
                version,
                base_url,
                notes,
                force,
            })?;
            println!("Wrote {}", summary.installer.display());
            println!("Wrote {} -> {}", summary.latest.display(), summary.url);
        }
        Command::Verify { site, public_key } => {
            let summary = verify::verify(&site, &public_key)?;
            println!(
                "Release {} verified: {} files ({}), {} packs ({})",
                summary.release,
                summary.files,
                human_bytes(summary.bytes),
                summary.packs,
                human_bytes(summary.pack_bytes)
            );
        }
        Command::Prune {
            site,
            keep,
            dry_run,
            accept_history,
        } => {
            let summary = prune::prune(&site, keep, dry_run, accept_history)?;
            summary.print(dry_run);
            if !summary.failed.is_empty() {
                bail!(
                    "{} file(s) could not be deleted (in use?); everything else was pruned. Run prune again later",
                    summary.failed.len()
                );
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            // The new release went live but its bookkeeping failed: a distinct code so scripts
            // do not tell the operator that nothing changed for players.
            if error.downcast_ref::<LiveButIncomplete>().is_some() {
                ExitCode::from(LiveButIncomplete::EXIT_CODE)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
