# Flotilla stdlib image layers

Each subdirectory is one crew image layer definition shipped as release data
([ADR 0062](../../docs/adr/0062-crew-images-are-ordered-layer-lists-built-once-per-identity.md)): a `layer.yaml`, a `Dockerfile.fragment`, and the context files
`layer.yaml` declares. The daemon embeds every subdirectory at compile time and
applies them at startup as `ImageLayer` definitions with `source: stdlib`,
named `stdlib-<name>-<version>-<hash>` (the hash keeps names injective);
stdlib records no longer shipped are deleted.

A layer can give only part of what a need asks for: `gpu:vulkan` also takes a card
the host was found to have. `../capabilities.yaml` says which capabilities are so.

Projects select shared layers by name in their `image:` selection; needs,
`requires` and the agent runtime resolve by direct lookup on `provides`
(exact, `@version` or `>=minimum`), never by cover search. A
project's own `.flotilla/image/` and the installation's ops repository shadow
stdlib layers of the same name.

A project's own layer uses the same directory format. It lives at
`.flotilla/image/` in the root of the project's primary (first code)
repository, read at its default-branch head, or, for a charter-delegated
project, at `<charter path>/image/` in its charter (its named ops home). A
project defining both is refused, naming both locations. Removing the
directory removes the layer.

The image's user is the last `USER` a layer declares in its output stage;
`base-ubuntu-24.04` declares one. A drydock vessel's crew runs as that user, so
a base layer of your own must declare one, and not root. The layers above it
still build as root: the generator starts their stages with `USER root` and
ends the image as the declared user.

Context files are UTF-8 text, carried inline in the `ImageLayer` definition
(at most 256 KiB per layer) so the image identity hashes their contents
directly. Binary assets are not context files: fetch them in the fragment from
a pinned URL with a `sha256`, like any other download.

A stdlib file may name `{source-repository:<package>}`, `{source-commit:<package>}`
or `{source-directory:<package>}`. The build embeds each with where that
package's source is fetched from, so a layer builds the source the workspace
links (the `fearnought` pin):

- For a Git dependency: its repository, the commit `Cargo.lock` holds, and an
  empty directory (the repository's root).
- For a package of the workspace, as in the monorepo tree (#4791):
  flotilla-org/flotilla, the tree commit `FLOTILLA_TREE_COMMIT` names, else the
  tree's last commit that touched the package, anything it compiles, or
  `Cargo.lock`, and the package's project directory with a trailing slash
  (`fearnought/`). A build from a tree without its Git history names the
  commit it compiles in `FLOTILLA_TREE_COMMIT` (#4859): the Docker integration
  image's build and the fleet candidate build both do; without either, the
  build fails naming the variable.
