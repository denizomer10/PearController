#!/bin/sh
# Builds dist/PearController.app.
#
#   scripts/macos-app.sh            ad-hoc signed: everything works except virtual controllers
#   SIGN_IDENTITY="Developer ID Application: Name (TEAMID)" APP_PROFILE=app.provisionprofile scripts/macos-app.sh
#
# Virtual controllers use Apple's CoreHID and need the
# com.apple.developer.hid.virtual.device entitlement, granted by Apple to the
# developer team and delivered through the provisioning profile.
set -eu
cd "$(dirname "$0")/.."
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/PearController.app
SIGN_IDENTITY="${SIGN_IDENTITY:-}"

cargo build --release -p pear-controller

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/PearController "$APP/Contents/MacOS/PearController"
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
  cat > dist/app.entitlements <<ENT
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
	<key>com.apple.developer.hid.virtual.device</key><true/>
</dict></plist>
ENT
  if [ -n "${APP_PROFILE:-}" ]; then cp "$APP_PROFILE" "$APP/Contents/embedded.provisionprofile"; fi
  codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" --entitlements dist/app.entitlements "$APP"
else
  codesign --force --sign - "$APP"
fi
echo "built $APP"
