# MSnip-RS

Native Rust rewrite of [MSnip](https://github.com/xy-tuoren/MSnip) built with **Pure Rust + Native Shell (`nsh.dev`)**.

> **Implementation status**: the capture surface, clipboard, desktop integration and vision backends are currently implemented on **Linux (GTK 4 / Wayland & X11)** only. macOS and Windows currently keep the workspace compiling, but native capture/clipboard components are not registered yet. Long-shot capture and recording/translation are still unimplemented.

## Architecture (M0 Prototype)

- `crates/msnip-core`: 100% pure Rust, zero-OS-dependency algorithms (`Geometry`, `ResizeHandle`, `PixelCaliper`, `PixelSampler`, `VisualDetector`, `SnapSpring` critically damped 2nd-order spring, `AutoSnapPolicy` / `AutoSnapStickyTrail` / `AutoSnapHoverDwell`, exact `GeekPalette` & `UiPalette` design tokens).
- `crates/msnip-platform`: Cross-platform display/session probe and screen capture abstraction (KDE KWin ScreenShot2 / `spectacle` / wlroots `grim` / `gnome-screenshot`; failures return explicit diagnostics with environment install guidance — never a fake scene. Synthetic high-DPI test scene is only reachable behind `MSNIP_DEV_TOOLS=1` developer menu / `--dev` flag).
- `crates/msnip-ui`: Shared Pure-Rust NSH UI (`--template rust`, zero QuickJS): Carbon Dark / Daylight Porcelain × Classic / Frosted Acrylic (WGSL 1px Retina noise shader) / Liquid Glass (macOS 26+ native `GlassEffect` + WGSL refraction rim shader), M0 Workbench, Fullscreen Capture Overlay, Floating Toolbar, System Tray, and `Alt+A` Global Shortcut.
- `crates/msnip-app`: Native desktop runner registering the `msnip.surface` `NativeComponent` (GTK 4 frame-clock VSync 60–120Hz frozen pixel canvas + `SnapSpring` + 4-way `PixelCaliper` + 15×7 pixel Magnifier Loupe) and runtime-optional `libgtk4-layer-shell.so.0` FFI probe.

## Build & Run

```bash
# Run core unit tests (port of MSnipTests)
cargo test --workspace

# Run the M0 native desktop prototype
cargo run -p msnip-app
```

## Packaging & Releases

Linux packages are produced from the release binary by `scripts/package-linux.sh`:

- `.deb` — Debian / Ubuntu
- `.rpm` — Fedora / RHEL / openSUSE
- `.pkg.tar.zst` — Arch Linux
- `.AppImage` — distro-independent single file

```bash
# Build all Linux packages into dist/
./scripts/package-linux.sh --formats deb,rpm,arch,appimage
```

The script needs `cargo`; RPM packaging needs `rpmbuild`, AppImage needs `appimagetool`
(on `PATH` or via `APPIMAGETOOL=...`) plus `rsvg-convert` (or ImageMagick). Use
`--no-build --binary target/debug/msnip-app` to package an already-built binary.
Packages install `/usr/bin/msnip-app`, the `.desktop` entry, icons and AppStream
metainfo. GTK 4.14+ is required at runtime. Packages declare OCR and capture
recommends/optdepends (`tesseract` + `chi_sim` Chinese pack + `zbar`/`zbar-tools`
for QR/barcodes, `spectacle`/`grim`/`gnome-screenshot` for capture), and in-app
「识别与隐私」/抓屏失败排障卡提供一键安装（pkexec 或终端）与复制命令引导。

### CI & release workflow

- `.github/workflows/ci.yml` runs `cargo test --workspace --locked` on pushes and
  pull requests, plus a packaging smoke test for all four formats.
- `.github/workflows/release.yml` runs on tags `v*` (or manually via
  `workflow_dispatch`): it verifies the tag matches `Cargo.toml`'s version, tests,
  builds all four packages, writes `SHA256SUMS` and publishes a GitHub Release.

To cut a release, bump `version` in `Cargo.toml` (and `nsh.json`), commit, then:

```bash
git tag v0.1.0
git push origin v0.1.0
```

## License

Non-commercial open source, aligned with [MSnip's PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0/) boundaries.
