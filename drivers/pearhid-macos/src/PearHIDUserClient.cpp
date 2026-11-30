#include <os/log.h>
#include <DriverKit/IOLib.h>
#include <DriverKit/IOUserServer.h>
#include <DriverKit/OSCollections.h>
#include "PearHIDUserClient.h"
#include "PearHIDDevice.h"
#include "PearHIDShared.h"

// Selectors (keep in sync with crates/pc-output/src/macos.rs).
enum {
    kSelVersion = 0, // scalar out: protocol version
    kSelCreate = 1,  // struct in: identity packet
    kSelDestroy = 2, // scalar in: serial
    kSelSend = 3,    // struct in: u32 serial + input report
    kSelPoll = 4,    // struct out: u32 serial, u8 type, u8 id, u16 length, data (serial 0 = none)
};

#define MAX_DEVICES 16

struct PearHIDUserClient_IVars {
    PearHIDDevice * devices[MAX_DEVICES];
    uint32_t rotate;
};

bool PearHIDUserClient::init()
{
    if (!super::init()) return false;
    ivars = IONewZero(PearHIDUserClient_IVars, 1);
    return ivars != nullptr;
}

void PearHIDUserClient::free()
{
    if (ivars) {
        for (auto & d : ivars->devices) OSSafeReleaseNULL(d);
    }
    IOSafeDeleteNULL(ivars, PearHIDUserClient_IVars, 1);
    super::free();
}

kern_return_t IMPL(PearHIDUserClient, Start)
{
    return Start(provider, SUPERDISPATCH);
}

kern_return_t IMPL(PearHIDUserClient, Stop)
{
    // The app went away: remove the devices it created.
    for (auto & d : ivars->devices) {
        if (d) {
            d->Terminate(0);
            OSSafeReleaseNULL(d);
        }
    }
    return Stop(provider, SUPERDISPATCH);
}

static int findDevice(PearHIDUserClient_IVars * iv, uint32_t serial)
{
    for (int i = 0; i < MAX_DEVICES; i++) {
        if (iv->devices[i] && iv->devices[i]->serial() == serial) return i;
    }
    return -1;
}

kern_return_t PearHIDUserClient::ExternalMethod(uint64_t selector, IOUserClientMethodArguments * args,
                                                const IOUserClientMethodDispatch * dispatch, OSObject * target,
                                                void * reference)
{
    switch (selector) {
    case kSelVersion:
        if (args->scalarOutputCount < 1) return kIOReturnBadArgument;
        args->scalarOutput[0] = PEARHID_PROTOCOL_VERSION;
        args->scalarOutputCount = 1;
        return kIOReturnSuccess;

    case kSelCreate: {
        if (!args->structureInput) return kIOReturnBadArgument;
        PearHIDIdentity id;
        if (!PearHIDParseIdentity((const uint8_t *)args->structureInput->getBytesNoCopy(),
                                  args->structureInput->getLength(), &id))
            return kIOReturnBadArgument;
        int slot = -1;
        for (int i = 0; i < MAX_DEVICES; i++) {
            if (!ivars->devices[i]) {
                slot = i;
                break;
            }
        }
        kern_return_t ret = kIOReturnNoResources;
        if (findDevice(ivars, id.serial) >= 0) {
            ret = kIOReturnExclusiveAccess;
        } else if (slot >= 0 && gPearHIDCreateLock) {
            IOService * svc = nullptr;
            IOLockLock(gPearHIDCreateLock);
            gPearHIDPending = &id;
            ret = Create(this, "PearHIDDeviceProperties", &svc);
            gPearHIDPending = nullptr;
            IOLockUnlock(gPearHIDCreateLock);
            if (ret == kIOReturnSuccess) {
                ivars->devices[slot] = OSDynamicCast(PearHIDDevice, svc);
                if (!ivars->devices[slot]) {
                    svc->Terminate(0);
                    svc->release();
                    ret = kIOReturnError;
                }
            }
        }
        PearHIDFreeIdentity(&id);
        os_log(OS_LOG_DEFAULT, "PearHID: create %{public}s -> 0x%x", id.product, ret);
        return ret;
    }

    case kSelDestroy: {
        if (args->scalarInputCount < 1) return kIOReturnBadArgument;
        int i = findDevice(ivars, (uint32_t)args->scalarInput[0]);
        if (i < 0) return kIOReturnNotFound;
        ivars->devices[i]->Terminate(0);
        OSSafeReleaseNULL(ivars->devices[i]);
        return kIOReturnSuccess;
    }

    case kSelSend: {
        if (!args->structureInput || args->structureInput->getLength() < 5) return kIOReturnBadArgument;
        const uint8_t * p = (const uint8_t *)args->structureInput->getBytesNoCopy();
        uint32_t serial = (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
        int i = findDevice(ivars, serial);
        if (i < 0) return kIOReturnNotFound;
        return ivars->devices[i]->sendInput(p + 4, (uint32_t)args->structureInput->getLength() - 4);
    }

    case kSelPoll: {
        uint8_t buf[8 + PEARHID_MAX_OUTPUT] = {};
        for (int k = 0; k < MAX_DEVICES; k++) {
            int i = (int)((ivars->rotate + (uint32_t)k) % MAX_DEVICES);
            PearHIDDevice * d = ivars->devices[i];
            if (!d) continue;
            uint8_t type = 0, rid = 0;
            uint32_t n = d->popOutput(buf + 8, PEARHID_MAX_OUTPUT, &type, &rid);
            if (n == 0 && type == 0) continue;
            uint32_t serial = d->serial();
            memcpy(buf, &serial, 4);
            buf[4] = type;
            buf[5] = rid;
            buf[6] = (uint8_t)(n & 0xFF);
            buf[7] = (uint8_t)((n >> 8) & 0xFF);
            ivars->rotate = (uint32_t)(i + 1);
            args->structureOutput = OSData::withBytes(buf, 8 + n);
            return kIOReturnSuccess;
        }
        args->structureOutput = OSData::withBytes(buf, 8);
        return kIOReturnSuccess;
    }
    }
    return kIOReturnUnsupported;
}
