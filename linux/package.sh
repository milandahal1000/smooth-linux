#!/bin/bash
# Run after cargo build --release --locked in the source checkout.
set -euo pipefail
cd "$(dirname "$0")/.."
binary=target/release/smooth
test -x "$binary" || { echo "Build the release binary first." >&2; exit 1; }
"$binary" --version
mkdir -p out
stage=$(mktemp -d out/.package-XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
name=smooth-linux-$(uname -m)
mkdir "$stage/$name"
install -m755 "$binary" "$stage/$name/smooth"
install -m644 LICENSE docs/LINUX.md "$stage/$name/"
git rev-parse HEAD >"$stage/$name/REVISION"
tar --sort=name --mtime="@$(git log -1 --format=%ct)" --owner=0 --group=0 --numeric-owner \
    -C "$stage" -cf - "$name" | gzip -n > "$stage/$name.tar.gz"
git archive --format=tar --prefix=smooth-linux-source/ HEAD | gzip -n > "$stage/smooth-linux-source.tar.gz"
(
    cd "$stage"
    sha256sum "$name.tar.gz" smooth-linux-source.tar.gz > SHA256SUMS
    sha256sum --check SHA256SUMS
)
mv "$stage/"{*.tar.gz,SHA256SUMS} out/
echo "Packages and checksums are in out/"
