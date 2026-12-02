#!/bin/bash
# Builds, signs (Developer ID, hardened runtime), packages a DMG, notarises it and staples it.
# Automatically increments the 4th version segment (e.g. 101.0.0.100 -> 101.0.0.101) on each run.
#
#   IFINDER_DEVELOPER_ID='Developer ID Application: Name (TEAMID)' \
#   IFINDER_NOTARY_PROFILE='notary-profile' \
#   scripts/package-macos.sh
set -euo pipefail
cd "$(dirname "$0")/.."

: "${IFINDER_DEVELOPER_ID:?Set this to your Developer ID Application identity.}"
: "${IFINDER_NOTARY_PROFILE:?Set this to your notarytool Keychain profile.}"
IDENTITY="$IFINDER_DEVELOPER_ID"
if [[ "$IDENTITY" != "Developer ID Application:"* ]]; then
    echo "IFINDER_DEVELOPER_ID must be the full Developer ID Application identity." >&2
    exit 2
fi
if ! security find-identity -v -p codesigning | grep -F "\"$IDENTITY\"" >/dev/null; then
    echo "The Developer ID Application identity and its private key must be installed." >&2
    exit 2
fi

# Auto-increment the 4th segment of packaging/macos/VERSION (101.0.0.100 -> 101.0.0.101 -> ...)
VER_FILE="packaging/macos/VERSION"
CUR_VER="$(tr -d '[:space:]' < "$VER_FILE")"
PREFIX="${CUR_VER%.*}"
BUILD_NUM="${CUR_VER##*.}"
NEXT_BUILD=$((BUILD_NUM + 1))
VERSION="${PREFIX}.${NEXT_BUILD}"
printf '%s\n' "$VERSION" > "$VER_FILE"
for PLIST in packaging/macos/Info.plist packaging/macos/DirectLook-Info.plist; do
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$PLIST"
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $NEXT_BUILD" "$PLIST"
done
echo "Packaging iFinder version $VERSION"

UNIVERSAL="${UNIVERSAL:-1}"
APP="target/release/iFinder.app"
DMG="dist/iFinder-$VERSION.dmg"
mkdir -p dist

if [[ "$UNIVERSAL" = "1" ]]; then
    CODESIGN_ID="$IDENTITY" UNIVERSAL=1 PROFILE=release ./scripts/build-macos.sh
else
    CODESIGN_ID="$IDENTITY" PROFILE=release ./scripts/build-macos.sh
fi

for bundle in "$APP" "$APP/Contents/Helpers/DirectLook.app"; do
    mkdir -p "$bundle/Contents/Resources"
    cp LICENSE NOTICE "$bundle/Contents/Resources/"
    cp packaging/macos/7zz-LICENSE "$bundle/Contents/Resources/"
    test -f "$bundle/Contents/Resources/LICENSE"
    test -f "$bundle/Contents/Resources/NOTICE"
done

codesign --force --options runtime --timestamp --sign "$IDENTITY" "$APP/Contents/Helpers/DirectLook.app"
codesign --force --options runtime --timestamp --sign "$IDENTITY" "$APP/Contents/MacOS/7zz"
codesign --force --options runtime --timestamp --sign "$IDENTITY" --identifier com.ifinder.app.finder-agent "$APP/Contents/MacOS/ifinder-finder-agent"
CODESIGN_ID="$IDENTITY" ./scripts/sign-sparkle.sh "$APP"
codesign --force --options runtime --timestamp --sign "$IDENTITY" \
    --entitlements packaging/macos/iFinder.entitlements "$APP"
codesign --verify --deep --strict "$APP"
echo "signed: $(codesign -dvv "$APP" 2>&1 | grep '^Authority=' | head -1)"

STAGING="$(mktemp -d "$PWD/dist/.package.XXXXXXXX")"
trap 'rm -rf "$STAGING"' EXIT
mkdir "$STAGING/image"
ditto "$APP" "$STAGING/image/iFinder.app"
ln -s /Applications "$STAGING/image/Applications"
IMAGE_KB="$(du -sk "$STAGING/image" | awk '{print int($1 * 1.2 + 32768)}')"
mkdir -p "$STAGING/image/.background"
cp packaging/macos/dmg-bg.png "$STAGING/image/.background/background.png"
hdiutil create -quiet -size "${IMAGE_KB}k" -volname iFinder -srcfolder "$STAGING/image" -format UDRW "$STAGING/layout.dmg"
MOUNT="$STAGING/mount"
mkdir "$MOUNT"
hdiutil attach -nobrowse -mountpoint "$MOUNT" "$STAGING/layout.dmg"
trap 'hdiutil detach "$MOUNT" -quiet 2>/dev/null || true; rm -rf "$STAGING"' EXIT
osascript - "$MOUNT" <<'APPLESCRIPT'
on run argv
    set diskPath to POSIX file (item 1 of argv) as alias
    tell application "Finder"
        tell diskPath
            open
            set current view of container window to icon view
            set toolbar visible of container window to false
            set statusbar visible of container window to false
            set bounds of container window to {100, 100, 740, 678}
            set opts to icon view options of container window
            set arrangement of opts to not arranged
            set icon size of opts to 112
            set text size of opts to 14
            set background picture of opts to file ".background:background.png"
            set position of item "iFinder.app" to {160, 216}
            set position of item "Applications" to {480, 216}
            close
            open
            update without registering applications
            delay 2
            close
        end tell
    end tell
end run
APPLESCRIPT
sync
hdiutil detach -quiet "$MOUNT"
hdiutil convert -quiet "$STAGING/layout.dmg" -format UDZO -o "$STAGING/iFinder.dmg"
codesign --force --timestamp --sign "$IDENTITY" "$STAGING/iFinder.dmg"

SUBMISSION="dist/iFinder-$VERSION.submission.json"
if ! xcrun notarytool submit "$STAGING/iFinder.dmg" --keychain-profile "$IFINDER_NOTARY_PROFILE" --wait \
        --output-format json > "$SUBMISSION"; then
    cat "$SUBMISSION" >&2
    exit 1
fi
REQUEST="$(plutil -extract id raw -o - "$SUBMISSION")"
LOG="dist/iFinder-$VERSION.notarization.json"
xcrun notarytool log "$REQUEST" --keychain-profile "$IFINDER_NOTARY_PROFILE" "$LOG"
if [[ "$(plutil -extract status raw -o - "$SUBMISSION")" != Accepted ]]; then
    echo "Notarization failed; see $LOG" >&2
    exit 1
fi
xcrun stapler staple "$STAGING/iFinder.dmg"
xcrun stapler validate "$STAGING/iFinder.dmg"
spctl -a -vv -t open --context context:primary-signature "$STAGING/iFinder.dmg"
hdiutil verify -quiet "$STAGING/iFinder.dmg"
mv -f "$STAGING/iFinder.dmg" "$DMG"
(cd dist && shasum -a 256 "iFinder-$VERSION.dmg") | tee "$DMG.sha256"
echo "$DMG"
