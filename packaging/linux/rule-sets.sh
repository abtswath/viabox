#!/usr/bin/env bash
set -euo pipefail

bundle=${1:?Missing package directory}
repository='https://github.com/lyc8503/sing-box-rules'
refs=$(git ls-remote --heads "$repository" 'refs/heads/rule-set-*')
declare -A commits
while read -r commit ref; do
    if [[ $commit =~ ^[0-9a-f]{40}$ && $ref =~ ^refs/heads/rule-set-(geoip|geosite)$ ]]; then
        commits[${BASH_REMATCH[1]}]=$commit
    fi
done <<<"$refs"

mkdir -p -- "$bundle/rule-sets" "$bundle/licenses"
sources="$bundle/licenses/rule-sets-source.txt"
printf '%s\n' \
    'ViaBox bundled sing-box rule sets' \
    'Upstream data: https://github.com/Loyalsoldier/v2ray-rules-dat' \
    "Build instructions: $repository" >"$sources"
for file in geoip-cn.srs geosite-cn.srs geosite-google.srs geosite-private.srs; do
    commit=${commits[${file%%-*}]:?Missing rule set branch}
    path="$bundle/rule-sets/$file"
    url="https://raw.githubusercontent.com/lyc8503/sing-box-rules/$commit/$file"
    curl --fail --silent --show-error --location --connect-timeout 15 --max-time 60 \
        --output "$path" "$url"
    if [[ $(head -c 3 "$path") != SRS || $(wc -c <"$path") -le 4 ]]; then
        printf 'Invalid rule set from %s\n' "$url" >&2
        exit 1
    fi
    hash=$(sha256sum <"$path")
    printf '\n%s/blob/%s/%s\nSHA-256: %s\n' "$repository" "$commit" "$file" "${hash%% *}" >>"$sources"
done
