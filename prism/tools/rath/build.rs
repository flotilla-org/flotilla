fn main() {
    if cfg!(feature = "live") && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        for path in ["/opt/homebrew/lib", "/usr/local/lib"] {
            if std::path::Path::new(path).join("libSDL2.dylib").exists() {
                println!("cargo:rustc-link-search=native={path}");
                break;
            }
        }
    }
}
