#!/usr/bin/env bash
set -euo pipefail

tag=${1:?Pass the version tag}
out=${2:?Pass the output directory}
version_pattern='^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'

if [[ ! $tag =~ $version_pattern ]]; then
    echo "Invalid release tag: $tag" >&2
    exit 1
fi

mkdir -p -- "$out"

if [[ "$out/CHANGELOG.md" -ef CHANGELOG.md ]]; then
    echo 'Choose an output directory separate from the source changelog.' >&2
    exit 1
fi

printf '# Changelog\n' > "$out/CHANGELOG.md"

# Walk the tags reachable from this release, including lightweight tags.
current=$tag
while [[ -n $current ]]; do
    version=${current#v}
    ref="refs/tags/$current"
    git rev-parse --verify --quiet "$ref^{commit}" > /dev/null
    previous=

    if git rev-parse --verify --quiet "$ref^" > /dev/null; then
        previous=$(git describe --tags --abbrev=0 \
            --match 'v[0-9]*.[0-9]*.[0-9]*' --match '[0-9]*.[0-9]*.[0-9]*' \
            "$ref^" 2>/dev/null || true)
    fi

    notes=$(awk -v section="v$version" '
        { sub(/\r$/, "") }

        /^## / {
            active = ($0 == "## " section)
            next
        }

        active && (started || NF) {
            print
            started = 1
        }
    ' CHANGELOG.md)

    if [[ -z $notes ]]; then
        range=$ref

        if [[ -n $previous ]]; then
            range="refs/tags/$previous..$ref"
        fi

        notes=$(git log --no-merges --format='- %s' "$range" |
            sed -E 's/^- (feat|fix|refactor|perf|docs|test|build|ci|chore|style|revert)(\([^)]+\))?!?: +/- /')

        if [[ -z $notes ]]; then
            notes="- Rebuild ViaBox $version."
        fi
    fi

    if [[ $current == "$tag" ]]; then
        printf '%s\n' "$notes" > "$out/RELEASE_NOTES.md"
    fi

    printf '\n## v%s\n\n%s\n' "$version" "$notes" >> "$out/CHANGELOG.md"
    current=$previous
done
