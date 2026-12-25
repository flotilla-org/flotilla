fn main() {
    #[cfg(feature = "display")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/live/display.m");
        cc::Build::new()
            .file("src/live/display.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("helm_display");
    }
}
