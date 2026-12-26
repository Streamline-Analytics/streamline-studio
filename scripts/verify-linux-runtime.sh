#!/usr/bin/env bash
# Run on the release builder before checksumming the Linux packages.
set -euo pipefail
export LC_ALL=C

case "$(dpkg --print-architecture)" in
  amd64) arch=x64 ;;
  arm64) arch=arm64 ;;
  *) echo "Unsupported Linux release architecture" >&2; exit 1 ;;
esac

# A newer host can hide missing GLIBC versions in bundled libraries.
if ! dpkg --compare-versions "$(getconf GNU_LIBC_VERSION | cut -d' ' -f2)" le 2.39; then
  echo "Use the Ubuntu 24.04 release builder for the Linux runtime checks" >&2
  exit 1
fi

check_libraries() {
  local report
  # ldd can return success even when it prints a missing library or symbol version.
  if ! report=$(LD_LIBRARY_PATH="${2:-}" ldd "$1" 2>&1) || grep -q 'not found' <<<"$report"; then
    grep 'not found' <<<"$report" >&2 || echo "$report" >&2
    exit 1
  fi
  echo "Verified shared libraries for $1"
}

temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
tar -xzf "streamline-cli-linux-$arch.tar.gz" -C "$temp" streamline
"$temp/streamline" --version
dpkg-deb -x target/release/bundle/deb/*.deb "$temp/deb"
check_libraries "$temp/deb/usr/bin/streamline-studio"

if [[ "$arch" == x64 ]]; then
  appimage=$(realpath target/release/bundle/appimage/*.AppImage)
  (cd "$temp" && "$appimage" --appimage-extract >/dev/null)
  root="$temp/squashfs-root/usr"
  check_libraries "$root/bin/streamline-studio" "$root/lib"
fi
