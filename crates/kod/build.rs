use std::env;
use std::path::Path;

use rune_update::win_install::resources::{Resources, embed};

/// Puts the icon and the version in `kod.exe`.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = Path::new("../../assets/icon/kod.ico");
    let version = env!("CARGO_PKG_VERSION");
    let resources = Resources::new(icon, Path::new("kod.manifest"), "kod.exe", version);
    if let Err(e) = embed(&resources.names("kod", "kod", "Rakun Labs")) {
        panic!("{e}");
    }
}
