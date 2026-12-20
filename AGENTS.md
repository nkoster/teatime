# Teatime engineering instructions

Read PROJECT.md for the project brief. Keep terminal processes, PTYs, screen state
and session lifetimes server-owned. The client owns presentation and user
interaction. Keep Unix APIs out of protocol and terminal-model code and never
make the daemon depend on graphics. Prefer stable Rust, checked wire sizes,
bounded queues and explicit ownership. Document unsafe Unix calls at their
boundary and test their observable behavior. Keep wire changes synchronized
with docs/protocol.md and record significant changes in docs/adr/.

Use foreground daemons and private temporary directories for integration tests.
Test malformed frames, disconnects, resize, child exit, and shutdown alongside
success paths. Before reporting completion, run formatting, Clippy, workspace
tests and a workspace release build as listed in PROJECT.md. Never push commits
or tags to any Git remote; keep all Git operations local.

## Preparing a release

Treat a request for a new release as a complete local release. Use the requested
version, or increment the patch component of the current workspace version by
one when the request leaves the version open.

1. Review the changes since the previous release tag. Update the workspace
   version in `Cargo.toml`, refresh `Cargo.lock` and `fuzz/Cargo.lock` with
   `cargo update --workspace` and
   `cargo update --workspace --manifest-path fuzz/Cargo.toml`, and sync every
   current version reference in `www/index.html`, `www/app.js`, and
   `www/install.sh`, including asset cache keys and download examples. Search
   tracked files for other references to the previous version and retain
   historical entries and third-party dependency versions.
2. Add a dated section and comparison link to `CHANGELOG.md`. Overwrite
   `.stuff/release-notes.md` with matching, publication-ready Markdown and the
   comparison link. The notes file is local and supplies the tag annotation.
3. Run the checks in `PROJECT.md`, build the host packages with `make package`,
   and verify the binary version and package names against the website links.
4. Commit the release files locally and create a new annotated tag at that
   commit with `git tag -a v<version> --cleanup=verbatim -F .stuff/release-notes.md`.
   Verify the tag target and that its annotation matches the notes file.
   Report the commit, tag, notes, and package paths. Keep the tag local.
   The maintainer can run Platform validation on the branch to review that
   exact commit. Preparing a candidate alone requires no tag. Follow the
   [joint approval and publication procedure](docs/packaging.md#publishing)
   before the maintainer shares the official tag or publishes any assets.
