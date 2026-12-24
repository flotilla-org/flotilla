// The Agility SDK's runtime and debug layer load from .\D3D12\ beside the
// executable only if it exports these two symbols.
fn main() {
    println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKVersion,DATA");
    println!("cargo:rustc-link-arg-bins=/EXPORT:D3D12SDKPath,DATA");
}
