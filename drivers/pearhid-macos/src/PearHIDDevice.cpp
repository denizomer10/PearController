#include <os/log.h>
#include <DriverKit/IOLib.h>
#include <DriverKit/IOBufferMemoryDescriptor.h>
#include <DriverKit/IOMemoryMap.h>
#include <DriverKit/OSCollections.h>
#include <HIDDriverKit/HIDDriverKit.h>
#include "PearHIDDevice.h"
#include "PearHIDShared.h"

#define OUTPUT_SLOTS 32

struct PearHIDOutput {
    uint8_t type, id;
    uint16_t length;
    uint8_t data[PEARHID_MAX_OUTPUT];
};

struct PearHIDDevice_IVars {
    PearHIDIdentity identity;
    IOLock * lock;
    PearHIDOutput outputs[OUTPUT_SLOTS];
    uint32_t head, count;
    OSData * lastInput;
};

bool PearHIDDevice::init()
{
    if (!super::init()) return false;
    ivars = IONewZero(PearHIDDevice_IVars, 1);
    if (!ivars) return false;
    ivars->lock = IOLockAlloc();
    return ivars->lock != nullptr;
}

void PearHIDDevice::free()
{
    if (ivars) {
        PearHIDFreeIdentity(&ivars->identity);
        OSSafeReleaseNULL(ivars->lastInput);
        if (ivars->lock) IOLockFree(ivars->lock);
    }
    IOSafeDeleteNULL(ivars, PearHIDDevice_IVars, 1);
    super::free();
}

kern_return_t IMPL(PearHIDDevice, Start)
{
    // Take over the identity prepared by the user client (under its create lock).
    if (!gPearHIDPending) return kIOReturnNotReady;
    ivars->identity = *gPearHIDPending;
    if (ivars->identity.descriptor) ivars->identity.descriptor->retain();
    for (uint32_t i = 0; i < ivars->identity.featureCount; i++) ivars->identity.features[i]->retain();
    return Start(provider, SUPERDISPATCH);
}

bool PearHIDDevice::handleStart(IOService * provider)
{
    return super::handleStart(provider);
}

static void setNumber(OSDictionary * d, const char * key, uint64_t value)
{
    OSNumber * n = OSNumber::withNumber(value, 32);
    if (n) {
        d->setObject(key, n);
        n->release();
    }
}

static void setString(OSDictionary * d, const char * key, const char * value)
{
    OSString * s = OSString::withCString(value);
    if (s) {
        d->setObject(key, s);
        s->release();
    }
}

OSDictionary * PearHIDDevice::newDeviceDescription()
{
    PearHIDIdentity & id = ivars->identity;
    OSDictionary * d = OSDictionary::withCapacity(16);
    if (!d) return nullptr;
    setNumber(d, kIOHIDVendorIDKey, id.vendorID);
    setNumber(d, kIOHIDProductIDKey, id.productID);
    setNumber(d, kIOHIDVersionNumberKey, id.version);
    setNumber(d, kIOHIDCountryCodeKey, id.country);
    setNumber(d, kIOHIDLocationIDKey, 0x50430000 | (id.serial & 0xFFFF));
    setNumber(d, kIOHIDPrimaryUsagePageKey, 0x01);
    setNumber(d, kIOHIDPrimaryUsageKey, 0x05);
    setString(d, kIOHIDTransportKey, id.transport == 1 ? "Bluetooth" : "USB");
    setString(d, kIOHIDManufacturerKey, id.manufacturer);
    setString(d, kIOHIDProductKey, id.product);
    setString(d, kIOHIDSerialNumberKey, id.serialNumber);
    d->setObject("RegisterService", kOSBooleanTrue);
    setString(d, "HIDDefaultBehavior", "");
    return d;
}

OSData * PearHIDDevice::newReportDescriptor()
{
    OSData * desc = ivars->identity.descriptor;
    if (desc) desc->retain();
    return desc;
}

/// Copy `len` bytes into a report memory descriptor.
static kern_return_t writeReport(IOMemoryDescriptor * report, const void * data, uint64_t len, uint32_t * written)
{
    IOMemoryMap * map = nullptr;
    kern_return_t ret = report->CreateMapping(0, 0, 0, 0, 0, &map);
    if (ret != kIOReturnSuccess) return ret;
    uint64_t n = len < map->GetLength() ? len : map->GetLength();
    memcpy((void *)map->GetAddress(), data, n);
    *written = (uint32_t)n;
    map->release();
    return kIOReturnSuccess;
}

kern_return_t PearHIDDevice::getReport(IOMemoryDescriptor * report, IOHIDReportType reportType, IOOptionBits options,
                                       uint32_t completionTimeout, OSAction * action)
{
    uint8_t rid = options & 0xFF;
    kern_return_t ret = kIOReturnUnsupported;
    uint32_t written = 0;
    if (reportType == kIOHIDReportTypeFeature) {
        for (uint32_t i = 0; i < ivars->identity.featureCount; i++) {
            if (ivars->identity.featureIDs[i] == rid) {
                OSData * f = ivars->identity.features[i];
                ret = writeReport(report, f->getBytesNoCopy(), f->getLength(), &written);
                break;
            }
        }
    } else if (reportType == kIOHIDReportTypeInput) {
        IOLockLock(ivars->lock);
        OSData * last = ivars->lastInput;
        if (last) last->retain();
        IOLockUnlock(ivars->lock);
        if (last) {
            ret = writeReport(report, last->getBytesNoCopy(), last->getLength(), &written);
            last->release();
        }
    }
    if (action) CompleteReport(action, ret, written);
    return ret;
}

kern_return_t PearHIDDevice::setReport(IOMemoryDescriptor * report, IOHIDReportType reportType, IOOptionBits options,
                                       uint32_t completionTimeout, OSAction * action)
{
    IOMemoryMap * map = nullptr;
    kern_return_t ret = report->CreateMapping(kIOMemoryMapReadOnly, 0, 0, 0, 0, &map);
    uint32_t length = 0;
    if (ret == kIOReturnSuccess) {
        length = (uint32_t)map->GetLength();
        IOLockLock(ivars->lock);
        if (ivars->count == OUTPUT_SLOTS) {
            // Drop the oldest when user mode falls behind.
            ivars->head = (ivars->head + 1) % OUTPUT_SLOTS;
            ivars->count--;
        }
        PearHIDOutput & o = ivars->outputs[(ivars->head + ivars->count) % OUTPUT_SLOTS];
        o.type = (uint8_t)reportType;
        o.id = options & 0xFF;
        o.length = (uint16_t)(length < PEARHID_MAX_OUTPUT ? length : PEARHID_MAX_OUTPUT);
        memcpy(o.data, (const void *)map->GetAddress(), o.length);
        ivars->count++;
        IOLockUnlock(ivars->lock);
        map->release();
    }
    if (action) CompleteReport(action, ret, length);
    return ret;
}

kern_return_t PearHIDDevice::sendInput(const uint8_t * data, uint32_t length)
{
    IOBufferMemoryDescriptor * md = nullptr;
    kern_return_t ret = IOBufferMemoryDescriptor::Create(kIOMemoryDirectionInOut, length, 0, &md);
    if (ret != kIOReturnSuccess) return ret;
    IOAddressSegment range = {};
    md->GetAddressRange(&range);
    memcpy((void *)range.address, data, length);
    md->SetLength(length);
    ret = handleReport(mach_absolute_time(), md, length, kIOHIDReportTypeInput, 0);
    md->release();
    OSData * copy = OSData::withBytes(data, length);
    IOLockLock(ivars->lock);
    OSSafeReleaseNULL(ivars->lastInput);
    ivars->lastInput = copy;
    IOLockUnlock(ivars->lock);
    return ret;
}

uint32_t PearHIDDevice::popOutput(uint8_t * out, uint32_t capacity, uint8_t * type, uint8_t * id)
{
    uint32_t n = 0;
    IOLockLock(ivars->lock);
    if (ivars->count > 0) {
        PearHIDOutput & o = ivars->outputs[ivars->head];
        n = o.length < capacity ? o.length : capacity;
        memcpy(out, o.data, n);
        *type = o.type;
        *id = o.id;
        ivars->head = (ivars->head + 1) % OUTPUT_SLOTS;
        ivars->count--;
        if (n == 0) n = 0; // zero-length output still consumed
    }
    IOLockUnlock(ivars->lock);
    return n;
}

uint32_t PearHIDDevice::serial()
{
    return ivars->identity.serial;
}
