use std::path::Path;

fn main() {
    let build = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/build");
    println!("cargo::rerun-if-changed={}", build.display());
    let embeds = std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_none();
    if embeds && !build.join("index.html").is_file() {
        println!(
            "cargo::error=web/build/index.html is missing; release builds embed the web UI, so run `make web` first"
        );
    }
}
