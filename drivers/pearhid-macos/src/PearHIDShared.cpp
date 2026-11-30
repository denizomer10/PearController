#include "PearHIDShared.h"

PearHIDIdentity * gPearHIDPending = nullptr;
IOLock * gPearHIDCreateLock = nullptr;

static bool readString(const uint8_t * p, size_t n, size_t * off, char * out, size_t cap)
{
    if (*off + 1 > n) return false;
    size_t len = p[*off];
    *off += 1;
    if (*off + len > n || len >= cap) return false;
    memcpy(out, p + *off, len);
    out[len] = 0;
    *off += len;
    return true;
}

bool PearHIDParseIdentity(const uint8_t * p, size_t n, PearHIDIdentity * id)
{
    memset(id, 0, sizeof(*id));
    if (n < 24 || memcmp(p, "PHID", 4) != 0) return false;
    auto u16 = [p](size_t o) { return (uint16_t)(p[o] | (p[o + 1] << 8)); };
    auto u32 = [p](size_t o) { return ((uint32_t)p[o] | ((uint32_t)p[o + 1] << 8) | ((uint32_t)p[o + 2] << 16) | ((uint32_t)p[o + 3] << 24)); };
    if (u32(4) != PEARHID_PROTOCOL_VERSION) return false;
    id->serial = u32(8);
    id->vendorID = u16(12);
    id->productID = u16(14);
    id->version = u16(16);
    id->transport = p[18];
    id->country = p[19];
    size_t descLen = u16(20);
    size_t features = u16(22);
    size_t off = 24;
    if (!readString(p, n, &off, id->manufacturer, sizeof(id->manufacturer))) return false;
    if (!readString(p, n, &off, id->product, sizeof(id->product))) return false;
    if (!readString(p, n, &off, id->serialNumber, sizeof(id->serialNumber))) return false;
    if (descLen == 0 || off + descLen > n || features > PEARHID_MAX_FEATURES) return false;
    id->descriptor = OSData::withBytes(p + off, descLen);
    off += descLen;
    for (size_t i = 0; i < features; i++) {
        if (off + 3 > n) goto fail;
        uint8_t rid = p[off];
        size_t len = u16(off + 1);
        off += 3;
        if (off + len > n || len == 0) goto fail;
        id->featureIDs[i] = rid;
        id->features[i] = OSData::withBytes(p + off, len);
        id->featureCount = (uint32_t)(i + 1);
        off += len;
    }
    return id->descriptor != nullptr;
fail:
    PearHIDFreeIdentity(id);
    return false;
}

void PearHIDFreeIdentity(PearHIDIdentity * id)
{
    OSSafeReleaseNULL(id->descriptor);
    for (uint32_t i = 0; i < id->featureCount; i++) OSSafeReleaseNULL(id->features[i]);
    id->featureCount = 0;
}
