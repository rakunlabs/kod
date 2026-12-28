#!/bin/sh
# Installs dist/kod.exe for Windows from WSL, and the command `kod` for WSL terminals.
#
# KOD_WINDOWS_DIR  where to put kod.exe (default: %LOCALAPPDATA%\Programs\kod)
# KOD_INSTALL_DIR  where to put the command (default: ~/.local/bin)
set -eu

fail() {
    echo "kod: $1" >&2
    exit 1
}

command -v wslpath >/dev/null 2>&1 || fail "this only works in WSL"
cd "$(dirname "$0")/.."
[ -f dist/kod.exe ] || fail "dist/kod.exe is missing, run make build-windows"

if [ -z "${KOD_WINDOWS_DIR:-}" ]; then
    data="$(cd /mnt/c && cmd.exe /c 'echo %LOCALAPPDATA%' 2>/dev/null | tr -d '\r')"
    [ -n "$data" ] || fail "could not find the Windows folder, set KOD_WINDOWS_DIR"
    KOD_WINDOWS_DIR="$(wslpath -u "$data")/Programs/kod"
fi
bin="${KOD_INSTALL_DIR:-$HOME/.local/bin}"
if [ -e "$bin/kod" ] && [ ! -L "$bin/kod" ]; then
    fail "$bin/kod is another program, such as kod for Linux. Remove it first"
fi

mkdir -p "$KOD_WINDOWS_DIR" "$bin"
cp dist/kod.exe "$KOD_WINDOWS_DIR/kod.exe" || fail "could not replace kod.exe, close kod first"
cp scripts/kod "$KOD_WINDOWS_DIR/kod"
chmod +x "$KOD_WINDOWS_DIR/kod"
ln -sfn "$KOD_WINDOWS_DIR/kod" "$bin/kod"

echo "Installed kod.exe in $KOD_WINDOWS_DIR"
case ":$PATH:" in
    *":$bin:"*) echo "Run \"kod .\" in a WSL terminal to open a folder." ;;
    *) echo "Add $bin to your PATH, then run \"kod .\" in a WSL terminal." ;;
esac
