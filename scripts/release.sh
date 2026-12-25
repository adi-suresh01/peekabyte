#!/bin/bash
# Makes what a release needs, in dist/:
#   peekabyte-arm64-VERSION.tar.gz   the app and its command, for the GitHub release
#   peekabyte.rb                     the Homebrew formula, for the tap
# Changes nothing outside of dist/, and publishes nothing.
set -euo pipefail
cd "$(dirname "$0")/.."

scripts/licenses.py --check
version=$(cargo pkgid -p peekabyte | sed 's/.*[#@]//')
name=peekabyte-arm64-$version
[ "$(uname -m)" = arm64 ] || { echo "Releases are made on a Mac with Apple silicon."; exit 1; }

rm -rf dist
mkdir -p "dist/$name"
scripts/bundle.sh "dist/$name"
cp scripts/md "dist/$name/md"
if grep -rqF "$HOME" "dist/$name"; then
  echo "The app contains paths of this Mac:"; grep -rlF "$HOME" "dist/$name"; exit 1
fi
# Only plain names in the archive, and none of the extra files of macOS.
COPYFILE_DISABLE=1 tar -C dist --no-xattrs --uid 0 --gid 0 -czf "dist/$name.tar.gz" "$name"
rm -rf "dist/$name"
sum=$(shasum -a 256 "dist/$name.tar.gz" | cut -d' ' -f1)
sed -e "s/@VERSION@/$version/g" -e "s/@SHA256@/$sum/" packaging/peekabyte.rb > dist/peekabyte.rb

echo "dist/$name.tar.gz ($(du -h "dist/$name.tar.gz" | cut -f1 | tr -d ' '))"
echo "dist/peekabyte.rb"
echo "To publish: put the first into the GitHub release v$version, and the second into"
echo "Formula/ of adi-suresh01/homebrew-tap."
