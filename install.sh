#!/usr/bin/env bash
# KryptonDB single-script installer for systems without Node.
# Usage: curl -fsSL https://raw.githubusercontent.com/nhrbuilds/kryptondb/main/install.sh | bash
# Prefer install.mjs if you have node/bun/yarn (cross-platform, no bash dependency).
set -euo pipefail

REPO="nhrbuilds/kryptondb"
INSTALL_BIN="${INSTALL_BIN:-$HOME/.local/bin}"
VERSION="${VERSION:-latest}"

OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|amd64) ARCH="x86_64" ;;
  aarch64|arm64) ARCH="aarch64" ;;
  *) echo "unsupported arch: $ARCH" >&2; exit 1 ;;
esac
case "$OS" in
  linux) TARGET="linux-${ARCH}" ;;
  darwin) TARGET="darwin-${ARCH}" ;;
  *) echo "unsupported OS: $OS" >&2; exit 1 ;;
esac

mkdir -p "$INSTALL_BIN"

if [ -z "${VERSION}" ] || [ "$VERSION" = "latest" ]; then
  API_URL="https://api.github.com/repos/${REPO}/releases/latest"
  # Portable tag extraction (no grep -P; works on BSD/BusyBox/macOS grep).
  VERSION="$(curl -fsSL "$API_URL" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -1)"
  if [ -z "${VERSION}" ]; then
    echo "failed to resolve latest release tag" >&2; exit 1
  fi
fi
TAG="${VERSION}"
ASSET="kryptondb-${TAG#v}-${TARGET}.tar.gz"
URL="https://github.com/${REPO}/releases/download/${TAG}/${ASSET}"

echo "Installing KryptonDB ${TAG} (${TARGET}) -> ${INSTALL_BIN}/kryptondb"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
curl -fsSL "$URL" -o "${TMP}/${ASSET}"

# Verify the release checksum before executing anything from the archive.
curl -fsSL "${URL}.sha256" -o "${TMP}/${ASSET}.sha256" || {
  echo "checksum unavailable for ${ASSET}; refusing to install an unverified binary" >&2
  exit 1
}
EXPECTED="$(awk '{print $1; exit}' "${TMP}/${ASSET}.sha256" | tr 'A-F' 'a-f')"
if [ -z "$EXPECTED" ]; then echo "empty checksum file" >&2; exit 1; fi
if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL="$(sha256sum "${TMP}/${ASSET}" | awk '{print $1}')"
else
  ACTUAL="$(shasum -a 256 "${TMP}/${ASSET}" | awk '{print $1}')"
fi
if [ "$ACTUAL" != "$EXPECTED" ]; then
  echo "checksum mismatch for ${ASSET}" >&2
  echo "  expected: $EXPECTED" >&2
  echo "  actual:   $ACTUAL" >&2
  exit 1
fi
echo "checksum ok (${EXPECTED})"

tar -xzf "${TMP}/${ASSET}" -C "$TMP"
BIN="$(find "$TMP" -maxdepth 2 -name kryptondb -type f | head -1)"
if [ -z "$BIN" ]; then echo "binary not found in archive" >&2; exit 1; fi
install -m 0755 "$BIN" "${INSTALL_BIN}/kryptondb"

# The licence and notice files travel with the binary: the release archive
# carries them, and they are installed beside it.
for NOTICE_FILE in LICENSE NOTICE; do
  if [ -f "${TMP}/${NOTICE_FILE}" ]; then
    install -m 0644 "${TMP}/${NOTICE_FILE}" "${INSTALL_BIN}/${NOTICE_FILE}"
  fi
done
if [ -d "${TMP}/THIRD-PARTY-LICENSES" ]; then
  rm -rf "${INSTALL_BIN}/THIRD-PARTY-LICENSES"
  cp -R "${TMP}/THIRD-PARTY-LICENSES" "${INSTALL_BIN}/THIRD-PARTY-LICENSES"
  chmod -R u=rwX,go=rX "${INSTALL_BIN}/THIRD-PARTY-LICENSES"
fi

echo "Installed. Add ${INSTALL_BIN} to PATH if needed:"
echo "  export PATH=\"${INSTALL_BIN}:\$PATH\""
"${INSTALL_BIN}/kryptondb" --version || "${INSTALL_BIN}/kryptondb" --help | head -3
echo "Run: kryptondb run --port 27017 --socket /tmp/kryptondb.sock"
