#!/usr/bin/env bash
# Build MSnip-RS Linux release packages from one prebuilt binary.
#
# Formats: deb, rpm, arch (.pkg.tar.zst), appimage and a plain tarball.
# Used both locally and by .github/workflows/{ci,release}.yml.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP_ID="io.github.gaoxingxs.msnip"
BIN_NAME="msnip-app"
PKG_NAME="msnip-rs"
REPO_URL="https://github.com/gaoxingxs/MSnip-RS"
MAINTAINER="gaoxingxs <37356225+gaoxingxs@users.noreply.github.com>"
LICENSE="PolyForm-Noncommercial-1.0.0"

VERSION="${VERSION:-$(sed -n 's/^version = "\([^"]*\)"/\1/p' "${ROOT_DIR}/Cargo.toml" | head -n 1)}"
VERSION="${VERSION:-0.1.0}"
ARCH="${ARCH:-$(uname -m)}"
FORMATS="${FORMATS:-deb,rpm,arch,appimage,tar}"
BINARY="${BINARY:-}"
DO_BUILD=1
INSTALL_LOCAL=0

usage() {
  cat <<EOF
Usage: $0 [options]
  --formats LIST    Comma separated: deb,rpm,arch,appimage,tar (default: all)
  --arch ARCH       Target architecture marker (default: uname -m)
  --binary PATH     Use an existing ${BIN_NAME} binary instead of building
  --no-build        Do not run cargo build --release
  --install         Also install into ~/.local (from the tar layout)
  -h, --help        Show this help

Environment: VERSION, FORMATS, ARCH, BINARY, APPIMAGETOOL
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --formats|--format) FORMATS="$2"; shift 2 ;;
    --formats=*|--format=*) FORMATS="${1#*=}"; shift ;;
    --arch) ARCH="$2"; shift 2 ;;
    --arch=*) ARCH="${1#*=}"; shift ;;
    --binary) BINARY="$2"; shift 2 ;;
    --binary=*) BINARY="${1#*=}"; shift ;;
    --no-build|--skip-build) DO_BUILD=0; shift ;;
    --install) INSTALL_LOCAL=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 1 ;;
  esac
done

case "${ARCH}" in
  x86_64|amd64)
    DEB_ARCH="amd64"; RPM_ARCH="x86_64"; PKG_ARCH="x86_64"; APPIMAGE_ARCH="x86_64" ;;
  aarch64|arm64)
    DEB_ARCH="arm64"; RPM_ARCH="aarch64"; PKG_ARCH="aarch64"; APPIMAGE_ARCH="aarch64" ;;
  *)
    echo "Unsupported architecture: ${ARCH}" >&2; exit 1 ;;
esac

FORMAT_LIST=()
IFS=',' read -r -a FORMAT_LIST <<< "${FORMATS}"
for fmt in "${FORMAT_LIST[@]}"; do
  case "${fmt}" in
    deb|rpm|arch|appimage|tar) ;;
    *) echo "Unknown format: ${fmt}" >&2; exit 1 ;;
  esac
done

DIST_DIR="${ROOT_DIR}/dist"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT
mkdir -p "${DIST_DIR}"

echo "==> MSnip-RS ${VERSION} (${ARCH}) -> ${FORMATS}"

if [[ "${DO_BUILD}" -eq 1 && -z "${BINARY}" ]]; then
  echo "==> Building release binary (${BIN_NAME})..."
  cargo build --release -p "${BIN_NAME}" --manifest-path "${ROOT_DIR}/Cargo.toml"
fi
if [[ -z "${BINARY}" ]]; then
  BINARY="${ROOT_DIR}/target/release/${BIN_NAME}"
fi
if [[ ! -x "${BINARY}" ]]; then
  echo "Binary not found or not executable: ${BINARY}" >&2
  exit 1
fi

# ---------------------------------------------------------------------------
# Common sysroot layout (/usr prefix)
# ---------------------------------------------------------------------------
SYSROOT="${TMP_DIR}/sysroot"

stage_sysroot() {
  local root="$1"
  install -d \
    "${root}/usr/bin" \
    "${root}/usr/share/applications" \
    "${root}/usr/share/icons/hicolor/scalable/apps" \
    "${root}/usr/share/icons/hicolor/scalable/status" \
    "${root}/usr/share/metainfo"

  install -m 755 "${BINARY}" "${root}/usr/bin/${BIN_NAME}"
  install -m 644 "${ROOT_DIR}/assets/linux/${APP_ID}.desktop" \
    "${root}/usr/share/applications/${APP_ID}.desktop"
  install -m 644 "${ROOT_DIR}/assets/linux/${APP_ID}.metainfo.xml" \
    "${root}/usr/share/metainfo/${APP_ID}.metainfo.xml"

  local icon
  for icon in \
    "scalable/apps/${APP_ID}.svg" \
    "scalable/apps/${APP_ID}-symbolic.svg" \
    "scalable/status/${APP_ID}-symbolic.svg" \
    "scalable/status/${APP_ID}-tray-active.svg" \
    "scalable/status/${APP_ID}-tray-muted.svg" \
    "scalable/status/${APP_ID}-tray-recording.svg"; do
    local src="${ROOT_DIR}/assets/icons/hicolor/${icon}"
    local dst="${root}/usr/share/icons/hicolor/${icon}"
    [[ -f "${src}" ]] || continue
    install -Dm 644 "${src}" "${dst}"
  done
}

stage_sysroot "${SYSROOT}"

# ---------------------------------------------------------------------------
# Debian (.deb), built without dpkg-deb: ar + control/data tarballs
# ---------------------------------------------------------------------------
package_deb() {
  local root="$1"
  local out="${DIST_DIR}/${PKG_NAME}_${VERSION}_${DEB_ARCH}.deb"
  local work="${TMP_DIR}/deb"
  local control="${work}/control"
  rm -rf "${work}" "${out}"
  mkdir -p "${control}"

  local installed_size
  installed_size="$(du -sk "${root}/usr" | cut -f1)"

  cat > "${control}/control" <<EOF
Package: ${PKG_NAME}
Version: ${VERSION}
Section: graphics
Priority: optional
Architecture: ${DEB_ARCH}
Maintainer: ${MAINTAINER}
Installed-Size: ${installed_size}
Depends: libgtk-4-1 (>= 4.14), libc6, libgcc-s1
Recommends: libgtk4-layer-shell0, tesseract-ocr, tesseract-ocr-eng, tesseract-ocr-chi-sim, zbar-tools, wl-clipboard, spectacle | grim | gnome-screenshot
Description: Native screenshot, annotation, pinning and OCR tool
 MSnip-RS is a lightweight desktop capture utility built with Pure Rust and
 Native Shell (NSH). It provides region/fullscreen capture, annotation,
 OCR, pinning and a floating toolbar.
EOF

  (cd "${root}" && find usr -type f -print0 | sort -z | xargs -0 md5sum) \
    > "${control}/md5sums"

  (cd "${control}" && tar --owner=0 --group=0 --numeric-owner -czf "${work}/control.tar.gz" .)
  (cd "${root}" && tar --owner=0 --group=0 --numeric-owner -czf "${work}/data.tar.gz" .)
  printf '2.0\n' > "${work}/debian-binary"

  (cd "${work}" && ar rc "${out}" debian-binary control.tar.gz data.tar.gz)
  echo "    [deb] ${out}"
}

# ---------------------------------------------------------------------------
# RPM (.rpm), built with rpmbuild
# ---------------------------------------------------------------------------
package_rpm() {
  local root="$1"
  if ! command -v rpmbuild >/dev/null 2>&1; then
    echo "rpmbuild is required for --format rpm (install the rpm package)" >&2
    return 1
  fi
  local work="${TMP_DIR}/rpm"
  rm -rf "${work}"
  mkdir -p "${work}"/{BUILD,RPMS,SOURCES,SPECS,SRPMS,BUILDROOT}

  local files
  files="$(cd "${root}" && find usr -type f | sort | sed 's|^|/|')"
  local spec="${work}/SPECS/${PKG_NAME}.spec"

  cat > "${spec}" <<EOF
%global debug_package %{nil}
%global __os_install_post %{nil}

Name: ${PKG_NAME}
Version: ${VERSION}
Release: 1
Summary: Native screenshot, annotation, pinning and OCR tool
License: ${LICENSE}
URL: ${REPO_URL}
AutoReqProv: no
Requires: gtk4 >= 4.14
Requires: glibc
Requires: libgcc
Recommends: tesseract
Recommends: tesseract-langpack-chi_sim
Recommends: tesseract-langpack-eng
Recommends: zbar
Recommends: gtk4-layer-shell
Recommends: spectacle
Recommends: grim
Recommends: wl-clipboard

%description
MSnip-RS is a lightweight desktop capture utility built with Pure Rust and
Native Shell (NSH). It provides region/fullscreen capture, annotation, OCR,
pinning and a floating toolbar.

%prep

%build

%install
mkdir -p %{buildroot}
cp -a "${root}/." %{buildroot}/

%files
${files}
EOF

  rpmbuild -bb \
    --define "_topdir ${work}" \
    --target "${RPM_ARCH}" \
    "${spec}" >/dev/null

  local rpm_file
  rpm_file="$(find "${work}/RPMS" -name '*.rpm' | head -n 1)"
  if [[ -z "${rpm_file}" ]]; then
    echo "rpmbuild produced no package" >&2
    return 1
  fi
  local out="${DIST_DIR}/$(basename "${rpm_file}")"
  rm -f "${out}"
  cp "${rpm_file}" "${out}"
  echo "    [rpm] ${out}"
}

# ---------------------------------------------------------------------------
# Arch Linux (.pkg.tar.zst), built by hand (works without makepkg/pacman)
# ---------------------------------------------------------------------------
package_arch() {
  local root="$1"
  local out="${DIST_DIR}/${PKG_NAME}-${VERSION}-1-${ARCH}.pkg.tar.zst"
  local work="${TMP_DIR}/archpkg"
  rm -rf "${work}" "${out}"
  mkdir -p "${work}"
  cp -a "${root}/." "${work}/"

  local installed_size
  installed_size="$(du -sb "${work}/usr" | cut -f1)"

  cat > "${work}/.PKGINFO" <<EOF
# Generated by scripts/package-linux.sh
pkgname = ${PKG_NAME}
pkgbase = ${PKG_NAME}
xdata = pkgtype=pkg
pkgver = ${VERSION}-1
pkgdesc = Native screenshot, annotation, pinning and OCR tool
url = ${REPO_URL}
builddate = $(date +%s)
packager = ${MAINTAINER}
size = ${installed_size}
arch = ${PKG_ARCH}
license = ${LICENSE}
depend = gtk4
depend = glibc
depend = gcc-libs
optdepend = gtk4-layer-shell: Wayland layer-shell overlay support
optdepend = spectacle: KDE Plasma screenshot backend
optdepend = grim: wlroots screenshot backend
optdepend = gnome-screenshot: GNOME screenshot fallback
optdepend = wl-clipboard: Wayland clipboard integration
optdepend = tesseract: OCR backend
optdepend = tesseract-data-chi_sim: Simplified Chinese OCR language pack
optdepend = tesseract-data-eng: English OCR language pack
optdepend = zbar: QR code and barcode recognition (zbarimg)
EOF

  local extra=()
  if command -v bsdtar >/dev/null 2>&1; then
    (cd "${work}" && bsdtar -czf .MTREE --format=mtree \
      --options='!all,use-set,type,uid,gid,mode,time,size,md5,sha256,link' \
      .PKGINFO usr)
    extra+=(.MTREE)
  fi

  (cd "${work}" && tar --zstd --owner=0 --group=0 --numeric-owner \
    -cf "${out}" .PKGINFO "${extra[@]}" usr)
  echo "    [arch] ${out}"
}

# ---------------------------------------------------------------------------
# AppImage (.AppImage), built with appimagetool
# ---------------------------------------------------------------------------
package_appimage() {
  local root="$1"
  local work="${TMP_DIR}/appimage"
  local appdir="${work}/${APP_ID}.AppDir"
  rm -rf "${work}"
  mkdir -p "${appdir}/usr"

  cp -a "${root}/usr/." "${appdir}/usr/"
  cp "${ROOT_DIR}/assets/linux/${APP_ID}.desktop" "${appdir}/${APP_ID}.desktop"

  # appimagetool wants a PNG icon at the AppDir root plus .DirIcon.
  local svg="${ROOT_DIR}/assets/icons/hicolor/scalable/apps/${APP_ID}.svg"
  local png="${appdir}/${APP_ID}.png"
  if command -v rsvg-convert >/dev/null 2>&1; then
    rsvg-convert -w 512 -h 512 -o "${png}" "${svg}"
  elif command -v magick >/dev/null 2>&1; then
    magick -background none -density 384 "${svg}" -resize 512x512 "${png}"
  elif command -v convert >/dev/null 2>&1; then
    convert -background none -density 384 "${svg}" -resize 512x512 "${png}"
  else
    echo "rsvg-convert (librsvg2-bin) or ImageMagick is required to render the AppImage icon" >&2
    return 1
  fi
  cp "${png}" "${appdir}/.DirIcon"
  install -Dm 644 "${png}" \
    "${appdir}/usr/share/icons/hicolor/512x512/apps/${APP_ID}.png"

  cat > "${appdir}/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="$HERE/usr/bin:$PATH"
exec "$HERE/usr/bin/msnip-app" "$@"
EOF
  chmod +x "${appdir}/AppRun"

  local tool="${APPIMAGETOOL:-}"
  if [[ -z "${tool}" ]]; then
    tool="$(command -v appimagetool || true)"
  fi
  if [[ -z "${tool}" ]]; then
    echo "appimagetool is required for --format appimage: put it on PATH or set APPIMAGETOOL" >&2
    echo "  https://github.com/AppImage/appimagetool/releases" >&2
    return 1
  fi

  local out="${DIST_DIR}/${PKG_NAME}-${VERSION}-${ARCH}.AppImage"
  rm -f "${out}"
  ARCH="${APPIMAGE_ARCH}" APPIMAGE_EXTRACT_AND_RUN=1 \
    "${tool}" "${appdir}" "${out}"
  chmod +x "${out}"
  echo "    [appimage] ${out}"
}

# ---------------------------------------------------------------------------
# Plain tarball with install.sh (kept for users who prefer a manual install)
# ---------------------------------------------------------------------------
install_script_contents() {
  cat <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${HOME}/.local"
DATA_HOME="${XDG_DATA_HOME:-${HOME}/.local/share}"

mkdir -p \
  "${PREFIX}/bin" \
  "${DATA_HOME}/applications" \
  "${DATA_HOME}/icons/hicolor/scalable/apps" \
  "${DATA_HOME}/icons/hicolor/scalable/status" \
  "${DATA_HOME}/metainfo"

install -m 755 "${HERE}/bin/msnip-app" "${PREFIX}/bin/msnip-app"
sed "s|^Exec=.*|Exec=${PREFIX}/bin/msnip-app|" \
  "${HERE}/share/applications/io.github.gaoxingxs.msnip.desktop" \
  > "${DATA_HOME}/applications/io.github.gaoxingxs.msnip.desktop"
cp -f "${HERE}/share/icons/hicolor/scalable/apps/"*.svg "${DATA_HOME}/icons/hicolor/scalable/apps/"
cp -f "${HERE}/share/icons/hicolor/scalable/status/"*.svg "${DATA_HOME}/icons/hicolor/scalable/status/"
cp -f "${HERE}/share/metainfo/io.github.gaoxingxs.msnip.metainfo.xml" "${DATA_HOME}/metainfo/"

command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "${DATA_HOME}/icons/hicolor" >/dev/null 2>&1 || true
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "${DATA_HOME}/applications" >/dev/null 2>&1 || true

echo "Installed MSnip-RS to ${PREFIX}/bin/msnip-app"
EOF
}

package_tar() {
  local root="$1"
  local stage="${ROOT_DIR}/dist/${PKG_NAME}-${VERSION}-linux-${ARCH}"
  local tarball="${DIST_DIR}/${PKG_NAME}-${VERSION}-linux-${ARCH}.tar.gz"
  rm -rf "${stage}" "${tarball}"
  mkdir -p "${stage}"
  cp -a "${root}/usr/bin" "${stage}/bin"
  cp -a "${root}/usr/share" "${stage}/share"
  install_script_contents > "${stage}/install.sh"
  chmod +x "${stage}/install.sh"
  tar -C "${DIST_DIR}" -czf "${tarball}" "${PKG_NAME}-${VERSION}-linux-${ARCH}"
  rm -rf "${stage}"
  echo "    [tar] ${tarball}"
}

install_local() {
  local root="$1"
  local prefix="${HOME}/.local"
  local data_home="${XDG_DATA_HOME:-${HOME}/.local/share}"
  install -d "${prefix}/bin" "${data_home}/applications" \
    "${data_home}/icons/hicolor/scalable/apps" \
    "${data_home}/icons/hicolor/scalable/status" \
    "${data_home}/metainfo"
  install -m 755 "${root}/usr/bin/${BIN_NAME}" "${prefix}/bin/${BIN_NAME}"
  sed "s|^Exec=.*|Exec=${prefix}/bin/${BIN_NAME}|" \
    "${root}/usr/share/applications/${APP_ID}.desktop" \
    > "${data_home}/applications/${APP_ID}.desktop"
  cp -f "${root}/usr/share/icons/hicolor/scalable/apps/"*.svg "${data_home}/icons/hicolor/scalable/apps/"
  cp -f "${root}/usr/share/icons/hicolor/scalable/status/"*.svg "${data_home}/icons/hicolor/scalable/status/"
  cp -f "${root}/usr/share/metainfo/${APP_ID}.metainfo.xml" "${data_home}/metainfo/"
  command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "${data_home}/icons/hicolor" >/dev/null 2>&1 || true
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "${data_home}/applications" >/dev/null 2>&1 || true
  echo "Installed MSnip-RS to ${prefix}/bin/${BIN_NAME}"
}

for fmt in "${FORMAT_LIST[@]}"; do
  case "${fmt}" in
    deb) package_deb "${SYSROOT}" ;;
    rpm) package_rpm "${SYSROOT}" ;;
    arch) package_arch "${SYSROOT}" ;;
    appimage) package_appimage "${SYSROOT}" ;;
    tar) package_tar "${SYSROOT}" ;;
  esac
done

if [[ "${INSTALL_LOCAL}" -eq 1 ]]; then
  install_local "${SYSROOT}"
fi

echo "==> Done. Artifacts in ${DIST_DIR}:"
ls -lh "${DIST_DIR}"
