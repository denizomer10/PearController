// Shared between the PearHID user client and devices (one dext process).
//
// Identity packet sent by PearController (little endian), see
// crates/pc-output/src/macos.rs:
//   0  "PHID"            4  u32 version (1)     8  u32 serial
//   12 u16 vendor id     14 u16 product id      16 u16 version
//   18 u8 transport (0 USB, 1 Bluetooth)        19 u8 country code
//   20 u16 report descriptor length             22 u16 feature report count
//   24 manufacturer, product, serial number: u8 length + UTF-8 each
//   .. report descriptor bytes
//   .. features: u8 report id, u16 length, bytes (first byte = report id)
#ifndef PearHIDShared_h
#define PearHIDShared_h

#include <DriverKit/DriverKit.h>

#define PEARHID_PROTOCOL_VERSION 1
#define PEARHID_MAX_FEATURES 16
#define PEARHID_MAX_OUTPUT 512

struct PearHIDIdentity {
    uint32_t serial;
    uint16_t vendorID, productID, version;
    uint8_t transport, country;
    char manufacturer[128], product[128], serialNumber[64];
    OSData * descriptor;
    uint8_t featureIDs[PEARHID_MAX_FEATURES];
    OSData * features[PEARHID_MAX_FEATURES];
    uint32_t featureCount;
};

/// Parse and validate an identity packet (untrusted input).
bool PearHIDParseIdentity(const uint8_t * p, size_t n, PearHIDIdentity * out);
/// Release the OSData objects held by an identity.
void PearHIDFreeIdentity(PearHIDIdentity * id);

/// Identity of the device being created (set by the user client around
/// IOService::Create, read by PearHIDDevice::Start), guarded by PearHIDCreateLock.
extern PearHIDIdentity * gPearHIDPending;
extern IOLock * gPearHIDCreateLock;

#endif
