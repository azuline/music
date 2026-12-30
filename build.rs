//! Points the web app at the browser bundle that it embeds.
//!
//! `make web` builds the bundle into `web/dist/`, which is not committed. A build without it (a
//! plain `cargo build` in a fresh checkout) embeds a page that says how to build it, so that the
//! Rust code always compiles.

use std::path::PathBuf;
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=web/dist");
    if env::var_os("CARGO_FEATURE_WEB").is_none() {
        return;
    }
    let dist = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("web/dist");
    let bundle = if dist.join("index.html").exists() {
        dist
    } else {
        let placeholder = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("web-placeholder");
        fs::create_dir_all(&placeholder).unwrap();
        fs::write(
            placeholder.join("index.html"),
            "<!doctype html><meta charset=\"utf-8\"><title>Music</title>\
             <p>This build of Music does not include the web app. Build it with <code>make build</code>.</p>",
        )
        .unwrap();
        placeholder
    };
    println!("cargo:rustc-env=MUSIC_WEB_BUNDLE={}", bundle.display());
}
