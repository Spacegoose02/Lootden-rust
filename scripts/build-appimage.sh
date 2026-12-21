#!/usr/bin/env bash
# Packs the Linux desktop app as an AppImage (one file that runs on most distributions and
# updates itself, see lootden-desktop update.rs). Needs a release build and appimagetool:
#   cargo build --release -p lootden-desktop
#   scripts/build-appimage.sh <version> <appimagetool> [out-dir]
set -euo pipefail
version="$1"
tool="$2"
out="${3:-dist}"
root="$(cd "$(dirname "$0")/.." && pwd)"
app="$(mktemp -d)/LootDen.AppDir"
mkdir -p "$app/usr/bin" "$out"
cp "$root/target/release/lootden-desktop" "$app/usr/bin/lootden-native"
cp "$root/packaging/linux/lootden-native.desktop" "$app/lootden-native.desktop"
cp "$root/crates/lootden-server/assets/pwa/icon-512.png" "$app/lootden-native.png"
cat > "$app/AppRun" <<'EOF'
#!/bin/sh
here="$(dirname "$(readlink -f "$0")")"
exec "$here/usr/bin/lootden-native" "$@"
EOF
chmod +x "$app/AppRun" "$app/usr/bin/lootden-native"
ARCH=x86_64 "$tool" "$app" "$out/LootDen-native-$version-linux-x86_64.AppImage"
