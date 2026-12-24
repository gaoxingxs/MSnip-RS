#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_ID="top.xy.msnip"
BIN_NAME="msnip-app"
VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "${ROOT_DIR}/Cargo.toml" | head -n 1)"
VERSION="${VERSION:-0.1.0}"
ARCH="$(uname -m)"
INSTALL_LOCAL=0

for arg in "$@"; do
  case "$arg" in
    --install) INSTALL_LOCAL=1 ;;
    -h|--help)
      echo "Usage: $0 [--install]"
      echo "  Builds release binary and packages dist/msnip-rs-${VERSION}-linux-${ARCH}.tar.gz"
      echo "  --install   Also install binary, desktop entry, and hicolor icons to ~/.local"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

echo "==> [1/3] Building release binary (${BIN_NAME} v${VERSION})..."
cargo build --release -p "${BIN_NAME}" --manifest-path "${ROOT_DIR}/Cargo.toml"

STAGE_DIR="${ROOT_DIR}/dist/msnip-rs-${VERSION}-linux-${ARCH}"
TARBALL="${ROOT_DIR}/dist/msnip-rs-${VERSION}-linux-${ARCH}.tar.gz"

echo "==> [2/3] Staging Linux bundle at ${STAGE_DIR}..."
rm -rf "${STAGE_DIR}"
mkdir -p \
  "${STAGE_DIR}/bin" \
  "${STAGE_DIR}/share/applications" \
  "${STAGE_DIR}/share/icons/hicolor/scalable/apps" \
  "${STAGE_DIR}/share/icons/hicolor/scalable/status"

install -m 755 "${ROOT_DIR}/target/release/${BIN_NAME}" "${STAGE_DIR}/bin/${BIN_NAME}"
install -m 644 "${ROOT_DIR}/assets/linux/${APP_ID}.desktop" "${STAGE_DIR}/share/applications/${APP_ID}.desktop"
install -m 644 "${ROOT_DIR}/assets/icons/hicolor/scalable/apps/${APP_ID}.svg" "${STAGE_DIR}/share/icons/hicolor/scalable/apps/${APP_ID}.svg"
install -m 644 "${ROOT_DIR}/assets/icons/hicolor/scalable/apps/${APP_ID}-symbolic.svg" "${STAGE_DIR}/share/icons/hicolor/scalable/apps/${APP_ID}-symbolic.svg"
install -m 644 "${ROOT_DIR}/assets/icons/hicolor/scalable/status/${APP_ID}-symbolic.svg" "${STAGE_DIR}/share/icons/hicolor/scalable/status/${APP_ID}-symbolic.svg"
install -m 644 "${ROOT_DIR}/assets/icons/hicolor/scalable/status/${APP_ID}-tray-active.svg" "${STAGE_DIR}/share/icons/hicolor/scalable/status/${APP_ID}-tray-active.svg"
install -m 644 "${ROOT_DIR}/assets/icons/hicolor/scalable/status/${APP_ID}-tray-recording.svg" "${STAGE_DIR}/share/icons/hicolor/scalable/status/${APP_ID}-tray-recording.svg"
install -m 644 "${ROOT_DIR}/assets/icons/hicolor/scalable/status/${APP_ID}-tray-muted.svg" "${STAGE_DIR}/share/icons/hicolor/scalable/status/${APP_ID}-tray-muted.svg"

cat > "${STAGE_DIR}/install.sh" << 'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${HOME}/.local"
DATA_HOME="${XDG_DATA_HOME:-${HOME}/.local/share}"

mkdir -p \
  "${PREFIX}/bin" \
  "${DATA_HOME}/applications" \
  "${DATA_HOME}/icons/hicolor/scalable/apps" \
  "${DATA_HOME}/icons/hicolor/scalable/status"

install -m 755 "${HERE}/bin/msnip-app" "${PREFIX}/bin/msnip-app"
sed "s|^Exec=.*|Exec=${PREFIX}/bin/msnip-app|" \
  "${HERE}/share/applications/top.xy.msnip.desktop" \
  > "${DATA_HOME}/applications/top.xy.msnip.desktop"
cp -f "${HERE}/share/icons/hicolor/scalable/apps/"*.svg "${DATA_HOME}/icons/hicolor/scalable/apps/"
cp -f "${HERE}/share/icons/hicolor/scalable/status/"*.svg "${DATA_HOME}/icons/hicolor/scalable/status/"

command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "${DATA_HOME}/icons/hicolor" >/dev/null 2>&1 || true
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "${DATA_HOME}/applications" >/dev/null 2>&1 || true

echo "Installed MSnip-RS to ${PREFIX}/bin/msnip-app"
EOF
chmod +x "${STAGE_DIR}/install.sh"

echo "==> [3/3] Creating tarball ${TARBALL}..."
tar -C "${ROOT_DIR}/dist" -czf "${TARBALL}" "msnip-rs-${VERSION}-linux-${ARCH}"
ls -lh "${TARBALL}"

if [[ "${INSTALL_LOCAL}" -eq 1 ]]; then
  echo "==> Installing to ~/.local ..."
  "${STAGE_DIR}/install.sh"
fi

echo "Done! Release archive: ${TARBALL}"
