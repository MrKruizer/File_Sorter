#!/usr/bin/env bash
# Build Sorter for Linux x64 and create a portable tar.gz plus (when dpkg-deb
# is available) a .deb package. Must be run on Linux; artifacts go to dist/.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

VERSION="$(awk '
  /^\[workspace\.package\]/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && $1 == "version" {
    value = $3
    gsub(/"/, "", value)
    print value
    exit
  }
' Cargo.toml)"
if [[ -z "${VERSION}" ]]; then
  echo "package-linux: workspace.package.version not found in Cargo.toml" >&2
  exit 1
fi

if [[ "${SKIP_BUILD:-0}" != "1" ]]; then
  cargo build --release --locked -p sorter-app
fi

EXE="target/release/sorter"
if [[ ! -f "${EXE}" ]]; then
  echo "package-linux: release binary not found: ${EXE}" >&2
  exit 1
fi
for required in LICENSE THIRD_PARTY_NOTICES.md assets/icon.png packaging/linux/sorter.desktop packaging/linux/README.txt packaging/linux/copyright.in; do
  if [[ ! -f "${required}" ]]; then
    echo "package-linux: missing ${required} (run python scripts/gen_third_party_notices.py?)" >&2
    exit 1
  fi
done

DIST="${ROOT}/dist"
STAGE_NAME="Sorter-${VERSION}-linux-x64"
STAGE="${DIST}/${STAGE_NAME}"
TARBALL="${DIST}/${STAGE_NAME}.tar.gz"
DEB="${DIST}/sorter_${VERSION}_amd64.deb"

mkdir -p "${DIST}"
rm -rf -- "${STAGE}"
mkdir -p "${STAGE}"

install -m 0755 "${EXE}" "${STAGE}/sorter"
install -m 0644 LICENSE "${STAGE}/LICENSE"
install -m 0644 THIRD_PARTY_NOTICES.md "${STAGE}/THIRD_PARTY_NOTICES.md"
install -m 0644 assets/icon.png "${STAGE}/sorter.png"
install -m 0644 packaging/linux/sorter.desktop "${STAGE}/sorter.desktop"
sed "s/@VERSION@/${VERSION}/g" packaging/linux/README.txt > "${STAGE}/README.txt"
: > "${STAGE}/sorter.portable"

rm -f -- "${TARBALL}"
tar -C "${DIST}" -czf "${TARBALL}" "${STAGE_NAME}"
echo "Portable archive: ${TARBALL}"

ARTIFACTS=("${TARBALL}")

if command -v dpkg-deb >/dev/null 2>&1; then
  DEBROOT="${DIST}/deb-sorter-${VERSION}"
  rm -rf -- "${DEBROOT}"
  mkdir -p "${DEBROOT}/DEBIAN" \
    "${DEBROOT}/usr/bin" \
    "${DEBROOT}/usr/share/applications" \
    "${DEBROOT}/usr/share/icons/hicolor/256x256/apps" \
    "${DEBROOT}/usr/share/doc/sorter"
  install -m 0755 "${EXE}" "${DEBROOT}/usr/bin/sorter"
  install -m 0644 packaging/linux/sorter.desktop "${DEBROOT}/usr/share/applications/sorter.desktop"
  install -m 0644 assets/icon.png "${DEBROOT}/usr/share/icons/hicolor/256x256/apps/sorter.png"
  install -m 0644 LICENSE "${DEBROOT}/usr/share/doc/sorter/LICENSE"
  install -m 0644 THIRD_PARTY_NOTICES.md "${DEBROOT}/usr/share/doc/sorter/THIRD_PARTY_NOTICES.md"
  install -m 0644 "${STAGE}/README.txt" "${DEBROOT}/usr/share/doc/sorter/README.txt"
  sed "s/@VERSION@/${VERSION}/g" packaging/linux/copyright.in > "${DEBROOT}/usr/share/doc/sorter/copyright"
  cat > "${DEBROOT}/DEBIAN/control" <<EOF
Package: sorter
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: amd64
Depends: libc6, libgcc-s1, libx11-6, libxcb1, libxcursor1, libxkbcommon0, libxkbcommon-x11-0, libgl1
Recommends: tesseract-ocr, tesseract-ocr-rus, tesseract-ocr-eng, zenity | kdialog
Maintainer: Sorter contributors <sorter@users.noreply.github.com>
Description: Sort files by date into YYYY/MM/DD folders
 Sorter is an offline desktop application (Rust + Slint) that moves files
 from a selected parent folder into YYYY/MM/DD/<type> and folders into
 YYYY/MM/DD/Folders, with overview, indexed search, OCR, duplicate search,
 journal and safe undo. It never deletes user files and sends no telemetry.
EOF
  chmod 0644 "${DEBROOT}/usr/share/doc/sorter/copyright"
  rm -f -- "${DEB}"
  dpkg-deb --build --root-owner-group "${DEBROOT}" "${DEB}"
  rm -rf -- "${DEBROOT}"
  echo "Debian package: ${DEB}"
  ARTIFACTS+=("${DEB}")
else
  echo "dpkg-deb not found; skipping .deb package" >&2
fi

(
  cd "${DIST}"
  : > SHA256SUMS-linux.txt
  for file in "${ARTIFACTS[@]}"; do
    sha256sum "$(basename "${file}")" >> SHA256SUMS-linux.txt
  done
)
echo "Checksums: ${DIST}/SHA256SUMS-linux.txt"
cat "${DIST}/SHA256SUMS-linux.txt"
