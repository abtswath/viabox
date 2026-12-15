#!/usr/bin/env bash
set -euo pipefail

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
output="$root/dist"
sing_box_archive=
system_packages=true
tarball=true
while (( $# > 0 )); do
    case "$1" in
        --portable-only)
            system_packages=false
            shift
            ;;
        --system-packages)
            system_packages=true
            shift
            ;;
        --no-tar)
            tarball=false
            shift
            ;;
        --output)
            (( $# >= 2 )) || fail '--output requires a directory'
            output=$2
            shift 2
            ;;
        --sing-box-archive)
            (( $# >= 2 )) || fail '--sing-box-archive requires a file'
            sing_box_archive=$2
            shift 2
            ;;
        -h|--help)
            printf '%s\n' 'Usage: bash packaging/linux/package.sh [--portable-only | --system-packages] [--no-tar] [--output DIR] [--sing-box-archive FILE]'
            exit 0
            ;;
        *) fail "Unknown option: $1" ;;
    esac
done

[[ $(uname -s) == Linux ]] || fail 'Run the Linux packaging script on Linux.'
for command in cargo curl git jq readelf sha256sum tar mksquashfs desktop-file-validate; do
    command -v "$command" >/dev/null || fail "Missing build tool: $command"
done

if [[ $system_packages == true ]]; then
    for tool in dpkg-deb rpmbuild rpm rpmdb; do
        command -v "$tool" >/dev/null || fail "Missing packaging tool: $tool"
    done
fi

mkdir -p -- "$output"
output=$(cd -- "$output" && pwd)
# Windows-mounted output directories under WSL may report every mode as 0777.
stage=$(mktemp -d -- /var/tmp/viabox-package.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT

manifest="$root/Cargo.toml"
version=$(cargo metadata --manifest-path "$manifest" --locked --no-deps --format-version 1 \
    | jq -er '.packages[] | select(.name == "viabox-app") | .version')
build_status=0
cargo build --manifest-path "$manifest" --release --locked -p viabox-app --bin viabox \
    --message-format=json-render-diagnostics >"$stage/cargo.jsonl" || build_status=$?
jq -r 'select(.reason == "compiler-message") | .message.rendered // empty' "$stage/cargo.jsonl" >&2
(( build_status == 0 )) || exit "$build_status"
executable=$(jq -er 'select(.reason == "compiler-artifact" and .target.name == "viabox") | .executable // empty' "$stage/cargo.jsonl")

elf_header=$(LC_ALL=C readelf -h -- "$executable")
case "$elf_header" in
    *ELF64*'Advanced Micro Devices X86-64'*) architecture=amd64 ;;
    *ELF64*AArch64*) architecture=arm64 ;;
    *) fail "Expected an amd64 or arm64 ELF executable at $executable" ;;
esac

repository='https://github.com/SagerNet/sing-box'
release_api='https://api.github.com/repos/SagerNet/sing-box/releases'
auth_header=
if [[ -n ${GH_TOKEN:-} ]]; then
    auth_header="Authorization: Bearer $GH_TOKEN"
fi
# Read the optional token from stdin to keep it out of curl's arguments.
release=$(curl --fail --silent --show-error --location --connect-timeout 15 --max-time 60 \
    -H 'Accept: application/vnd.github+json' -H 'X-GitHub-Api-Version: 2022-11-28' \
    -H @- "$release_api/latest" <<<"$auth_header")
tag=$(jq -er '.tag_name' <<<"$release")
[[ $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "Unexpected latest sing-box release tag: $tag"
engine_version=${tag#v}
engine_folder="sing-box-$engine_version-linux-$architecture"
archive_name="$engine_folder.tar.gz"
asset=$(jq -c --arg name "$archive_name" '.assets[] | select(.name == $name)' <<<"$release")
[[ -n $asset ]] || fail "Latest sing-box release $tag does not contain $archive_name."
download_url=$(jq -er '.browser_download_url' <<<"$asset")
digest=$(jq -r '.digest // ""' <<<"$asset")
[[ $digest =~ ^sha256:([a-fA-F0-9]{64})$ ]] || fail "Latest sing-box release $tag has no SHA-256 digest for $archive_name."
expected_hash=${BASH_REMATCH[1],,}

if [[ -z $sing_box_archive ]]; then
    sing_box_archive="$stage/$archive_name"
    archive_url=$download_url
    download_headers=()
    if [[ -n $auth_header ]]; then
        asset_id=$(jq -er '.id' <<<"$asset")
        archive_url="$release_api/assets/$asset_id"
        download_headers=(-H 'Accept: application/octet-stream' -H 'X-GitHub-Api-Version: 2022-11-28')
    fi
    printf 'Downloading %s\n' "$archive_url"
    curl --fail --silent --show-error --location --connect-timeout 15 --max-time 180 \
        -H @- "${download_headers[@]}" --output "$sing_box_archive" "$archive_url" <<<"$auth_header"
fi
actual_hash=$(sha256sum <"$sing_box_archive")
[[ ${actual_hash%% *} == "$expected_hash" ]] || fail "$sing_box_archive does not match $archive_name. Expected SHA-256 $expected_hash."

package_name="viabox-$version-linux-$architecture"
bundle="$stage/$package_name"
mkdir -p -- "$bundle/licenses"
install -m 755 -- "$executable" "$bundle/viabox"
install -m 644 -- "$root/LICENSE" "$bundle/licenses/GPL-3.0.txt"
bash "$root/packaging/linux/rule-sets.sh" "$bundle"
tar -xOzf "$sing_box_archive" -- "$engine_folder/sing-box" >"$bundle/sing-box"
tar -xOzf "$sing_box_archive" -- "$engine_folder/libcronet.so" >"$bundle/libcronet.so"
tar -xOzf "$sing_box_archive" -- "$engine_folder/LICENSE" >"$bundle/licenses/sing-box.txt"
chmod 755 -- "$bundle/sing-box"
chmod 644 -- "$bundle/libcronet.so" "$bundle/licenses/sing-box.txt"
printf '%s\n' \
    "sing-box $engine_version" \
    "Release: $repository/releases/tag/$tag" \
    "Binary: $download_url" \
    "SHA-256: $expected_hash" \
    "Source: $repository/tree/$tag" \
    "Source archive: $repository/archive/refs/tags/$tag.tar.gz" \
    >"$bundle/licenses/sing-box-source.txt"

bash "$root/packaging/linux/appimage.sh" "$bundle" "$architecture"
artifacts=("$package_name.AppImage")

if [[ $tarball == true ]]; then
    tar --owner=0 --group=0 --numeric-owner -czf "$stage/$package_name.tar.gz" -C "$stage" -- "$package_name"
    artifacts+=("$package_name.tar.gz")
fi

if [[ $system_packages == true ]]; then
    bash "$root/packaging/linux/system-packages.sh" "$bundle" "$stage" "$version" "$architecture"
    artifacts+=("$package_name.deb" "$package_name.rpm")
fi

publish=$(mktemp -d -- "$output/.viabox-package.XXXXXXXX")
trap 'rm -rf -- "$stage" "$publish"' EXIT
for artifact in "${artifacts[@]}"; do
    (cd -- "$stage" && sha256sum -- "$artifact" > "$artifact.sha256")
    cp -- "$stage/$artifact" "$stage/$artifact.sha256" "$publish/"
    mv -f -- "$publish/$artifact" "$publish/$artifact.sha256" "$output/"
    printf '%s\n' "$output/$artifact"
done
