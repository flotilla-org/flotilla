fn main() {
    #[cfg(feature = "display")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/receipts.m");
        cc::Build::new()
            .file("src/receipts.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("prism_probe");
    }
}
