//! `pz13p-publish`: writes the self-hosted pack into a static web root (`--site`).
//!
//! Nothing here touches the network. The site is a local or UNC folder that a static web server
//! (Caddy on the owner's Windows server) serves over HTTPS with Range support. Write order keeps
//! readers safe: packs, then the manifest, then the signed channel replaced atomically last.

pub mod config;
pub mod fsutil;
pub mod keygen;
pub mod launcher;
pub mod observe;
pub mod prune;
pub mod publish;
pub mod scan;
pub mod site;
pub mod verify;

#[cfg(test)]
mod tests;
