//! # PearBus — generic virtual USB bus (KMDF, Rust)
//!
//! A root-enumerated bus driver. PearController plugs in virtual USB
//! devices through a control interface; each becomes a child PDO with real
//! USB hardware/compatible ids, so Windows loads its inbox function driver
//! (`xusb22.sys` for Xbox controllers, `hidusb.sys` for HID pads). Those
//! drivers talk USB to the PDO with URBs, which PearBus answers:
//!
//! * standard/class/vendor control requests → [`pearbus_proto::control`]
//!   against the device's [`Identity`] (descriptors, feature reports …);
//! * interrupt IN → the latest report submitted by user mode;
//! * interrupt OUT and HID SET_REPORT → queued for user mode (rumble, LEDs).
//!
//! The driver knows nothing about specific controllers: identities come
//! from user mode, are validated by `pearbus-proto`, and devices are owned by
//! the handle that created them (closing it unplugs them).

#![no_std]
#![allow(clippy::missing_safety_doc)]

#[cfg(not(target_pointer_width = "64"))]
compile_error!("PearBus supports 64-bit Windows only (URB layouts below are for 64-bit)");

extern crate alloc;
extern crate wdk_panic;

mod sync;
mod urb;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::{addr_of, null_mut};
use pearbus_proto::{self as proto, Identity, Interface, Output};
use sync::SpinLock;
use wdk_alloc::WdkAllocator;
use wdk_sys::*;

#[global_allocator]
static GLOBAL_ALLOCATOR: WdkAllocator = WdkAllocator;

// ---------------------------------------------------------------- statuses

pub(crate) const fn nt(v: u32) -> NTSTATUS {
    v as NTSTATUS
}
pub(crate) const S_SUCCESS: NTSTATUS = 0;
pub(crate) const S_UNSUCCESSFUL: NTSTATUS = nt(0xC000_0001);
const S_NO_SUCH_DEVICE: NTSTATUS = nt(0xC000_000E);
const S_INVALID_PARAMETER: NTSTATUS = nt(0xC000_000D);
pub(crate) const S_INVALID_DEVICE_REQUEST: NTSTATUS = nt(0xC000_0010);
const S_BUFFER_TOO_SMALL: NTSTATUS = nt(0xC000_0023);
const S_OBJECT_NAME_COLLISION: NTSTATUS = nt(0xC000_0035);
pub(crate) const S_NOT_SUPPORTED: NTSTATUS = nt(0xC000_00BB);
pub(crate) const S_CANCELLED: NTSTATUS = nt(0xC000_0120);
pub(crate) const S_DEVICE_REMOVED: NTSTATUS = nt(0xC000_02B6);

fn ok(s: NTSTATUS) -> bool {
    s >= 0
}

// ----------------------------------------------------------- object contexts

#[repr(transparent)]
pub(crate) struct ContextType(WDF_OBJECT_CONTEXT_TYPE_INFO);
// SAFETY: immutable after construction; WDF only reads it.
unsafe impl Sync for ContextType {}

macro_rules! context_type {
    ($ty:ty, $name:ident, $text:literal) => {
        static $name: ContextType = ContextType(WDF_OBJECT_CONTEXT_TYPE_INFO {
            Size: core::mem::size_of::<WDF_OBJECT_CONTEXT_TYPE_INFO>() as ULONG,
            ContextName: concat!($text, "\0").as_ptr().cast_mut().cast(),
            ContextSize: core::mem::size_of::<$ty>(),
            UniqueType: addr_of!($name).cast(),
            EvtDriverGetUniqueContextType: None,
        });
    };
}

unsafe fn context<T>(handle: WDFOBJECT, ty: &'static ContextType) -> *mut T {
    unsafe { call_unsafe_wdf_function_binding!(WdfObjectGetTypedContextWorker, handle, &ty.0).cast() }
}

fn attributes(ty: Option<&'static ContextType>, cleanup: PFN_WDF_OBJECT_CONTEXT_CLEANUP) -> WDF_OBJECT_ATTRIBUTES {
    WDF_OBJECT_ATTRIBUTES {
        Size: core::mem::size_of::<WDF_OBJECT_ATTRIBUTES>() as ULONG,
        ExecutionLevel: _WDF_EXECUTION_LEVEL::WdfExecutionLevelInheritFromParent,
        SynchronizationScope: _WDF_SYNCHRONIZATION_SCOPE::WdfSynchronizationScopeInheritFromParent,
        ContextTypeInfo: ty.map_or(core::ptr::null(), |t| &t.0 as *const WDF_OBJECT_CONTEXT_TYPE_INFO),
        EvtCleanupCallback: cleanup,
        ..WDF_OBJECT_ATTRIBUTES::default()
    }
}

/// Owned UTF-16 buffer with a `UNICODE_STRING` view.
struct UString(Vec<u16>);

impl UString {
    fn new(s: &str) -> Self {
        Self(s.encode_utf16().collect())
    }

    fn as_unicode(&mut self) -> UNICODE_STRING {
        let bytes = (self.0.len() * 2).min(u16::MAX as usize - 1) as u16;
        UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: self.0.as_mut_ptr() }
    }
}

// -------------------------------------------------------------- bus state

/// Mutable state of one virtual device.
pub(crate) struct DeviceInner {
    /// Latest unsent report per IN endpoint.
    pending: Vec<(u8, Vec<u8>)>,
    /// Host output not yet picked up by user mode.
    outputs: VecDeque<Output>,
    /// Manual queues of pending IN transfers per endpoint (PDO lifetime).
    in_queues: Vec<(u8, WDFQUEUE)>,
    /// Pending `IOCTL_WAIT_OUTPUT` requests (FDO queue).
    wait_queue: WDFQUEUE,
}

/// A virtual device, shared by the bus (FDO) and its PDO.
pub(crate) struct DeviceState {
    serial: u32,
    owner: usize,
    pub(crate) identity: Identity,
    pub(crate) interfaces: Vec<Interface>,
    inner: SpinLock<DeviceInner>,
}

/// Child-list identification description: just the serial.
#[repr(C)]
struct ChildId {
    header: WDF_CHILD_IDENTIFICATION_DESCRIPTION_HEADER,
    serial: u32,
}

impl ChildId {
    fn new(serial: u32) -> Self {
        Self {
            header: WDF_CHILD_IDENTIFICATION_DESCRIPTION_HEADER {
                IdentificationDescriptionSize: core::mem::size_of::<ChildId>() as ULONG,
            },
            serial,
        }
    }
}

/// FDO context.
struct Bus {
    devices: SpinLock<Vec<Arc<DeviceState>>>,
    child_list: WDFCHILDLIST,
    device: WDFDEVICE,
}
context_type!(Bus, BUS_CONTEXT, "PearBusBus");

/// PDO context: one strong reference to the device state.
pub(crate) struct Pdo {
    pub(crate) state: *const DeviceState,
}
context_type!(Pdo, PDO_CONTEXT, "PearBusPdo");

impl Bus {
    fn find(&self, serial: u32) -> Option<Arc<DeviceState>> {
        self.devices.lock().iter().find(|d| d.serial == serial).cloned()
    }
}

unsafe fn bus_of(device: WDFDEVICE) -> &'static Bus {
    unsafe { &*context::<Bus>(device.cast(), &BUS_CONTEXT) }
}

// ------------------------------------------------------------ requests

pub(crate) unsafe fn complete(request: WDFREQUEST, status: NTSTATUS, information: usize) {
    unsafe {
        call_unsafe_wdf_function_binding!(WdfRequestCompleteWithInformation, request, status, information as ULONG_PTR)
    }
}

unsafe fn input_buffer<'a>(request: WDFREQUEST, min: usize) -> Option<&'a [u8]> {
    let mut buf: PVOID = null_mut();
    let mut len: usize = 0;
    let s =
        unsafe { call_unsafe_wdf_function_binding!(WdfRequestRetrieveInputBuffer, request, min, &mut buf, &mut len) };
    (ok(s) && !buf.is_null()).then(|| unsafe { core::slice::from_raw_parts(buf as *const u8, len) })
}

unsafe fn output_buffer<'a>(request: WDFREQUEST, min: usize) -> Option<&'a mut [u8]> {
    let mut buf: PVOID = null_mut();
    let mut len: usize = 0;
    let s =
        unsafe { call_unsafe_wdf_function_binding!(WdfRequestRetrieveOutputBuffer, request, min, &mut buf, &mut len) };
    (ok(s) && !buf.is_null()).then(|| unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, len) })
}

unsafe fn retrieve_next(queue: WDFQUEUE) -> Option<WDFREQUEST> {
    if queue.is_null() {
        return None;
    }
    let mut request: WDFREQUEST = null_mut();
    let s = unsafe { call_unsafe_wdf_function_binding!(WdfIoQueueRetrieveNextRequest, queue, &mut request) };
    (ok(s) && !request.is_null()).then_some(request)
}

unsafe fn manual_queue(device: WDFDEVICE) -> Result<WDFQUEUE, NTSTATUS> {
    let mut config = WDF_IO_QUEUE_CONFIG {
        Size: core::mem::size_of::<WDF_IO_QUEUE_CONFIG>() as ULONG,
        DispatchType: _WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchManual,
        PowerManaged: _WDF_TRI_STATE::WdfFalse,
        ..WDF_IO_QUEUE_CONFIG::default()
    };
    let mut queue: WDFQUEUE = null_mut();
    let s = unsafe {
        call_unsafe_wdf_function_binding!(WdfIoQueueCreate, device, &mut config, WDF_NO_OBJECT_ATTRIBUTES, &mut queue)
    };
    if ok(s) {
        Ok(queue)
    } else {
        Err(s)
    }
}

// ------------------------------------------------------- data delivery

/// A report from user mode for IN endpoint `ep`.
pub(crate) unsafe fn deliver_report(state: &DeviceState, ep: u8, data: &[u8]) {
    let mut g = state.inner.lock();
    let queue = g.in_queues.iter().find(|(e, _)| *e == ep).map_or(null_mut(), |(_, q)| *q);
    match unsafe { retrieve_next(queue) } {
        Some(request) => {
            drop(g);
            unsafe { urb::complete_in(request, data) };
        }
        None => match g.pending.iter_mut().find(|(e, _)| *e == ep) {
            Some((_, d)) => {
                d.clear();
                d.extend_from_slice(data);
            }
            None => g.pending.push((ep, data.to_vec())),
        },
    }
}

/// Host → device data for user mode.
pub(crate) unsafe fn deliver_output(state: &DeviceState, out: Output) {
    let mut g = state.inner.lock();
    match unsafe { retrieve_next(g.wait_queue) } {
        Some(request) => {
            drop(g);
            unsafe { complete_wait(request, state.serial, &out) };
        }
        None => {
            if g.outputs.len() >= 64 {
                g.outputs.pop_front();
            }
            g.outputs.push_back(out);
        }
    }
}

unsafe fn complete_wait(request: WDFREQUEST, serial: u32, out: &Output) {
    match unsafe { output_buffer(request, proto::OutputHeader::SIZE) } {
        Some(buf) => {
            let n =
                proto::OutputHeader { serial, kind: out.kind as u8, target: out.target, len: 0 }.write(buf, &out.data);
            unsafe { complete(request, S_SUCCESS, n) };
        }
        None => unsafe { complete(request, S_BUFFER_TOO_SMALL, 0) },
    }
}

// ------------------------------------------------------------ driver entry

/// # Safety
/// Called by the kernel with a valid driver object and registry path.
#[export_name = "DriverEntry"]
pub unsafe extern "system" fn driver_entry(driver: PDRIVER_OBJECT, registry_path: PCUNICODE_STRING) -> NTSTATUS {
    let mut config = WDF_DRIVER_CONFIG {
        Size: core::mem::size_of::<WDF_DRIVER_CONFIG>() as ULONG,
        EvtDriverDeviceAdd: Some(device_add),
        ..WDF_DRIVER_CONFIG::default()
    };
    unsafe {
        call_unsafe_wdf_function_binding!(
            WdfDriverCreate,
            driver,
            registry_path,
            WDF_NO_OBJECT_ATTRIBUTES,
            &mut config,
            WDF_NO_HANDLE.cast::<WDFDRIVER>(),
        )
    }
}

static INTERFACE_GUID: GUID = GUID {
    Data1: proto::INTERFACE_GUID.0,
    Data2: proto::INTERFACE_GUID.1,
    Data3: proto::INTERFACE_GUID.2,
    Data4: proto::INTERFACE_GUID.3,
};

extern "C" fn device_add(_driver: WDFDRIVER, mut init: PWDFDEVICE_INIT) -> NTSTATUS {
    unsafe {
        call_unsafe_wdf_function_binding!(WdfDeviceInitSetDeviceType, init, FILE_DEVICE_BUS_EXTENDER as DEVICE_TYPE);

        let mut child_config = WDF_CHILD_LIST_CONFIG {
            Size: core::mem::size_of::<WDF_CHILD_LIST_CONFIG>() as ULONG,
            IdentificationDescriptionSize: core::mem::size_of::<ChildId>() as ULONG,
            EvtChildListCreateDevice: Some(create_child),
            ..WDF_CHILD_LIST_CONFIG::default()
        };
        call_unsafe_wdf_function_binding!(
            WdfFdoInitSetDefaultChildListConfig,
            init,
            &mut child_config,
            WDF_NO_OBJECT_ATTRIBUTES
        );

        let mut file_config = WDF_FILEOBJECT_CONFIG {
            Size: core::mem::size_of::<WDF_FILEOBJECT_CONFIG>() as ULONG,
            EvtFileCleanup: Some(file_cleanup),
            AutoForwardCleanupClose: _WDF_TRI_STATE::WdfUseDefault,
            FileObjectClass: _WDF_FILEOBJECT_CLASS::WdfFileObjectWdfCannotUseFsContexts,
            ..WDF_FILEOBJECT_CONFIG::default()
        };
        call_unsafe_wdf_function_binding!(
            WdfDeviceInitSetFileObjectConfig,
            init,
            &mut file_config,
            WDF_NO_OBJECT_ATTRIBUTES
        );

        let mut attrs = attributes(Some(&BUS_CONTEXT), Some(bus_cleanup));
        let mut device: WDFDEVICE = null_mut();
        let s = call_unsafe_wdf_function_binding!(WdfDeviceCreate, &mut init, &mut attrs, &mut device);
        if !ok(s) {
            return s;
        }
        let child_list = call_unsafe_wdf_function_binding!(WdfFdoGetDefaultChildList, device);
        context::<Bus>(device.cast(), &BUS_CONTEXT).write(Bus {
            devices: SpinLock::new(Vec::new()),
            child_list,
            device,
        });

        let s = call_unsafe_wdf_function_binding!(WdfDeviceCreateDeviceInterface, device, &INTERFACE_GUID, null_mut());
        if !ok(s) {
            return s;
        }

        // Control requests from PearController arrive at PASSIVE_LEVEL.
        let mut queue_config = WDF_IO_QUEUE_CONFIG {
            Size: core::mem::size_of::<WDF_IO_QUEUE_CONFIG>() as ULONG,
            DispatchType: _WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchParallel,
            PowerManaged: _WDF_TRI_STATE::WdfFalse,
            DefaultQueue: 1,
            EvtIoDeviceControl: Some(bus_ioctl),
            ..WDF_IO_QUEUE_CONFIG::default()
        };
        queue_config.Settings.Parallel.NumberOfPresentedRequests = ULONG::MAX;
        let mut queue_attrs = attributes(None, None);
        queue_attrs.ExecutionLevel = _WDF_EXECUTION_LEVEL::WdfExecutionLevelPassive;
        let mut queue: WDFQUEUE = null_mut();
        call_unsafe_wdf_function_binding!(WdfIoQueueCreate, device, &mut queue_config, &mut queue_attrs, &mut queue)
    }
}

extern "C" fn bus_cleanup(object: WDFOBJECT) {
    unsafe { core::ptr::drop_in_place(context::<Bus>(object, &BUS_CONTEXT)) };
}

// ------------------------------------------------------ control interface

extern "C" fn bus_ioctl(queue: WDFQUEUE, request: WDFREQUEST, _out_len: usize, _in_len: usize, code: ULONG) {
    unsafe {
        let device = call_unsafe_wdf_function_binding!(WdfIoQueueGetDevice, queue);
        let bus = bus_of(device);
        let read_serial = || input_buffer(request, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        match code {
            proto::IOCTL_VERSION => match output_buffer(request, 4) {
                Some(out) => {
                    out[..4].copy_from_slice(&proto::PROTOCOL_VERSION.to_le_bytes());
                    complete(request, S_SUCCESS, 4);
                }
                None => complete(request, S_BUFFER_TOO_SMALL, 0),
            },
            proto::IOCTL_PLUGIN => {
                let s = match input_buffer(request, 12).and_then(Identity::decode) {
                    Some(identity) => {
                        let owner = call_unsafe_wdf_function_binding!(WdfRequestGetFileObject, request) as usize;
                        plug_in(bus, identity, owner)
                    }
                    None => S_INVALID_PARAMETER,
                };
                complete(request, s, 0);
            }
            proto::IOCTL_UNPLUG => {
                let s = read_serial().map_or(S_INVALID_PARAMETER, |serial| unplug(bus, serial));
                complete(request, s, 0);
            }
            proto::IOCTL_SUBMIT => {
                let s = match input_buffer(request, proto::SubmitHeader::SIZE).and_then(proto::SubmitHeader::decode) {
                    Some((h, data)) if data.len() <= proto::MAX_REPORT => match bus.find(h.serial) {
                        Some(state) => {
                            deliver_report(&state, h.endpoint, data);
                            S_SUCCESS
                        }
                        None => S_NO_SUCH_DEVICE,
                    },
                    _ => S_INVALID_PARAMETER,
                };
                complete(request, s, 0);
            }
            proto::IOCTL_WAIT_OUTPUT => {
                let Some(state) = read_serial().and_then(|serial| bus.find(serial)) else {
                    complete(request, S_NO_SUCH_DEVICE, 0);
                    return;
                };
                let mut g = state.inner.lock();
                if let Some(out) = g.outputs.pop_front() {
                    drop(g);
                    complete_wait(request, state.serial, &out);
                } else if g.wait_queue.is_null() {
                    drop(g);
                    complete(request, S_DEVICE_REMOVED, 0);
                } else {
                    let s = call_unsafe_wdf_function_binding!(WdfRequestForwardToIoQueue, request, g.wait_queue);
                    drop(g);
                    if !ok(s) {
                        complete(request, s, 0);
                    }
                }
            }
            _ => complete(request, S_INVALID_DEVICE_REQUEST, 0),
        }
    }
}

unsafe fn plug_in(bus: &Bus, identity: Identity, owner: usize) -> NTSTATUS {
    let serial = identity.serial;
    if serial == 0 || bus.find(serial).is_some() {
        return S_OBJECT_NAME_COLLISION;
    }
    let wait_queue = match unsafe { manual_queue(bus.device) } {
        Ok(q) => q,
        Err(s) => return s,
    };
    let interfaces = proto::interfaces(&identity.config);
    let state = Arc::new(DeviceState {
        serial,
        owner,
        identity,
        interfaces,
        inner: SpinLock::new(DeviceInner {
            pending: Vec::new(),
            outputs: VecDeque::new(),
            in_queues: Vec::new(),
            wait_queue,
        }),
    });
    bus.devices.lock().push(state);
    let mut id = ChildId::new(serial);
    let s = unsafe {
        call_unsafe_wdf_function_binding!(
            WdfChildListAddOrUpdateChildDescriptionAsPresent,
            bus.child_list,
            &mut id.header,
            null_mut()
        )
    };
    if !ok(s) {
        unsafe { unplug(bus, serial) };
    }
    s
}

unsafe fn unplug(bus: &Bus, serial: u32) -> NTSTATUS {
    let state = {
        let mut list = bus.devices.lock();
        match list.iter().position(|d| d.serial == serial) {
            Some(i) => list.swap_remove(i),
            None => return S_NO_SUCH_DEVICE,
        }
    };
    let wait_queue = core::mem::replace(&mut state.inner.lock().wait_queue, null_mut());
    unsafe {
        if !wait_queue.is_null() {
            call_unsafe_wdf_function_binding!(WdfIoQueuePurgeSynchronously, wait_queue);
            call_unsafe_wdf_function_binding!(WdfObjectDelete, wait_queue.cast());
        }
        let mut id = ChildId::new(serial);
        call_unsafe_wdf_function_binding!(WdfChildListUpdateChildDescriptionAsMissing, bus.child_list, &mut id.header);
    }
    S_SUCCESS
}

/// A handle was closed: unplug its devices and cancel its pending waits.
extern "C" fn file_cleanup(file: WDFFILEOBJECT) {
    unsafe {
        let device = call_unsafe_wdf_function_binding!(WdfFileObjectGetDevice, file);
        let bus = bus_of(device);
        let devices: Vec<Arc<DeviceState>> = bus.devices.lock().clone();
        for d in &devices {
            if d.owner == file as usize {
                unplug(bus, d.serial);
                continue;
            }
            let queue = d.inner.lock().wait_queue;
            if queue.is_null() {
                continue;
            }
            loop {
                let mut request: WDFREQUEST = null_mut();
                let s =
                    call_unsafe_wdf_function_binding!(WdfIoQueueRetrieveRequestByFileObject, queue, file, &mut request);
                if !ok(s) || request.is_null() {
                    break;
                }
                complete(request, S_CANCELLED, 0);
            }
        }
    }
}

// ------------------------------------------------------------- child PDOs

extern "C" fn create_child(
    child_list: WDFCHILDLIST,
    id: PWDF_CHILD_IDENTIFICATION_DESCRIPTION_HEADER,
    mut init: PWDFDEVICE_INIT,
) -> NTSTATUS {
    unsafe {
        let serial = (*(id as *const ChildId)).serial;
        let bus = bus_of(call_unsafe_wdf_function_binding!(WdfChildListGetDevice, child_list));
        let Some(state) = bus.find(serial) else { return S_NO_SUCH_DEVICE };
        let ident = &state.identity;

        let mut device_id = UString::new(&ident.hardware_ids[0]);
        let s = call_unsafe_wdf_function_binding!(WdfPdoInitAssignDeviceID, init, &device_id.as_unicode());
        if !ok(s) {
            return s;
        }
        for h in &ident.hardware_ids {
            let mut u = UString::new(h);
            call_unsafe_wdf_function_binding!(WdfPdoInitAddHardwareID, init, &u.as_unicode());
        }
        for c in &ident.compatible_ids {
            let mut u = UString::new(c);
            call_unsafe_wdf_function_binding!(WdfPdoInitAddCompatibleID, init, &u.as_unicode());
        }
        let mut instance = UString::new(&format!("{serial:08X}"));
        call_unsafe_wdf_function_binding!(WdfPdoInitAssignInstanceID, init, &instance.as_unicode());
        let mut text = UString::new(&ident.description);
        let mut location = UString::new("PearBus");
        call_unsafe_wdf_function_binding!(
            WdfPdoInitAddDeviceText,
            init,
            &text.as_unicode(),
            &location.as_unicode(),
            0x409
        );
        call_unsafe_wdf_function_binding!(WdfPdoInitSetDefaultLocale, init, 0x409);

        let mut attrs = attributes(Some(&PDO_CONTEXT), Some(pdo_cleanup));
        let mut pdo: WDFDEVICE = null_mut();
        let s = call_unsafe_wdf_function_binding!(WdfDeviceCreate, &mut init, &mut attrs, &mut pdo);
        if !ok(s) {
            return s;
        }
        let ctx = context::<Pdo>(pdo.cast(), &PDO_CONTEXT);
        ctx.write(Pdo { state: Arc::into_raw(Arc::clone(&state)) });

        let mut caps = WDF_DEVICE_PNP_CAPABILITIES {
            Size: core::mem::size_of::<WDF_DEVICE_PNP_CAPABILITIES>() as ULONG,
            LockSupported: _WDF_TRI_STATE::WdfUseDefault,
            EjectSupported: _WDF_TRI_STATE::WdfUseDefault,
            Removable: _WDF_TRI_STATE::WdfTrue,
            DockDevice: _WDF_TRI_STATE::WdfUseDefault,
            UniqueID: _WDF_TRI_STATE::WdfUseDefault,
            SilentInstall: _WDF_TRI_STATE::WdfUseDefault,
            SurpriseRemovalOK: _WDF_TRI_STATE::WdfTrue,
            HardwareDisabled: _WDF_TRI_STATE::WdfUseDefault,
            NoDisplayInUI: _WDF_TRI_STATE::WdfUseDefault,
            Address: serial,
            UINumber: serial,
        };
        call_unsafe_wdf_function_binding!(WdfDeviceSetPnpCapabilities, pdo, &mut caps);

        // URBs from the function driver (any IRQL <= DISPATCH_LEVEL).
        let mut queue_config = WDF_IO_QUEUE_CONFIG {
            Size: core::mem::size_of::<WDF_IO_QUEUE_CONFIG>() as ULONG,
            DispatchType: _WDF_IO_QUEUE_DISPATCH_TYPE::WdfIoQueueDispatchParallel,
            PowerManaged: _WDF_TRI_STATE::WdfFalse,
            DefaultQueue: 1,
            EvtIoInternalDeviceControl: Some(urb::pdo_internal_ioctl),
            ..WDF_IO_QUEUE_CONFIG::default()
        };
        queue_config.Settings.Parallel.NumberOfPresentedRequests = ULONG::MAX;
        let mut queue: WDFQUEUE = null_mut();
        let s = call_unsafe_wdf_function_binding!(
            WdfIoQueueCreate,
            pdo,
            &mut queue_config,
            WDF_NO_OBJECT_ATTRIBUTES,
            &mut queue
        );
        if !ok(s) {
            return s;
        }
        let mut in_queues = Vec::new();
        for ep in state.interfaces.iter().flat_map(|i| i.endpoints.iter()) {
            if ep.is_in() && ep.attributes & 2 != 0 && !in_queues.iter().any(|(a, _)| *a == ep.address) {
                match manual_queue(pdo) {
                    Ok(q) => in_queues.push((ep.address, q)),
                    Err(s) => return s,
                }
            }
        }
        state.inner.lock().in_queues = in_queues;
        urb::add_usb_bus_interface(pdo)
    }
}

extern "C" fn pdo_cleanup(object: WDFOBJECT) {
    unsafe {
        let ctx = context::<Pdo>(object, &PDO_CONTEXT);
        if !(*ctx).state.is_null() {
            let state = Arc::from_raw((*ctx).state);
            // The queues die with the PDO.
            state.inner.lock().in_queues.clear();
            (*ctx).state = core::ptr::null();
        }
    }
}

pub(crate) unsafe fn pdo_of(queue: WDFQUEUE) -> &'static mut Pdo {
    unsafe {
        let device = call_unsafe_wdf_function_binding!(WdfIoQueueGetDevice, queue);
        &mut *context::<Pdo>(device.cast(), &PDO_CONTEXT)
    }
}

/// Take a pending report for IN endpoint `ep`, or park `request` until one arrives.
pub(crate) unsafe fn read_or_park(state: &DeviceState, ep: u8, request: WDFREQUEST) -> Option<Vec<u8>> {
    let mut g = state.inner.lock();
    if let Some(i) = g.pending.iter().position(|(e, _)| *e == ep) {
        return Some(g.pending.swap_remove(i).1);
    }
    let queue = g.in_queues.iter().find(|(e, _)| *e == ep).map_or(null_mut(), |(_, q)| *q);
    if queue.is_null() {
        drop(g);
        unsafe { complete(request, S_DEVICE_REMOVED, 0) };
        return None;
    }
    let s = unsafe { call_unsafe_wdf_function_binding!(WdfRequestForwardToIoQueue, request, queue) };
    drop(g);
    if !ok(s) {
        unsafe { complete(request, s, 0) };
    }
    None
}

/// Cancel parked IN transfers of `ep` (ABORT_PIPE).
pub(crate) unsafe fn abort_endpoint(state: &DeviceState, ep: u8) {
    let queue = state.inner.lock().in_queues.iter().find(|(e, _)| *e == ep).map_or(null_mut(), |(_, q)| *q);
    while let Some(r) = unsafe { retrieve_next(queue) } {
        unsafe { complete(r, S_CANCELLED, 0) };
    }
}
