#!/bin/bash
# Builds Peekabyte and installs it for the current user:
#   ~/Applications/Peekabyte.app
#   ~/.local/bin/md            opens files and folders in the app
# Run it again to update. Replaces only what it installed itself.
set -euo pipefail
cd "$(dirname "$0")/.."

app=$HOME/Applications/Peekabyte.app
command=$HOME/.local/bin/md
mark="# Installed by Peekabyte."

if [ -e "$app" ] && [ "$(defaults read "$app/Contents/Info" CFBundleIdentifier 2>/dev/null)" != local.peekabyte ]; then
  echo "$app is a different app. Move it away first."; exit 1
fi
if [ -e "$command" ] && ! grep -qF "$mark" "$command"; then
  echo "$command is a different command. Move it away first."; exit 1
fi

cargo build --release -p peekabyte

# Put together elsewhere, so a failure leaves the installed app as it was.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
new=$tmp/Peekabyte.app
mkdir -p "$new/Contents/MacOS" "$new/Contents/Resources"
cp crates/app/Info.plist "$new/Contents/Info.plist"
cp crates/app/icon.icns "$new/Contents/Resources/icon.icns"
cp LICENSE crates/app/fonts/OFL-STIXTwoMath.txt "$new/Contents/Resources/"
cp target/release/peekabyte target/release/peekabyte-draw "$new/Contents/MacOS/"
codesign --force --sign - "$new/Contents/MacOS/peekabyte-draw"
codesign --force --sign - "$new"

mkdir -p "$(dirname "$app")" "$(dirname "$command")"
[ ! -e "$app" ] || mv "$app" "$tmp/old.app"
mv "$new" "$app"
cat > "$command" <<'MD'
#!/bin/sh
# Installed by Peekabyte.
exec open -a "$HOME/Applications/Peekabyte.app" "$@"
MD
chmod +x "$command"

echo "Installed $app ($(du -sh "$app" | cut -f1 | tr -d ' '))"
echo "Installed $command"
case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *) echo "To use the md command, add ~/.local/bin to your PATH." ;;
esac
