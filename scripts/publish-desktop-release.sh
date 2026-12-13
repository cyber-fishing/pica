#!/usr/bin/env bash
# Tag builds publish once, only after both local and remote bytes match.
set -euo pipefail
tag="$1"
assets="$2"
version="$(python3 -I -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["workspace"]["package"]["version"])')"
if [[ "$tag" != "v$version" || "$GITHUB_REPOSITORY" != cyber-fishing/pica ]]; then
  echo "repository or release tag does not match Pica $version" >&2
  exit 1
fi
python3 -I scripts/release_artifact.py verify "$tag" "$assets"
case "$(gh release view "$tag" --json isDraft --jq .isDraft 2>/dev/null || true)" in
  true|false)
    echo "release or draft $tag already exists, refusing to replace it" >&2
    exit 1
    ;;
esac
notes="docs/releases/$tag.md"
args=(--generate-notes)
if [[ -f "$notes" ]]; then
  args=(--notes-file "$notes")
fi
gh release create "$tag" "$assets"/* --verify-tag --draft --title "Pica $tag" "${args[@]}"
id="$(gh release view "$tag" --json apiUrl --jq .apiUrl | awk -F/ '{print $NF}')"
[[ "$id" =~ ^[0-9]+$ ]]
metadata="$(mktemp)"
trap 'rm -f "$metadata"' EXIT
gh api "repos/$GITHUB_REPOSITORY/releases/$id" > "$metadata"
python3 -I scripts/release_artifact.py verify "$tag" "$assets" draft "$metadata"
gh release edit "$tag" --draft=false --latest
gh api "repos/$GITHUB_REPOSITORY/releases/$id" > "$metadata"
python3 -I scripts/release_artifact.py verify "$tag" "$assets" published "$metadata"
