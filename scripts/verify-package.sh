#!/usr/bin/env bash
# Installs the package for the distribution this runs on and checks the result.
# Meant for a throwaway container:
#
#   docker run --rm -v "$PWD/out:/dist:ro" -v "$PWD/scripts:/scripts:ro" \
#     debian:12 bash /scripts/verify-package.sh /dist
set -euo pipefail

DIST=${1:?usage: $0 <folder with the packages>}
. /etc/os-release
case "$ID" in
  debian | ubuntu)
    apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "$DIST"/hashi-*-linux-amd64.deb >/dev/null
    FILES=$(dpkg -L hashi)
    ;;
  fedora)
    dnf install -y -q "$DIST"/hashi-*-linux-x86_64.rpm
    FILES=$(rpm -ql hashi)
    ;;
  arch)
    # The container has no access to the kernel features pacman's sandbox wants.
    pacman -Syu --noconfirm --disable-sandbox >/dev/null
    pacman -U --noconfirm --disable-sandbox "$DIST"/hashi-*-linux-x86_64.pkg.tar.zst
    FILES=$(pacman -Qlq hashi)
    ;;
  *)
    echo "unknown distribution: $ID" >&2
    exit 2
    ;;
esac

failed=0
fail() {
  echo "FAILED: $*" >&2
  failed=1
}

for file in $FILES; do
  owner=$(stat -c %u:%g "$file")
  [[ "$owner" == 0:0 ]] || fail "$file belongs to $owner"
done
[[ "$(stat -c %a /usr/bin/hashi)" == 755 ]] || fail "/usr/bin/hashi isn't executable for everyone"

LINKS=$(ldd /usr/bin/hashi 2>&1) || fail "ldd: $LINKS"
! grep -E "not found" <<<"$LINKS" || fail "/usr/bin/hashi doesn't run here"

# Loaded at run time, so ldd doesn't list them.
CACHE=$(ldconfig -p)
for lib in libxkbcommon.so.0 libwayland-client.so.0; do
  grep -q "$lib" <<<"$CACHE" || fail "$lib is missing"
done

[[ $failed == 0 ]] && echo "OK on $PRETTY_NAME"
exit $failed
