# Skemer agent instructions

## Project

- Skemer is the Veldmuis updater: a tray app that reviews and applies system,
  Flatpak and user-owned global npm updates, and browses repositories to
  install or remove packages.
- The tray process owns periodic checks, notifications and autostart; the window
  runs as a short-lived `skemer --window` child so closing it releases WebKitGTK.
- Design notes are in `docs/design.md`, the UI reference in `docs/mockup.html`,
  and the release runbook in `docs/release.md`.

## Build and tests

- UI: `npm ci --prefix src-ui`, then `npm run build --prefix src-ui` and
  `npm test --prefix src-ui`.
- Rust: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`.
- `.github/workflows/ci.yml` is the canonical list; Arch container setup for the
  Tauri build lives there.

## Release

- `daily-release` bumps the version and pushes the `v*` tag at 12:00 SAST. The
  tag triggers `release`, which builds in an Arch container, signs the artifacts
  and publishes the GitHub release; Veldmuis then repackages it as
  `veldmuis-skemer`.
- Pushing a `v*` tag on `main` is authorized. Merging PRs, approvals, repo
  settings and publishing elsewhere are not.

## Git and review

- Work in an isolated worktree on a neutral feature/fix/chore branch.
- `main` is a read-only integration target: never commit or push to it, and
  never merge, approve, or enable auto-merge on a PR.
- Standalone commits, pushes and PRs for completed implementation work are
  authorized unless a task says otherwise.
- Before a commit, inspect status and diffs; stage only intended files.
