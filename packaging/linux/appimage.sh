#!/usr/bin/env bash
set -euo pipefail

bundle=${1:?Missing bundle}
architecture=${2:?Missing architecture}
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
stage=$(dirname -- "$bundle")
appdir="$stage/ViaBox.AppDir"

runtime_version=20251108
case "$architecture" in
    amd64)
        runtime=runtime-x86_64
        digest=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
        ;;
    arm64)
        runtime=runtime-aarch64
        digest=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444
        ;;
    *)
        printf 'Unsupported AppImage architecture: %s\n' "$architecture" >&2
        exit 1
        ;;
esac

repository=https://github.com/AppImage/type2-runtime
url="$repository/releases/download/$runtime_version/$runtime"
curl --fail --silent --show-error --location --connect-timeout 15 --max-time 120 \
    --output "$stage/$runtime" "$url"
(cd -- "$stage" && printf '%s  %s\n' "$digest" "$runtime" | sha256sum --check)

install -d "$appdir/usr"
cp -a "$bundle" "$appdir/usr/bin"
ln -s usr/bin/viabox "$appdir/AppRun"
install -m 644 "$here/../../assets/icon.svg" "$appdir/viabox.svg"
ln -s viabox.svg "$appdir/.DirIcon"
sed 's|^Exec=/usr/bin/viabox$|Exec=viabox|' "$here/viabox.desktop" >"$appdir/viabox.desktop"
desktop-file-validate "$appdir/viabox.desktop"

licenses="$appdir/usr/bin/licenses"
curl --fail --silent --show-error --location --connect-timeout 15 --max-time 60 \
    --output "$licenses/appimage-runtime.txt" \
    "https://raw.githubusercontent.com/AppImage/type2-runtime/$runtime_version/LICENSE"
printf '%s\n' "Binary: $url" "SHA-256: $digest" "Source: $repository/tree/$runtime_version" \
    >"$licenses/appimage-runtime-source.txt"

# A type 2 AppImage consists of the ELF runtime followed by a SquashFS filesystem.
mksquashfs "$appdir" "$stage/viabox.squashfs" -noappend -all-root -comp zstd -no-progress
cat "$stage/$runtime" "$stage/viabox.squashfs" >"$bundle.AppImage"
chmod 755 "$bundle.AppImage"
