use std::path::Path;

/// Where the binaries and the app go, beneath the directory `xtask` runs in: `target/<profile>/`.
pub const OUTPUT: &str = "target";

/// What the app holds in `Contents/MacOS`, and the Buck target that builds each.
pub const BINARIES: [(&str, &str); 4] = [
    // Xcode's swiftc builds the helper (porthole/native_helpers.bzl).
    ("PortholeHelper", "//porthole:PortholeHelper"),
    ("portholed", "//porthole:portholed-bin-portholed"),
    ("porthole", "//porthole:porthole-bin-porthole"),
    ("jackstay-bridge", "//porthole:jackstay-bridge-bin-jackstay-bridge"),
];

/// `buck2 build` of one target, copied to `out`: fetched for that where a shared cache keeps outputs.
pub fn buck_args(release: bool, target: &str, out: &Path) -> Vec<String> {
    let mut args = ["build", "--materializations", "all"].map(str::to_owned).to_vec();
    if release {
        args.extend(["-c".to_owned(), "flotilla.release=true".to_owned()]);
    }
    args.extend([target.to_owned(), "--out".to_owned(), out.to_string_lossy().into_owned()]);
    args
}
