#!/bin/bash
# Builds Peekabyte and installs it for the current user:
#   ~/Applications/Peekabyte.app
#   ~/.local/bin/md            opens files and folders in the app
#   ~/.local/bin/peekabyte     the same, for shells where md is something else
# Run it again to update. Replaces only what it installed itself.
set -euo pipefail
cd "$(dirname "$0")/.."

app=$HOME/Applications/Peekabyte.app
commands=("$HOME/.local/bin/md" "$HOME/.local/bin/peekabyte")
mark="# Installed by Peekabyte."

if [ -e "$app" ] && [ "$(defaults read "$app/Contents/Info" CFBundleIdentifier 2>/dev/null)" != local.peekabyte ]; then
  echo "$app is a different app. Move it away first."; exit 1
fi
for command in "${commands[@]}"; do
  if [ -e "$command" ] && ! grep -qF "$mark" "$command"; then
    echo "$command is a different command. Move it away first."; exit 1
  fi
done

# Put together elsewhere, so a failure leaves the installed app as it was.
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
scripts/bundle.sh "$tmp"

mkdir -p "$(dirname "$app")" "$HOME/.local/bin"
[ ! -e "$app" ] || mv "$app" "$tmp/old.app"
mv "$tmp/Peekabyte.app" "$app"
echo "Installed $app ($(du -sh "$app" | cut -f1 | tr -d ' '))"
for command in "${commands[@]}"; do
  cp scripts/md "$command"
  chmod +x "$command"
  echo "Installed $command"
done

case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *) echo "To use the md command, add ~/.local/bin to your PATH." ;;
esac
