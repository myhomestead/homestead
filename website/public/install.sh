#!/usr/bin/env sh
# Homestead installer for macOS and Linux
# Usage:
#   curl -fsSL https://myhomestead.dev/install.sh | sh
#   HOMESTEAD_VERSION=v0.1.0 curl -fsSL https://myhomestead.dev/install.sh | sh
#   HOMESTEAD_INSTALL_DIR=/usr/local/bin curl -fsSL https://myhomestead.dev/install.sh | sh

set -eu

REPO="myhomestead/homestead"
INSTALL_DIR="${HOMESTEAD_INSTALL_DIR:-$HOME/.local/bin}"

say() {
  printf '%s\n' "$*"
}

err() {
  printf 'homestead installer: %s\n' "$*" >&2
  exit 1
}

need_cmd() {
  command -v "$1" >/dev/null 2>&1 || err "required command '$1' not found"
}

detect_target() {
  os="$(uname -s)"
  arch="$(uname -m)"

  case "$os" in
    Darwin)
      case "$arch" in
        arm64|aarch64) printf 'aarch64-apple-darwin' ;;
        x86_64|amd64)  printf 'x86_64-apple-darwin' ;;
        *) err "unsupported macOS architecture: $arch" ;;
      esac
      ;;
    Linux)
      case "$arch" in
        x86_64|amd64)  printf 'x86_64-unknown-linux-gnu' ;;
        aarch64|arm64) printf 'aarch64-unknown-linux-gnu' ;;
        *) err "unsupported Linux architecture: $arch" ;;
      esac
      ;;
    *)
      err "unsupported operating system: $os (on Windows, use install.ps1)"
      ;;
  esac
}

resolve_version() {
  if [ -n "${HOMESTEAD_VERSION:-}" ]; then
    case "$HOMESTEAD_VERSION" in
      v*) printf '%s' "$HOMESTEAD_VERSION" ;;
      *)  printf 'v%s' "$HOMESTEAD_VERSION" ;;
    esac
    return
  fi

  latest_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest")"
  tag="${latest_url##*/}"
  if [ -z "$tag" ] || [ "$tag" = "releases" ] || [ "$tag" = "latest" ]; then
    err "could not determine latest Homestead release from GitHub; set HOMESTEAD_VERSION (e.g. v0.1.0)"
  fi
  printf '%s' "$tag"
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    err "neither sha256sum nor shasum is installed"
  fi
}

main() {
  need_cmd curl
  need_cmd tar
  need_cmd awk
  need_cmd mktemp

  target="$(detect_target)"
  version="$(resolve_version)"
  archive="homestead-${version}-${target}.tar.gz"
  base_url="https://github.com/${REPO}/releases/download/${version}"

  tmpdir="$(mktemp -d)"
  trap 'rm -rf "$tmpdir"' EXIT INT TERM

  say "Downloading Homestead ${version} (${target})..."
  curl -fsSL "${base_url}/${archive}" -o "${tmpdir}/${archive}"
  curl -fsSL "${base_url}/SHA256SUMS.txt" -o "${tmpdir}/SHA256SUMS.txt"

  expected="$(awk -v file="$archive" '$2 == file { print $1 }' "${tmpdir}/SHA256SUMS.txt")"
  [ -n "$expected" ] || err "could not find checksum for ${archive} in SHA256SUMS.txt"
  actual="$(sha256_file "${tmpdir}/${archive}")"
  if [ "$expected" != "$actual" ]; then
    err "checksum mismatch for ${archive} (expected ${expected}, got ${actual})"
  fi

  tar -xzf "${tmpdir}/${archive}" -C "$tmpdir"
  bin_src="${tmpdir}/homestead-${version}-${target}/homestead"
  [ -f "$bin_src" ] || err "expected binary not found in archive"

  mkdir -p "$INSTALL_DIR"
  install -m 755 "$bin_src" "${INSTALL_DIR}/homestead"

  say ""
  say "Installed Homestead ${version} to ${INSTALL_DIR}/homestead"

  case ":${PATH}:" in
    *":${INSTALL_DIR}:"*) ;;
    *)
      say ""
      say "Add ${INSTALL_DIR} to your PATH to run 'homestead' from anywhere:"
      say "  export PATH=\"${INSTALL_DIR}:\$PATH\""
      ;;
  esac

  say ""
  say "Get started:"
  say "  homestead serve --open"
}

main "$@"
