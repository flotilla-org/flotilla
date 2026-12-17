# Stage 2 kill-check 1 (#4863): wheelhouse/web's npm packages as one
# fixed-output store path, fetched by the pinned nixpkgs from pnpm-lock.yaml.
# The Buck2 web build installs from it offline.
let
  nixpkgs = fetchTarball {
    url = "https://github.com/NixOS/nixpkgs/archive/1a164748c5d5451df848db85587cb879247d700a.tar.gz";
  };
  pkgs = import nixpkgs { config = {}; overlays = []; };
in
pkgs.fetchPnpmDeps {
  pname = "wheelhouse-web";
  version = "0";
  src = pkgs.lib.fileset.toSource {
    root = ../wheelhouse/web;
    fileset = pkgs.lib.fileset.unions [ ../wheelhouse/web/package.json ../wheelhouse/web/pnpm-lock.yaml ];
  };
  pnpm = pkgs.pnpm_10;
  fetcherVersion = 5;
  hash = pkgs.lib.fakeHash;
}
