# PearHID — macOS driver extension

A small DriverKit extension that publishes virtual HID game controllers for
PearController. It is deliberately generic: the app sends each device's
identity (vendor/product ids, names, HID report descriptor, feature
reports) and its input reports; host output (rumble, LEDs, feature writes)
is queued for the app. All controller behaviour lives in Rust
(`crates/pc-output/src/macos.rs`); DriverKit only accepts C++, so this is
the one non-Rust component.

| Class | Role |
|---|---|
| `PearHIDDriver` | Matches `IOUserResources`, hands out user clients |
| `PearHIDUserClient` | One connection from the app; create/destroy/send/poll; removes its devices when the app exits |
| `PearHIDDevice` | `IOUserHIDDevice` with the identity received from the app |

## Building

```sh
./build.sh                      # universal dext, ad-hoc signed
../../scripts/macos-app.sh      # dist/PearController.app with the dext embedded
```

## Signing and installing

macOS loads driver extensions only when Apple has granted the entitlements
to the developer team. A release build needs:

1. An Apple Developer Program membership.
2. The DriverKit entitlements requested from Apple for
   `com.pearcontroller.PearHID`: `com.apple.developer.driverkit`,
   `com.apple.developer.driverkit.family.hid.device`,
   `com.apple.developer.driverkit.transport.hid`,
   `com.apple.developer.hid.virtual.device` and
   `com.apple.developer.driverkit.allow-any-userclient-access`; and for the
   app, `com.apple.developer.system-extension.install`.
3. Provisioning profiles for both bundle ids, then:

```sh
SIGN_IDENTITY="Developer ID Application: … (TEAMID)" \
APP_PROFILE=app.provisionprofile DEXT_PROFILE=dext.provisionprofile \
scripts/macos-app.sh
```

Users then move PearController.app to /Applications, click **Install** and
allow the extension once in System Settings › General › Login Items &
Extensions.

For local development without entitlements, the extension can only be
loaded with System Integrity Protection disabled and
`systemextensionsctl developer on` — not something to ask users to do.
