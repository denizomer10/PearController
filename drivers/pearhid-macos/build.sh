#!/bin/sh
# Builds com.pearcontroller.PearHID.dext (universal arm64 + x86_64).
#
#   ./build.sh                       ad-hoc signed (development: SIP off + developer mode)
#   SIGN_IDENTITY="Developer ID Application: …" PROFILE=PearHID.provisionprofile ./build.sh
#
set -eu
cd "$(dirname "$0")"
SDK=$(xcrun --sdk driverkit --show-sdk-path)
VER=$(xcrun --sdk driverkit --show-sdk-version)
FW=$SDK/System/DriverKit/System/Library/Frameworks
OUT=build
BUNDLE=$OUT/com.pearcontroller.PearHID.dext
rm -rf "$OUT" && mkdir -p "$OUT/gen" "$BUNDLE"

CFLAGS="-isysroot $SDK -std=gnu++20 -fno-exceptions -fno-rtti -O2 -Wall \
  -I$OUT/gen -Isrc -iframework $FW -F$FW -D__DRIVERKIT__=1"

for iig in src/*.iig; do
  name=$(basename "$iig" .iig)
  xcrun --sdk driverkit iig --def "$iig" --header "$OUT/gen/$name.h" --impl "$OUT/gen/$name.iig.cpp" \
    --deployment-target "$VER" -- -isysroot "$SDK" -x c++ -std=gnu++20 -D__IIG=1 -Isrc -iframework "$FW" -F"$FW"
done

for arch in arm64 x86_64; do
  objs=""
  for src in src/*.cpp $OUT/gen/*.iig.cpp; do
    obj=$OUT/$arch-$(basename "$src" .cpp).o
    xcrun --sdk driverkit clang++ -target "$arch-apple-driverkit$VER" $CFLAGS -c "$src" -o "$obj"
    objs="$objs $obj"
  done
  xcrun --sdk driverkit clang++ -target "$arch-apple-driverkit$VER" -isysroot "$SDK" -F"$FW" \
    -framework DriverKit -framework HIDDriverKit $objs -o "$OUT/PearHID-$arch"
done
lipo -create "$OUT/PearHID-arm64" "$OUT/PearHID-x86_64" -output "$BUNDLE/com.pearcontroller.PearHID"
cp Info.plist "$BUNDLE/Info.plist"
if [ -n "${PROFILE:-}" ]; then cp "$PROFILE" "$BUNDLE/embedded.provisionprofile"; fi
codesign --force --sign "${SIGN_IDENTITY:--}" --entitlements PearHID.entitlements --timestamp=none "$BUNDLE"
echo "built $BUNDLE"
