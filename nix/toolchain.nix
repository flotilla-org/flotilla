# Stage 2 kill-check 1 (#4863): the one pinned nixpkgs that supplies every
# toolchain Buck2 uses for Wheelhouse on Linux. `nix build -f nix/toolchain.nix`
# realizes it; tools/buck2-env.sh writes the store path into .buckconfig.local.
let
  # nixos-26.11 channel head on 2026-12-17.
  nixpkgs = fetchTarball {
    url = "https://github.com/NixOS/nixpkgs/archive/1a164748c5d5451df848db85587cb879247d700a.tar.gz";
  };
  pkgs = import nixpkgs { config = {}; overlays = []; };
  llvm = pkgs.llvmPackages_21;
  # Buck2 hands rustc a linker wrapper script, so rustc cannot see that the
  # linker is wasm-ld and adds `-flavor wasm`; the prelude also adds
  # -fuse-ld=lld for a clang-style linker. wasm-ld takes neither.
  wasm-ld-buck = pkgs.writeShellScriptBin "wasm-ld-buck" ''
    args=()
    while [ $# -gt 0 ]; do
      case "$1" in
        -flavor) shift 2 ;;
        -fuse-ld=lld) shift ;;
        *) args+=("$1"); shift ;;
      esac
    done
    exec ${llvm.lld}/bin/wasm-ld "''${args[@]}"
  '';
in
pkgs.buildEnv {
  name = "flotilla-buck2-toolchain";
  # dev outputs carry the headers; lib outputs the .so files the link reads.
  extraOutputsToInstall = [ "dev" "lib" "out" ];
  ignoreCollisions = true;
  paths = with pkgs; [
    buck2 reindeer wasm-ld-buck
    # C/C++: nixpkgs' wrapped clang, which carries glibc's headers, crt
    # objects and dynamic linker itself; Buck adds the libraries below.
    llvm.clang llvm.lld llvm.bintools
    # Rust, with the wasm32 std (nixpkgs' rustc ships it) and wasm-bindgen
    # at the version Cargo.lock resolves.
    rustc cargo wasm-bindgen-cli
    # shaders
    shader-slang spirv-cross
    # the web frontend
    nodejs pnpm
    python3 pkg-config wayland-scanner
    # the Linux unity build's system libraries
    xorg.libX11 xorg.libXext xorg.libXrandr xorg.libXrender xorg.libXfixes xorg.xorgproto
    libGL libglvnd mesa freetype zlib bzip2 libpng brotli
    wayland wayland-protocols libxkbcommon
    # Rust crates' native links (git watcher, accesskit on Linux)
    openssl dbus
  ];
}
