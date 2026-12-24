# MSnip-RS

Native Rust rewrite of [MSnip](https://github.com/xy-tuoren/MSnip) built with **Pure Rust + Native Shell (`nsh.dev`)**.

> **Implementation status**: the capture surface, clipboard, desktop integration and vision backends are currently implemented on **Linux (GTK 4 / Wayland & X11)** only. macOS and Windows currently keep the workspace compiling, but native capture/clipboard components are not registered yet. Long-shot capture and recording/translation are still unimplemented.

## Architecture (M0 Prototype)

- `crates/msnip-core`: 100% pure Rust, zero-OS-dependency algorithms (`Geometry`, `ResizeHandle`, `PixelCaliper`, `PixelSampler`, `VisualDetector`, `SnapSpring` critically damped 2nd-order spring, `AutoSnapPolicy` / `AutoSnapStickyTrail` / `AutoSnapHoverDwell`, exact `GeekPalette` & `UiPalette` design tokens).
- `crates/msnip-platform`: Cross-platform display/session probe and screen capture abstraction (KDE `spectacle` / wlroots `grim` / deterministic synthetic high-DPI test scene).
- `crates/msnip-ui`: Shared Pure-Rust NSH UI (`--template rust`, zero QuickJS): Carbon Dark / Daylight Porcelain × Classic / Frosted Acrylic (WGSL 1px Retina noise shader) / Liquid Glass (macOS 26+ native `GlassEffect` + WGSL refraction rim shader), M0 Workbench, Fullscreen Capture Overlay, Floating Toolbar, System Tray, and `Alt+A` Global Shortcut.
- `crates/msnip-app`: Native desktop runner registering the `msnip.surface` `NativeComponent` (GTK 4 frame-clock VSync 60–120Hz frozen pixel canvas + `SnapSpring` + 4-way `PixelCaliper` + 15×7 pixel Magnifier Loupe) and runtime-optional `libgtk4-layer-shell.so.0` FFI probe.

## Build & Run

```bash
# Run core unit tests (port of MSnipTests)
cargo test --workspace

# Run the M0 native desktop prototype
cargo run -p msnip-app
```

## License

Non-commercial open source, aligned with [MSnip's PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0/) boundaries.
