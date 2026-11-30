#include <os/log.h>
#include <DriverKit/IOUserServer.h>
#include <DriverKit/IOLib.h>
#include <DriverKit/IOUserClient.h>
#include "PearHIDDriver.h"
#include "PearHIDShared.h"

kern_return_t IMPL(PearHIDDriver, Start)
{
    kern_return_t ret = Start(provider, SUPERDISPATCH);
    if (ret != kIOReturnSuccess) return ret;
    if (!gPearHIDCreateLock) gPearHIDCreateLock = IOLockAlloc();
    os_log(OS_LOG_DEFAULT, "PearHID: started");
    // Lets PearController find this service and open a user client.
    return RegisterService();
}

kern_return_t IMPL(PearHIDDriver, Stop)
{
    return Stop(provider, SUPERDISPATCH);
}

kern_return_t IMPL(PearHIDDriver, NewUserClient)
{
    IOService * client = nullptr;
    kern_return_t ret = Create(this, "UserClientProperties", &client);
    if (ret != kIOReturnSuccess) return ret;
    *userClient = OSDynamicCast(IOUserClient, client);
    if (!*userClient) {
        client->release();
        return kIOReturnError;
    }
    return kIOReturnSuccess;
}
