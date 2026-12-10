#!/usr/bin/env bash
# Writes update.json, the release file the daily update check downloads
# (docs/dev/usage-stats.md).  Run by `dist` when it builds a release; the shape is the part of
# GitHub's release object that src/app/update_check/parse.rs reads.

set -euo pipefail

cd "$(dirname "$0")/.."

version=$(awk -F'"' '/^\[/ { s = ($0 == "[package]") } s && /^version *=/ { print $2; exit }' Cargo.toml)
[[ -n $version ]] || { echo "error: no version under [package] in Cargo.toml" >&2; exit 1; }

# The `## [x.y.z]` section body.  Without one the release still notifies, with no notes.
notes=$(awk -v h="## [$version]" '
    index($0, h) == 1 { on = 1; next }
    on && (/^## / || /^\[[^]]*\]: /) { exit }
    on
' CHANGELOG.md)

jq -n --arg tag "v$version" --arg body "$notes" '{tag_name: $tag, body: $body}' >update.json
