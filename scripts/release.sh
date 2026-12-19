#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/a.sh"
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
CARGO=src-tauri/Cargo.toml

die() { echo "Error: $*" >&2; exit 1; }

cargo_version() {
  awk '/^\[/{p=($0=="[package]")}
       p && /^version[[:space:]]*=/{ split($0,a,"\""); print a[2]; exit }' "$CARGO"
}

latest_tag() {
  { git ls-remote --tags --refs origin 'v*' 2>/dev/null | sed 's#.*refs/tags/v##' || true
    git tag -l 'v*' | sed 's/^v//'; } \
  | grep -E '^[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -n1 || true
}

[ -z "$(git status --porcelain)" ] || die "working tree is not clean"

CUR=$(cargo_version)
[ -n "$CUR" ] || die "version not found in $CARGO"
LAST=$(latest_tag)

echo "Cargo.toml: $CUR"
echo "Last tag:   ${LAST:+v}${LAST:-none}"
read -rp "New version (Enter = $CUR): " NEW
NEW=${NEW:-$CUR}

[[ "$NEW" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "format must be X.Y.Z"
if [ -n "$LAST" ]; then
  [ "$NEW" != "$LAST" ] && [ "$(printf '%s\n%s\n' "$NEW" "$LAST" | sort -V | tail -n1)" = "$NEW" ] \
    || die "v$NEW is not newer than v$LAST"
fi

read -rp "Release v$NEW? [y/N] " OK
[ "$OK" = "y" ] || { echo "Cancelled."; exit 0; }

if [ "$NEW" != "$CUR" ]; then
  awk -v new="$NEW" '
    /^\[/{p=($0=="[package]")}
    p && !done && /^version[[:space:]]*=/{ print "version = \"" new "\""; done=1; next }
    {print}' "$CARGO" > "$CARGO.tmp" && mv "$CARGO.tmp" "$CARGO"
  [ "$(cargo_version)" = "$NEW" ] || die "failed to update $CARGO"
  cargo update --workspace --offline --manifest-path "$CARGO" >/dev/null
  git add -u
  git commit -m "Release v$NEW"
fi

git tag "v$NEW"
git push origin HEAD "v$NEW"
echo "Done: v$NEW pushed."
