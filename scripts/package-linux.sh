#!/usr/bin/env bash
# Packs a built binary as .tar.gz, .deb, .rpm and Arch .pkg.tar.zst.
#
#   scripts/package-linux.sh <binary> <output folder>
#
# Needs dpkg-deb, rpmbuild, zstd and GNU tar. Build the binary on the oldest distribution
# that should be able to run it: it needs at least the glibc it was built with.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <binary> <output folder>" >&2
  exit 2
fi

BINARY=$(realpath "$1")
mkdir -p "$2"
OUT=$(realpath "$2")
cd "$(dirname "$0")/.."

VER=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
SUMMARY="Cross-platform SFTP, FTP, and FTPS client built with Rust and Rune"
# What the binary really needs, so that the packages can't promise too little.
GLIBC=$(grep -aoE 'GLIBC_2\.[0-9]+' "$BINARY" | sed 's/GLIBC_//' | sort -Vu | tail -n1)
echo "hashi $VER, needs glibc $GLIBC"

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

# Everything in the packages belongs to root, whoever runs this script.
TAR=(tar --owner=0 --group=0 --numeric-owner --sort=name)

# 1. Tarball for any distribution
STAGE="hashi-v${VER}-linux-x64"
mkdir "$WORK/$STAGE"
install -m755 "$BINARY" "$WORK/$STAGE/hashi"
install -m644 README.md LICENSE "$WORK/$STAGE/"
"${TAR[@]}" -C "$WORK" -czf "$OUT/$STAGE.tar.gz" "$STAGE"

# Files shared by the three packages
ROOT="$WORK/root"
install -Dm755 "$BINARY" "$ROOT/usr/bin/hashi"
install -Dm644 assets/logo-squircle.png "$ROOT/usr/share/icons/hicolor/512x512/apps/hashi.png"
install -Dm644 /dev/stdin "$ROOT/usr/share/applications/hashi.desktop" <<EOF
[Desktop Entry]
Name=Hashi
Comment=SFTP, FTP and FTPS Client
Exec=/usr/bin/hashi
Icon=hashi
Terminal=false
Type=Application
Categories=Network;FileTransfer;Development;
EOF
find "$ROOT" -type d -exec chmod 755 {} +
SIZE=$(du -sb "$ROOT/usr" | cut -f1)

# 2. Debian and Ubuntu
DEB="$WORK/deb"
mkdir "$DEB"
cp -a "$ROOT/usr" "$DEB/usr"
install -Dm644 /dev/stdin "$DEB/DEBIAN/control" <<EOF
Package: hashi
Version: ${VER}
Section: net
Priority: optional
Architecture: amd64
Installed-Size: $((SIZE / 1024))
Depends: libc6 (>= ${GLIBC}), libgcc-s1, libxkbcommon0, libwayland-client0
Maintainer: Hashi Contributors <noreply@github.com>
Homepage: https://github.com/JustKatze/hashi
Description: ${SUMMARY}
EOF
chmod 755 "$DEB" "$DEB/DEBIAN"
dpkg-deb --root-owner-group -Zxz --build "$DEB" "$OUT/hashi-v${VER}-linux-amd64.deb"

# 3. Fedora, RHEL and openSUSE. The libraries are named by soname, because their packages
#    are called differently on each of them. rpm adds what the binary links to by itself.
mkdir -p "$WORK/rpm/SPECS"
cat > "$WORK/rpm/SPECS/hashi.spec" <<EOF
Name: hashi
Version: ${VER}
Release: 1
Summary: ${SUMMARY}
License: MIT
URL: https://github.com/JustKatze/hashi
Requires: libxkbcommon.so.0()(64bit)
Requires: libwayland-client.so.0()(64bit)

%description
Fast, minimalist SFTP, FTP, and FTPS client built with Rust and Rune.

%install
mkdir -p %{buildroot}
cp -a ${ROOT}/usr %{buildroot}/usr

%files
%defattr(-,root,root,-)
/usr/bin/hashi
/usr/share/applications/hashi.desktop
/usr/share/icons/hicolor/512x512/apps/hashi.png
EOF
rpmbuild --quiet --define "_topdir $WORK/rpm" --define "_build_id_links none" \
  --define "debug_package %{nil}" --define "__strip /bin/true" \
  --target x86_64 -bb "$WORK/rpm/SPECS/hashi.spec"
cp "$WORK/rpm/RPMS/x86_64/"*.rpm "$OUT/hashi-v${VER}-linux-x86_64.rpm"

# 4. Arch Linux
cat > "$ROOT/.PKGINFO" <<EOF
pkgname = hashi
pkgbase = hashi
pkgver = ${VER}-1
pkgdesc = ${SUMMARY}
url = https://github.com/JustKatze/hashi
builddate = $(date +%s)
packager = Hashi Contributors
size = ${SIZE}
arch = x86_64
license = MIT
depend = glibc
depend = gcc-libs
depend = libxkbcommon
depend = wayland
EOF
"${TAR[@]}" -C "$ROOT" --zstd -cf "$OUT/hashi-v${VER}-linux-x86_64.pkg.tar.zst" .PKGINFO usr

ls -l "$OUT"
