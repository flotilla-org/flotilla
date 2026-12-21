//! Offline Slang portability check. See BOUNDARIES.md.
use std::{
    env, fs,
    path::Path,
    process::{self, Command},
};
use wgpu::naga::{
    front::wgsl,
    valid::{Capabilities, ValidationFlags, Validator},
    ShaderStage,
};

fn main() {
    let compiler = env::var_os("SLANGC").unwrap_or_else(|| "slangc".into());
    let shaders = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../native/src/shaders");
    // Without an explicit output, slangc concatenates separate modules for the two stages.
    let dir = env::temp_dir().join(format!("wheelhouse-wgsl-{}", process::id()));
    fs::create_dir(&dir).expect("create shader output directory");
    let target = dir.join("module.wgsl");
    for name in ["blur", "composite", "finalize", "finalize_alpha", "mesh", "rect"] {
        let output = Command::new(&compiler)
            .arg(shaders.join(format!("{name}.slang")))
            .args(["-target", "wgsl", "-entry", "vs_main", "-entry", "fs_main", "-line-directive-mode", "none"])
            .arg("-o")
            .arg(&target)
            .output()
            .expect("set SLANGC to the path of slangc");
        assert!(output.status.success(), "{name} {}", String::from_utf8_lossy(&output.stderr));
        let text = fs::read_to_string(&target).expect("WGSL source");
        fs::remove_file(&target).unwrap();
        let module = wgsl::parse_str(&text).unwrap_or_else(|e| panic!("{name} {}", e.emit_to_string(&text)));
        Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} {}", e.emit_to_string(&text)));
        for (entry, stage) in [("vs_main", ShaderStage::Vertex), ("fs_main", ShaderStage::Fragment)] {
            assert!(module.entry_points.iter().any(|p| p.name == entry && p.stage == stage), "{name} missing {entry}");
        }
        println!("{name} vertex and fragment validated");
    }
    fs::remove_dir(dir).unwrap();
}
