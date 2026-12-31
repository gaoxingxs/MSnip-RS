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

### Phase 2: Snipaste core loop (Linux / KDE Plasma Wayland)

MSnip-RS aligns with Snipaste free edition's **Snip → Annotate → Paste (pin)** core workflow:

- **Customizable global hotkeys** (Settings → `快捷键`): `区域截图` (F1, alias Alt+A), `剪贴板贴图` (F3), `贴图显隐` (Shift+F3, alias Alt+T), `全屏截图` (PrintScreen), `延时截图` (Shift+F1), `重截上次` (Ctrl+Alt+A), `快捷识字` (Ctrl+Alt+O, avoiding KWin's default Ctrl+F3 virtual-desktop switch), click-through toggles, and top shelf. Click a key field to record, Backspace to clear, or reset to defaults. On KDE Plasma, hotkeys register natively through `org.kde.KGlobalAccel` D-Bus (no XDG GlobalShortcuts Portal dialog); elsewhere it falls back to NSH's portal backend.
- **Single-instance IPC + CLI forwarding**: launching `msnip-app <command>` while an instance is running forwards its arguments over a per-app Unix socket and exits immediately without opening a window. Bind these commands in KDE System Settings → Shortcuts → Custom Shortcuts to bypass the Portal entirely:

  ```bash
  msnip-app snip                              # Start region snipping
  msnip-app paste                             # Paste clipboard to screen (image/color/text/HTML/image files)
  msnip-app toggle-images                     # Show/hide all image windows
  msnip-app snip --full -o clipboard          # Fullscreen screenshot to clipboard
  msnip-app snip --last                       # Re-snip last successful area
  msnip-app snip --delay 2                    # Delayed snip (2s countdown HUD)
  msnip-app snip --area X Y W H -o pin        # Area capture pinned directly
  msnip-app snip --active-window --shadow -o pin   # Active window with transparent native shadow
  msnip-app create-group Work / switch-group Work  # Basic pin groups
  msnip-app open-preferences / msnip-app exit
  ```

  Snipaste-style `paste --plain TEXT`, `paste --html HTML`, `paste --files F...` and `--pos X Y` are also supported.

- **Snipping & color keys**:
  - `Esc` aborts snipping at any moment (even after selecting an area or clicking toolbar buttons); right-click finishes current edit / re-decides area / aborts.
  - `C` copies the pixel color value **without exiting capture** (then press `F3` to paste as a color card). `Ctrl+C` / `Enter` / double-click copies the screenshot. Release a standalone light tap of `Shift` to cycle `HEX → RGB → HSL → HSV`. Hold `Alt` to summon the magnifier anywhere.
  - `↑ ← ↓ →` move selection by 1px, `Ctrl`+arrows enlarge, `Shift`+arrows shrink. Optional `Snipaste 兼容` WASD mode maps `W/A/S/D` to pixel cursor nudging instead of tool keys. Single keys match physical keycodes (layout/IME independent).
  - `,` / `.` replay successful snip history (`F5`-free; `.` past newest returns to live desktop). `` ` `` / `!` toggles mouse pointer capture (background refreshes cleanly). `Ctrl+A` selects fullscreen, `Ctrl+T` or middle-click pins the screenshot to screen.
  - `Ctrl+S` opens the Save File dialog; `Ctrl+Shift+S` (or toolbar quick-save button) quick-saves **in place** without exiting editing. Default save directory is configurable in Settings → 常规. `Tab` switches window-only vs UI-element detection using real KWin window list + visual detection.

- **Canvas in-place text annotation & colors**: `Text` tool click (or double-click existing text) edits text directly on canvas with multi-line support (`Shift+Enter` newline, plain `Enter` finishes, right-click finishes, `Esc` finishes current text box). IME candidate windows follow the caret. The whole typed segment commits as **one** undo step, and stroke width no longer changes font size. The larger custom-color swatch opens a **Color + Alpha dialog** (preset swatches, HEX input, R/G/B sliders, Alpha opacity slider, and live alpha checkerboard preview; rendered above the snip overlay).

- **Pins**: F3 converts clipboard images, colors (`#RRGGBB`, `rgb(...)`, `255, 0, 0`, `0.5 1 0` floats, `rgba(...)`), plain/multi-line text, HTML rich text, and image files (`PNG/JPG/BMP/TGA/ICO/TIFF/GIF/WebP`) into floating windows. Pasting unchanged clipboard content while closed pins exist recovers the last closed pin; pasting the same image file twice pastes its path text.
  - Pin keys/mouse: `1/2` rotate, `3/4` flip, scroll or `+`/`-` zoom, `Ctrl`+scroll/`+`/`-` opacity, `Alt` magnifier, `C` copy pixel color, middle-click resets 100% size & opacity, `Shift`+double-click thumbnail mode, `Esc`/`Ctrl+W`/double-click closes (recoverable), `Shift+Esc` destroys permanently, `Space` toggles paint bar, right-click opens context menu with group controls. `Shift+F3` hides/shows all pins without closing them.

- **Independent window capture**: press `F` (or toolbar window button) on a window to pin a transparent-shadow screenshot of that real window via KWin `CaptureWindow` (Shift+F copies the transparent PNG to clipboard).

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
