# Greptail

A portable desktop app for macOS and Windows that searches across many files
(grep) and follows growing log files (tail), with highlighting rules, alerts
and export, in one window that works the same on both systems.

## Portable by design

Greptail is a single self-contained executable written in Rust with the
[egui](https://github.com/emilk/egui) toolkit. Nothing needs to be installed on
the machine it runs on: no .NET, Java, Node, Python, WebView or Visual C++
redistributable. Copy it to a server or a USB stick and run it.

- **Windows:** `greptail.exe` (x64). The C runtime is linked statically.
- **macOS:** `Greptail.app` (universal, Apple Silicon and Intel, macOS 11+).
  It is ad-hoc signed but not notarized, so the first time you open it,
  right-click it and choose **Open**, or run
  `xattr -dr com.apple.quarantine Greptail.app`.

## Download

Every push to `main` and every pull request builds both platforms in GitHub
Actions; the binaries are attached to the workflow run as artifacts. Tagging a
commit `vX.Y.Z` publishes a GitHub release with both files.

## Building from source

Install Rust (https://rustup.rs), then:

```sh
cargo run --release
```

## Features

The feature list grows as each feature is finished; see `CHANGELOG.md`.
