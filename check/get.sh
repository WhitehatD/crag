#!/usr/bin/env bash
# Puts the crag of this action's own version in a folder of its own, and says where
# in the output `crag`. GitHub has to vouch first that crag's release workflow built
# it: until then nothing of the download is unpacked or run.
set -euo pipefail

repo=WhitehatD/crag

stop() {
  echo "::error::$1"
  exit 1
}

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=x86_64-unknown-linux-gnu ;;
  *) stop "The crag check runs on Linux with an x64 processor. Use runs-on: ubuntu-latest" ;;
esac

here=$(cd "$(dirname "$0")" && pwd)
version=$(sed -n '/^version = /{s/^version = "\([0-9A-Za-z.-]*\)"$/\1/p;q;}' "$here/../Cargo.toml")
[ -n "$version" ] || stop "This copy of the action does not say which version it is"

name="crag-v$version-$target"
folder=$(mktemp -d "$RUNNER_TEMP/crag-XXXXXX")
gh release download "v$version" --repo "$repo" --pattern "$name.tar.gz" --dir "$folder" ||
  stop "crag v$version could not be downloaded from GitHub"
gh attestation verify "$folder/$name.tar.gz" --repo "$repo" \
  --signer-workflow "$repo/.github/workflows/release.yml" ||
  stop "GitHub does not vouch for this download, so it is not used"

tar -xzf "$folder/$name.tar.gz" -C "$folder" "$name/crag"
crag="$folder/$name/crag"
# An older release has a true attestation too.
[ "$("$crag" --version)" = "crag $version" ] || stop "The download is not crag v$version"
echo "crag=$crag" >>"$GITHUB_OUTPUT"
