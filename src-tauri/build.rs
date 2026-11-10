fn main() {
    warn_on_plain_http_release();
    tauri_build::build()
}

/// A release binary refuses a plain `http://` pack base URL at runtime (`distribution.rs`);
/// flag it at build time too, so a staging `distribution.json` is noticed before shipping.
fn warn_on_plain_http_release() {
    println!("cargo:rerun-if-changed=distribution.json");
    if std::env::var("PROFILE").as_deref() != Ok("release") {
        return;
    }
    let Ok(text) = std::fs::read_to_string("distribution.json") else {
        return;
    };
    let plain_http = text
        .split("\"base_url\"")
        .nth(1)
        .and_then(|rest| rest.split('"').nth(1))
        .is_some_and(|url| url.to_ascii_lowercase().starts_with("http://"));
    if plain_http {
        println!(
            "cargo:warning=distribution.json base_url uses plain http://; this release build will refuse to sync until it is https://"
        );
    }
}
