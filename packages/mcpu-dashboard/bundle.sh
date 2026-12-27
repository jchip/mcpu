#!/bin/sh
# Builds "mcpu Dashboard.app" so Spotlight, Finder and the Dock can launch the dashboard.
# Usage: ./bundle.sh [--install]   (--install copies it to ~/Applications)
set -e

cd "$(dirname "$0")"
NAME="mcpu Dashboard"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
APP="target/release/$NAME.app"

cargo build --release

# Assemble in a fresh folder, then sync it over the old bundle.
STAGE="$(mktemp -d)/$NAME.app"
mkdir -p "$STAGE/Contents/MacOS" "$STAGE/Contents/Resources"
cp target/release/mcpu-dashboard "$STAGE/Contents/MacOS/mcpu-dashboard-bin"
cp assets/mcpu.icns "$STAGE/Contents/Resources/mcpu.icns"

# Apps opened from Finder get a bare PATH. Load the login shell's PATH so `mcpu` and `node` resolve.
cat > "$STAGE/Contents/MacOS/mcpu-dashboard" <<'EOF'
#!/bin/sh
dir="$(cd "$(dirname "$0")" && pwd)"
p="$("${SHELL:-/bin/zsh}" -lic 'printf "\n__MCPU_PATH__%s\n" "$PATH"' </dev/null 2>/dev/null | sed -n 's/^__MCPU_PATH__//p' | tail -1)"
[ -n "$p" ] && export PATH="$p"
exec "$dir/mcpu-dashboard-bin" "$@"
EOF
chmod +x "$STAGE/Contents/MacOS/mcpu-dashboard"

cat > "$STAGE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$NAME</string>
  <key>CFBundleDisplayName</key><string>$NAME</string>
  <key>CFBundleIdentifier</key><string>dev.pages.mcpu.dashboard</string>
  <key>CFBundleExecutable</key><string>mcpu-dashboard</string>
  <key>CFBundleIconFile</key><string>mcpu</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF

mkdir -p "$APP"
rsync -a --delete "$STAGE/" "$APP/"
echo "Built $APP"

if [ "$1" = "--install" ]; then
  DEST="$HOME/Applications/$NAME.app"
  mkdir -p "$DEST"
  rsync -a --delete "$APP/" "$DEST/"
  mdimport "$DEST" 2>/dev/null || true
  echo "Installed $DEST"
fi
