#!/usr/bin/env bash
# Publish the prebuilt GitHub Release Arch package to AUR as msnip-rs-bin.
#
# Required env:
#   VERSION    Upstream version without leading "v" (e.g. 0.1.0)
#   SHA256     SHA-256 of msnip-rs-<VERSION>-1-x86_64.pkg.tar.zst
# Optional env:
#   AUR_PKGNAME           AUR package name (default: msnip-rs-bin)
#   AUR_SSH_PRIVATE_KEY   Private key added to the AUR account (or use existing ssh-agent)
#   AUR_DRY_RUN           Set to 1 to render PKGBUILD/.SRCINFO without pushing to AUR
#   OUTPUT_DIR            Copy final PKGBUILD and .SRCINFO into this directory
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
AUR_PKGNAME="${AUR_PKGNAME:-msnip-rs-bin}"
AUR_DRY_RUN="${AUR_DRY_RUN:-0}"

: "${VERSION:?VERSION is required}"
: "${SHA256:?SHA256 is required}"

TMP_DIR="$(mktemp -d)"
SSH_AGENT_PID=""
cleanup() {
  if [[ -n "$SSH_AGENT_PID" ]]; then
    kill "$SSH_AGENT_PID" >/dev/null 2>&1 || true
  fi
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

BUILD_DIR="${TMP_DIR}/pkg"
mkdir -p "$BUILD_DIR"

sed -e "s/@VERSION@/${VERSION}/g" -e "s/@SHA256@/${SHA256}/g" \
  "${ROOT_DIR}/packaging/aur/PKGBUILD" > "${BUILD_DIR}/PKGBUILD"

# AUR requires .SRCINFO to match PKGBUILD; generate it with makepkg (never as root).
if command -v makepkg >/dev/null 2>&1; then
  (cd "$BUILD_DIR" && makepkg --printsrcinfo > .SRCINFO)
elif command -v docker >/dev/null 2>&1; then
  docker run --rm -v "${BUILD_DIR}:/src:ro" archlinux:base-devel bash -c \
    'useradd -m builder && install -o builder -g builder /src/PKGBUILD /home/builder/PKGBUILD && su - builder -c "makepkg --printsrcinfo"' \
    > "${BUILD_DIR}/.SRCINFO"
else
  echo "error: neither makepkg nor docker is available to generate .SRCINFO" >&2
  exit 1
fi

if [[ -n "${OUTPUT_DIR:-}" ]]; then
  mkdir -p "$OUTPUT_DIR"
  cp "${BUILD_DIR}/PKGBUILD" "${BUILD_DIR}/.SRCINFO" "$OUTPUT_DIR/"
fi

if [[ "$AUR_DRY_RUN" == "1" ]]; then
  echo "Dry run complete; files are in ${BUILD_DIR} (and OUTPUT_DIR if set)."
  exit 0
fi

if [[ -n "${AUR_SSH_PRIVATE_KEY:-}" ]]; then
  eval "$(ssh-agent -s)" >/dev/null
  printf '%s\n' "$AUR_SSH_PRIVATE_KEY" > "${TMP_DIR}/aur_key"
  chmod 600 "${TMP_DIR}/aur_key"
  ssh-add "${TMP_DIR}/aur_key"
fi

mkdir -p "$HOME/.ssh"
chmod 700 "$HOME/.ssh"
ssh-keyscan aur.archlinux.org >> "$HOME/.ssh/known_hosts" 2>/dev/null || true

AUR_URL="ssh://aur@aur.archlinux.org/${AUR_PKGNAME}.git"
REPO_DIR="${TMP_DIR}/repo"
git init -q "$REPO_DIR"
git -C "$REPO_DIR" remote add origin "$AUR_URL"
if git -C "$REPO_DIR" fetch -q origin master 2>/dev/null; then
  git -C "$REPO_DIR" checkout -q -B master FETCH_HEAD
else
  git -C "$REPO_DIR" checkout -q -B master
fi

cp "${BUILD_DIR}/PKGBUILD" "${BUILD_DIR}/.SRCINFO" "$REPO_DIR/"
git -C "$REPO_DIR" add PKGBUILD .SRCINFO
if git -C "$REPO_DIR" diff --cached --quiet; then
  echo "AUR package ${AUR_PKGNAME} is already up to date."
  exit 0
fi

git -C "$REPO_DIR" config user.name >/dev/null 2>&1 || git -C "$REPO_DIR" config user.name "github-actions[bot]"
git -C "$REPO_DIR" config user.email >/dev/null 2>&1 || git -C "$REPO_DIR" config user.email "github-actions[bot]@users.noreply.github.com"
git -C "$REPO_DIR" commit -q -m "Update to ${VERSION}-1"
git -C "$REPO_DIR" push origin master
