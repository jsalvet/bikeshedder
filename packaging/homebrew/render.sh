#!/bin/sh
# Print the Homebrew formula for a release: render.sh <version> <directory with the tarballs>
set -eu
version=$1
sha() { shasum -a 256 "$2/bikeshedder-$version-$1-apple-darwin.tar.gz" | cut -d' ' -f1; }
arm=$(sha aarch64 "$2")
intel=$(sha x86_64 "$2")
if [ -z "$arm" ] || [ -z "$intel" ]; then
  echo "render.sh: missing a macOS tarball for $version in $2" >&2
  exit 1
fi
sed -e '/^# The release workflow/,/^# Formula/d' \
  -e "s/@VERSION@/$version/g" -e "s/@SHA256_ARM@/$arm/" -e "s/@SHA256_INTEL@/$intel/" \
  "$(dirname "$0")/bikeshedder.rb"
