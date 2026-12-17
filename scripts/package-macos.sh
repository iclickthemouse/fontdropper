#!/usr/bin/env bash
# Builds FontDropper.app and a drag-to-Applications .dmg, on a Mac.
#
#   scripts/package-macos.sh
#
# Output: dist/FontDropper.app and dist/FontDropper-<version>-macos-<arch>.dmg
# Signs ad hoc unless MACOS_SIGN_IDENTITY names a Developer ID certificate in the keychain.
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
ARCH=$(uname -m)
TARGET_DIR=${CARGO_TARGET_DIR:-target}
APP=dist/FontDropper.app
DMG=dist/FontDropper-$VERSION-macos-$ARCH.dmg

cargo build --release
rm -rf dist/FontDropper.app dist/dmg "$DMG"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$TARGET_DIR/release/FontDropper" "$APP/Contents/MacOS/FontDropper"
cargo run --release --quiet --example make_icns -- "$APP/Contents/Resources/FontDropper.icns"
sed "s/@VERSION@/$VERSION/g" packaging/macos/Info.plist > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

IDENTITY=${MACOS_SIGN_IDENTITY:--}
if [ "$IDENTITY" = "-" ]; then
  codesign --force --sign - "$APP"
else
  codesign --force --options runtime --timestamp --sign "$IDENTITY" "$APP"
fi
codesign --verify --strict --verbose=2 "$APP"

mkdir -p dist/dmg
cp -R "$APP" dist/dmg/
ln -s /Applications dist/dmg/Applications
hdiutil create -volname FontDropper -srcfolder dist/dmg -fs HFS+ -format UDZO -ov "$DMG"
rm -rf dist/dmg
echo "Built $DMG"
