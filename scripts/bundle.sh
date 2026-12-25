#!/bin/bash
# Builds Peekabyte.app into a folder:
#   scripts/bundle.sh FOLDER
set -euo pipefail
cd "$(dirname "$0")/.."
new=$1/Peekabyte.app

cargo build --release --locked -p peekabyte
version=$(cargo pkgid -p peekabyte | sed 's/.*[#@]//')

mkdir -p "$new/Contents/MacOS" "$new/Contents/Resources"
cp crates/app/Info.plist "$new/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$new/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$version" "$new/Contents/Info.plist"
cp crates/app/icon.icns "$new/Contents/Resources/icon.icns"
cp LICENSE crates/app/fonts/OFL-STIXTwoMath.txt packaging/third-party-licenses.txt "$new/Contents/Resources/"
cp target/release/peekabyte target/release/peekabyte-draw "$new/Contents/MacOS/"
codesign --force --sign - "$new/Contents/MacOS/peekabyte-draw"
codesign --force --sign - "$new"
