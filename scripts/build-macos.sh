#!/bin/sh
# Builds iFinder for macOS: the binaries, Info.plist, icon, and signature.
#   scripts/build-macos.sh            # debug → target/iFinder Debug.app
#   PROFILE=release scripts/build-macos.sh
#   CODESIGN_ID="Developer ID Application: …" scripts/build-macos.sh
set -eu
cd "$(dirname "$0")/.."

PROFILE="${PROFILE:-dev}"
case "$PROFILE" in
    dev|debug) CARGO_PROFILE=dev; PROFILE_DIR=debug ;;
    release) CARGO_PROFILE=release; PROFILE_DIR=release ;;
    *) CARGO_PROFILE="$PROFILE"; PROFILE_DIR="$PROFILE" ;;
esac

FULL_VERSION="$(tr -d '[:space:]' < packaging/macos/VERSION)"
BUILD_NUM="${FULL_VERSION##*.}"

APP="target/iFinder Debug.app"
if [ "$PROFILE_DIR" != debug ]; then
    APP="target/$PROFILE_DIR/iFinder.app"
fi
APP="${IFINDER_APP_OUTPUT:-$APP}"
BIN="target/$PROFILE_DIR"
UNIVERSAL="${UNIVERSAL:-0}"
./scripts/prepare-sparkle.sh

if [ "$UNIVERSAL" = "1" ]; then
    for target in aarch64-apple-darwin x86_64-apple-darwin; do
        cargo build --profile "$CARGO_PROFILE" --target "$target" -p rf-app -p rf-mac --bin ifinder --bin directlook --bin ifinder-finder-agent
    done
    mkdir -p "$BIN"
    lipo -create -output "$BIN/ifinder" "target/aarch64-apple-darwin/$PROFILE_DIR/ifinder" "target/x86_64-apple-darwin/$PROFILE_DIR/ifinder"
    lipo -create -output "$BIN/directlook" "target/aarch64-apple-darwin/$PROFILE_DIR/directlook" "target/x86_64-apple-darwin/$PROFILE_DIR/directlook"
    lipo -create -output "$BIN/ifinder-finder-agent" "target/aarch64-apple-darwin/$PROFILE_DIR/ifinder-finder-agent" "target/x86_64-apple-darwin/$PROFILE_DIR/ifinder-finder-agent"
else
    cargo build --profile "$CARGO_PROFILE" -p rf-app -p rf-mac --bin ifinder --bin directlook --bin ifinder-finder-agent
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp LICENSE NOTICE "$APP/Contents/Resources/"
cp packaging/macos/Sparkle-LICENSE "$APP/Contents/Resources/"
cp packaging/macos/7zz-LICENSE "$APP/Contents/Resources/"
mkdir -p "$APP/Contents/Frameworks"
ditto target/sparkle/Sparkle.framework "$APP/Contents/Frameworks/Sparkle.framework"
xattr -cr "$APP"
./scripts/sign-sparkle.sh "$APP"
cp packaging/macos/Info.plist "$APP/Contents/Info.plist"
cp "$BIN/ifinder" "$APP/Contents/MacOS/ifinder"
cp packaging/macos/bin/7zz "$APP/Contents/MacOS/7zz"
chmod +x "$APP/Contents/MacOS/7zz"
if [ -f scripts/bundle-macos-dependencies.py ]; then
    python3 scripts/bundle-macos-dependencies.py "$APP"
    python3 scripts/bundle-macos-dependencies.py --verify "$APP"
fi
if [ "$PROFILE_DIR" != debug ]; then
    cp "$BIN/ifinder-finder-agent" "$APP/Contents/MacOS/ifinder-finder-agent"
    mkdir -p "$APP/Contents/Library/LaunchAgents"
    cp packaging/macos/com.ifinder.app.finder-agent.plist "$APP/Contents/Library/LaunchAgents/"
fi
printf 'APPL????' > "$APP/Contents/PkgInfo"

HELPER="$APP/Contents/Helpers/DirectLook.app"
mkdir -p "$HELPER/Contents/MacOS" "$HELPER/Contents/Resources"
cp packaging/macos/DirectLook-Info.plist "$HELPER/Contents/Info.plist"
cp "$BIN/directlook" "$HELPER/Contents/MacOS/directlook"
cp LICENSE NOTICE "$HELPER/Contents/Resources/"

for PLIST in "$APP/Contents/Info.plist" "$HELPER/Contents/Info.plist"; do
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $FULL_VERSION" "$PLIST"
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $BUILD_NUM" "$PLIST"
done

if [ "$PROFILE_DIR" = debug ]; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier com.ifinder.app.debug" "$APP/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleName iFinder Debug" "$APP/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleDisplayName iFinder Debug" "$APP/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :SUEnableAutomaticChecks false" "$APP/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier com.ifinder.app.debug.directlook" "$HELPER/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleName DirectLook Debug" "$HELPER/Contents/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleDisplayName DirectLook Debug" "$HELPER/Contents/Info.plist"
fi

if [ -f packaging/macos/iFinder.icns ]; then
    for BUNDLE in "$APP" "$HELPER"; do
        cp packaging/macos/iFinder.icns "$BUNDLE/Contents/Resources/iFinder.icns"
        /usr/libexec/PlistBuddy -c "Add :CFBundleIconFile string iFinder" "$BUNDLE/Contents/Info.plist" 2>/dev/null || \
            /usr/libexec/PlistBuddy -c "Set :CFBundleIconFile iFinder" "$BUNDLE/Contents/Info.plist"
    done
fi

if [ -z "${CODESIGN_ID:-}" ] && security find-identity -v -p codesigning 2>/dev/null | grep -q '"iFinder Local Signing"'; then
    CODESIGN_ID="iFinder Local Signing"
fi

if [ -n "${CODESIGN_ID:-}" ]; then
    case "$CODESIGN_ID" in
    "Developer ID Application:"*)
        SIGN_FLAGS="--force --options runtime --timestamp" ;;
    *) SIGN_FLAGS="--force" ;;
    esac
else
    if [ "$PROFILE_DIR" != debug ]; then
        echo "Release builds require a persistent CODESIGN_ID to preserve macOS privacy permissions." >&2
        exit 2
    fi
    SIGN_FLAGS="--force"
fi
xattr -cr "$APP"
for lib in "$APP/Contents/Frameworks/"*.dylib; do
    # shellcheck disable=SC2086
    [ ! -f "$lib" ] || codesign $SIGN_FLAGS --sign "${CODESIGN_ID:--}" "$lib"
done
# shellcheck disable=SC2086
codesign $SIGN_FLAGS --sign "${CODESIGN_ID:--}" "$APP/Contents/Helpers/DirectLook.app"
# shellcheck disable=SC2086
codesign $SIGN_FLAGS --sign "${CODESIGN_ID:--}" "$APP/Contents/MacOS/7zz"
if [ "$PROFILE_DIR" != debug ]; then
    # shellcheck disable=SC2086
    codesign $SIGN_FLAGS --sign "${CODESIGN_ID:--}" --identifier com.ifinder.app.finder-agent "$APP/Contents/MacOS/ifinder-finder-agent"
fi
# shellcheck disable=SC2086
codesign $SIGN_FLAGS --sign "${CODESIGN_ID:--}" "$APP"

echo "built $APP (version $FULL_VERSION)"
echo "run: open \"$APP\" --args /Users/you"
