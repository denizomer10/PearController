#!/bin/sh
# Builds dist/PearController.app with the PearHID driver extension embedded.
#
#   scripts/macos-app.sh                 ad-hoc signed (runs; the extension needs SIP off + developer mode)
#   SIGN_IDENTITY="Developer ID Application: Name (TEAMID)" \
#   APP_PROFILE=app.provisionprofile DEXT_PROFILE=dext.provisionprofile scripts/macos-app.sh
#
# A distributable build needs an Apple Developer account with the DriverKit
# entitlements granted for com.pearcontroller.PearHID (see drivers/pearhid-macos/README.md).
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/PearController.app
SIGN_IDENTITY="${SIGN_IDENTITY:-}"

cargo build --release -p pear-controller
SIGN_IDENTITY="${SIGN_IDENTITY:-}" PROFILE="${DEXT_PROFILE:-}" drivers/pearhid-macos/build.sh

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$APP/Contents/Library/SystemExtensions"
cp target/release/PearController "$APP/Contents/MacOS/PearController"
cp -R drivers/pearhid-macos/build/com.pearcontroller.PearHID.dext "$APP/Contents/Library/SystemExtensions/"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key><string>en</string>
	<key>CFBundleExecutable</key><string>PearController</string>
	<key>CFBundleIdentifier</key><string>com.pearcontroller.app</string>
	<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
	<key>CFBundleName</key><string>PearController</string>
	<key>CFBundleDisplayName</key><string>PearController</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>$VERSION</string>
	<key>CFBundleVersion</key><string>$VERSION</string>
	<key>LSMinimumSystemVersion</key><string>13.0</string>
	<key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
	<key>NSHighResolutionCapable</key><true/>
	<key>NSAccessibilityUsageDescription</key><string>PearController captures keyboard and mouse only while you turn on keyboard &amp; mouse play (F8).</string>
</dict>
</plist>
PLIST

if [ -n "$SIGN_IDENTITY" ]; then
  # Installing system extensions is a restricted entitlement: only with a real identity + profile.
  cat > dist/app.entitlements <<ENT
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
	<key>com.apple.developer.system-extension.install</key><true/>
	<key>com.apple.developer.driverkit.userclient-access</key><array><string>com.pearcontroller.PearHID</string></array>
</dict></plist>
ENT
  [ -n "${APP_PROFILE:-}" ] && cp "$APP_PROFILE" "$APP/Contents/embedded.provisionprofile"
  codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" --entitlements dist/app.entitlements "$APP"
else
  codesign --force --sign - "$APP"
fi
echo "built $APP"
