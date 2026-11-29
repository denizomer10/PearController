//! URB handling for the child PDOs.
//!
//! The URB structures are read by offset (64-bit layouts from `usb.h`)
//! instead of through generated bindings, so only the fields used here
//! matter and the code does not depend on how anonymous unions are named.
//!
//! Common to all transfer URBs (`_URB_CONTROL_*`, `_URB_BULK_OR_INTERRUPT_TRANSFER`):
//!
//! | offset | field |
//! |---|---|
//! | 0 | `Hdr.Length: u16` |
//! | 2 | `Hdr.Function: u16` |
//! | 4 | `Hdr.Status: i32` (USBD_STATUS) |
//! | 24 | `PipeHandle` / reserved |
//! | 32 | `TransferFlags: u32` |
//! | 36 | `TransferBufferLength: u32` |
//! | 40 | `TransferBuffer: *mut u8` |
//! | 48 | `TransferBufferMDL: *mut MDL` |
//! | 128 | `SetupPacket[8]` / request fields |

use crate::{
    abort_endpoint, complete, deliver_output, pdo_of, read_or_park, DeviceState, S_DEVICE_REMOVED,
    S_INVALID_DEVICE_REQUEST, S_NOT_SUPPORTED, S_SUCCESS, S_UNSUCCESSFUL,
};
use core::ptr::null_mut;
use pearbus_proto::{self as proto, ControlResult, Output, OutputKind, Setup};
use wdk_sys::ntddk::MmMapLockedPagesSpecifyCache;
use wdk_sys::*;

const IOCTL_INTERNAL_USB_SUBMIT_URB: u32 = 0x0022_0003;
const IOCTL_INTERNAL_USB_RESET_PORT: u32 = 0x0022_0007;
const IOCTL_INTERNAL_USB_GET_PORT_STATUS: u32 = 0x0022_0013;
const IOCTL_INTERNAL_USB_CYCLE_PORT: u32 = 0x0022_001F;

const USBD_STATUS_SUCCESS: i32 = 0;
const USBD_STATUS_STALL_PID: i32 = 0xC000_0004_u32 as i32;
const USBD_STATUS_INVALID_URB_FUNCTION: i32 = 0x8000_0200_u32 as i32;
const USBD_STATUS_INVALID_PIPE_HANDLE: i32 = 0x8000_0300_u32 as i32;
const USBD_TRANSFER_DIRECTION_IN: u32 = 1;
const USBD_PORT_ENABLED: u32 = 1;
const USBD_PORT_CONNECTED: u32 = 2;

/// Fake handles: the function driver only hands them back to us.
const PIPE_HANDLE: usize = 0xC0DE_0000;
const INTERFACE_HANDLE: usize = 0xC0DE_1000;
const CONFIG_HANDLE: usize = 0xC0DE_2000;

unsafe fn rd<T: Copy>(base: *const u8, off: usize) -> T {
    unsafe { core::ptr::read_unaligned(base.add(off).cast::<T>()) }
}

unsafe fn wr<T>(base: *mut u8, off: usize, v: T) {
    unsafe { core::ptr::write_unaligned(base.add(off).cast::<T>(), v) }
}

unsafe fn set_status(urb: *mut u8, status: i32) {
    unsafe { wr(urb, 4, status) }
}

fn pipe_endpoint(handle: usize) -> Option<u8> {
    (handle & !0xFF == PIPE_HANDLE).then_some(handle as u8)
}

/// `Parameters.Others.Arg1` of an internal device control request.
unsafe fn arg1(request: WDFREQUEST) -> PVOID {
    let mut params = WDF_REQUEST_PARAMETERS {
        Size: core::mem::size_of::<WDF_REQUEST_PARAMETERS>() as USHORT,
        ..WDF_REQUEST_PARAMETERS::default()
    };
    unsafe {
        call_unsafe_wdf_function_binding!(WdfRequestGetParameters, request, &mut params);
        params.Parameters.Others.Arg1
    }
}

/// System address of the transfer buffer (direct pointer or mapped MDL).
unsafe fn transfer_buffer(urb: *mut u8) -> Option<(*mut u8, usize)> {
    unsafe {
        let len = rd::<u32>(urb, 36) as usize;
        let buf = rd::<*mut u8>(urb, 40);
        if !buf.is_null() || len == 0 {
            return Some((buf, if buf.is_null() { 0 } else { len }));
        }
        let mdl = rd::<PMDL>(urb, 48);
        if mdl.is_null() {
            return None;
        }
        const MDL_MAPPED_TO_SYSTEM_VA: i16 = 0x0001;
        const MDL_SOURCE_IS_NONPAGED_POOL: i16 = 0x0004;
        let va = if (*mdl).MdlFlags & (MDL_MAPPED_TO_SYSTEM_VA | MDL_SOURCE_IS_NONPAGED_POOL) != 0 {
            (*mdl).MappedSystemVa
        } else {
            // KernelMode, MmCached, NormalPagePriority | MdlMappingNoExecute
            MmMapLockedPagesSpecifyCache(mdl, 0 as _, 1 as _, null_mut(), 0, 16 | 0x4000_0000)
        };
        (!va.is_null()).then_some((va.cast(), len))
    }
}

/// Copy `data` into the URB's buffer; returns bytes written.
unsafe fn write_transfer(urb: *mut u8, data: &[u8]) -> usize {
    unsafe {
        let Some((buf, len)) = transfer_buffer(urb) else { return 0 };
        let n = data.len().min(len);
        if n > 0 {
            core::ptr::copy_nonoverlapping(data.as_ptr(), buf, n);
        }
        wr(urb, 36, n as u32);
        n
    }
}

/// Complete a parked interrupt-IN request with a report.
pub(crate) unsafe fn complete_in(request: WDFREQUEST, data: &[u8]) {
    unsafe {
        let urb = arg1(request).cast::<u8>();
        if urb.is_null() {
            complete(request, S_UNSUCCESSFUL, 0);
            return;
        }
        write_transfer(urb, data);
        set_status(urb, USBD_STATUS_SUCCESS);
        complete(request, S_SUCCESS, 0);
    }
}

pub(crate) extern "C" fn pdo_internal_ioctl(
    queue: WDFQUEUE,
    request: WDFREQUEST,
    _out_len: usize,
    _in_len: usize,
    code: ULONG,
) {
    unsafe {
        let pdo = pdo_of(queue);
        if pdo.state.is_null() {
            complete(request, S_DEVICE_REMOVED, 0);
            return;
        }
        let state = &*pdo.state;
        match code {
            IOCTL_INTERNAL_USB_SUBMIT_URB => {
                let urb = arg1(request).cast::<u8>();
                if urb.is_null() {
                    complete(request, S_INVALID_DEVICE_REQUEST, 0);
                    return;
                }
                if let Some(status) = handle_urb(state, request, urb) {
                    complete(request, status, 0);
                }
            }
            IOCTL_INTERNAL_USB_GET_PORT_STATUS => {
                let status = arg1(request).cast::<u32>();
                if !status.is_null() {
                    *status = USBD_PORT_ENABLED | USBD_PORT_CONNECTED;
                }
                complete(request, S_SUCCESS, 0);
            }
            IOCTL_INTERNAL_USB_RESET_PORT | IOCTL_INTERNAL_USB_CYCLE_PORT => complete(request, S_SUCCESS, 0),
            // Selective suspend (idle notification) and anything else: not supported.
            _ => complete(request, S_NOT_SUPPORTED, 0),
        }
    }
}

/// Process one URB; `None` when the request was parked (completed later).
unsafe fn handle_urb(state: &DeviceState, request: WDFREQUEST, urb: *mut u8) -> Option<NTSTATUS> {
    unsafe {
        let function = rd::<u16>(urb, 2);
        let length = rd::<u32>(urb, 36) as u16;
        let flags = rd::<u32>(urb, 32);
        let dir = |out: u8| if flags & USBD_TRANSFER_DIRECTION_IN != 0 { out | 0x80 } else { out };
        let req = |request_type: u8, request: u8, value: u16, index: u16| Setup {
            request_type,
            request,
            value,
            index,
            length,
        };
        let setup = match function {
            0x0000 => return Some(select_configuration(state, urb)),
            0x0001 => return Some(select_interface(state, urb)),
            0x0002 => {
                if let Some(ep) = pipe_endpoint(rd::<usize>(urb, 24)) {
                    abort_endpoint(state, ep);
                }
                set_status(urb, USBD_STATUS_SUCCESS);
                return Some(S_SUCCESS);
            }
            0x0009 => return bulk_or_interrupt(state, request, urb),
            // Reset/clear stall on a pipe, set/clear feature: nothing to do.
            0x000D..=0x0012 | 0x001E | 0x0030 | 0x0031 => {
                set_status(urb, USBD_STATUS_SUCCESS);
                return Some(S_SUCCESS);
            }
            0x0008 | 0x0032 => Setup::from_bytes(rd::<[u8; 8]>(urb, 128)),
            // GET_DESCRIPTOR from device / endpoint / interface.
            0x000B | 0x0024 | 0x0028 => {
                let recipient = match function {
                    0x000B => 0x80,
                    0x0024 => 0x82,
                    _ => 0x81,
                };
                let value = (rd::<u8>(urb, 131) as u16) << 8 | rd::<u8>(urb, 130) as u16;
                req(recipient, 6, value, rd::<u16>(urb, 132))
            }
            // GET_STATUS from device / interface / endpoint / other.
            0x0013 => req(0x80, 0, 0, rd::<u16>(urb, 132)),
            0x0014 => req(0x81, 0, 0, rd::<u16>(urb, 132)),
            0x0015 => req(0x82, 0, 0, rd::<u16>(urb, 132)),
            0x0021 => req(0x83, 0, 0, rd::<u16>(urb, 132)),
            0x0026 => req(0x80, 8, 0, 0),
            0x0027 => req(0x81, 10, 0, rd::<u16>(urb, 132)),
            // Vendor/class requests: device, interface, endpoint, other.
            0x0017..=0x001C | 0x001F | 0x0020 => {
                let base = match function {
                    0x0017 => 0x40,
                    0x0018 => 0x41,
                    0x0019 => 0x42,
                    0x0020 => 0x43,
                    0x001A => 0x20,
                    0x001B => 0x21,
                    0x001C => 0x22,
                    _ => 0x23,
                };
                req(dir(base), rd::<u8>(urb, 129), rd::<u16>(urb, 130), rd::<u16>(urb, 132))
            }
            _ => {
                set_status(urb, USBD_STATUS_INVALID_URB_FUNCTION);
                return Some(S_NOT_SUPPORTED);
            }
        };
        Some(run_control(state, urb, setup))
    }
}

unsafe fn run_control(state: &DeviceState, urb: *mut u8, setup: Setup) -> NTSTATUS {
    unsafe {
        let out_data: &[u8] = if setup.is_in() {
            &[]
        } else {
            match transfer_buffer(urb) {
                Some((buf, len)) if !buf.is_null() => core::slice::from_raw_parts(buf, len),
                _ => &[],
            }
        };
        match proto::control(&state.identity, setup, out_data) {
            ControlResult::Data(v) => {
                let n = v.len().min(setup.length as usize);
                write_transfer(urb, &v[..n]);
            }
            ControlResult::Ack => {
                if setup.is_in() {
                    wr(urb, 36, 0u32);
                }
            }
            ControlResult::Output(o) => deliver_output(state, o),
            ControlResult::Stall => {
                set_status(urb, USBD_STATUS_STALL_PID);
                return S_UNSUCCESSFUL;
            }
        }
        set_status(urb, USBD_STATUS_SUCCESS);
        S_SUCCESS
    }
}

unsafe fn bulk_or_interrupt(state: &DeviceState, request: WDFREQUEST, urb: *mut u8) -> Option<NTSTATUS> {
    unsafe {
        let Some(ep) = pipe_endpoint(rd::<usize>(urb, 24)) else {
            set_status(urb, USBD_STATUS_INVALID_PIPE_HANDLE);
            return Some(S_INVALID_DEVICE_REQUEST);
        };
        if ep & 0x80 != 0 {
            let data = read_or_park(state, ep, request)?;
            write_transfer(urb, &data);
            set_status(urb, USBD_STATUS_SUCCESS);
            return Some(S_SUCCESS);
        }
        let data = match transfer_buffer(urb) {
            Some((buf, len)) if !buf.is_null() => core::slice::from_raw_parts(buf, len).to_vec(),
            _ => alloc::vec::Vec::new(),
        };
        deliver_output(state, Output { kind: OutputKind::Interrupt, target: ep, data });
        set_status(urb, USBD_STATUS_SUCCESS);
        Some(S_SUCCESS)
    }
}

/// Fill one `USBD_INTERFACE_INFORMATION`; returns its `Length`.
///
/// Layout: `Length:u16 @0, InterfaceNumber @2, AlternateSetting @3, Class @4,
/// SubClass @5, Protocol @6, InterfaceHandle @8, NumberOfPipes:u32 @16,
/// Pipes[] @24` (24 bytes each: `MaximumPacketSize:u16 @0, EndpointAddress @2,
/// Interval @3, PipeType:i32 @4, PipeHandle @8, MaximumTransferSize:u32 @16`).
unsafe fn fill_interface(state: &DeviceState, info: *mut u8) -> usize {
    unsafe {
        let length = rd::<u16>(info, 0) as usize;
        let (number, alternate) = (rd::<u8>(info, 2), rd::<u8>(info, 3));
        if let Some(i) = state.interfaces.iter().find(|i| i.number == number && i.alternate == alternate) {
            wr(info, 4, i.class);
            wr(info, 5, i.subclass);
            wr(info, 6, i.protocol);
            wr(info, 8, INTERFACE_HANDLE | number as usize);
            let n = i.endpoints.len().min(length.saturating_sub(24) / 24);
            wr(info, 16, n as u32);
            for (k, ep) in i.endpoints.iter().take(n).enumerate() {
                let p = info.add(24 + k * 24);
                wr(p, 0, ep.max_packet);
                wr(p, 2, ep.address);
                wr(p, 3, ep.interval);
                wr(p, 4, (ep.attributes & 3) as i32);
                wr(p, 8, PIPE_HANDLE | ep.address as usize);
                wr(p, 16, 4096u32);
            }
        }
        length
    }
}

/// `_URB_SELECT_CONFIGURATION`: descriptor @24, handle @32, interfaces @40.
unsafe fn select_configuration(state: &DeviceState, urb: *mut u8) -> NTSTATUS {
    unsafe {
        if !rd::<PVOID>(urb, 24).is_null() {
            let end = rd::<u16>(urb, 0) as usize;
            let mut off = 40;
            while off + 24 <= end {
                let len = fill_interface(state, urb.add(off));
                if len < 24 {
                    break;
                }
                off += len;
            }
            wr(urb, 32, CONFIG_HANDLE);
        }
        set_status(urb, USBD_STATUS_SUCCESS);
        S_SUCCESS
    }
}

/// `_URB_SELECT_INTERFACE`: handle @24, interface @32.
unsafe fn select_interface(state: &DeviceState, urb: *mut u8) -> NTSTATUS {
    unsafe {
        fill_interface(state, urb.add(32));
        set_status(urb, USBD_STATUS_SUCCESS);
        S_SUCCESS
    }
}

// ----------------------------------------------- USB bus interface (USBDI V1)

#[repr(C)]
struct UsbdVersionInformation {
    usbdi_version: u32,
    supported_usb_version: u32,
}

/// `USB_BUS_INTERFACE_USBDI_V1` (queried by `USBD_CreateHandle` in function drivers).
#[repr(C)]
struct UsbBusInterfaceV1 {
    size: u16,
    version: u16,
    bus_context: PVOID,
    interface_reference: Option<unsafe extern "C" fn(PVOID)>,
    interface_dereference: Option<unsafe extern "C" fn(PVOID)>,
    get_usbdi_version: Option<unsafe extern "C" fn(PVOID, *mut UsbdVersionInformation, *mut u32)>,
    query_bus_time: Option<unsafe extern "C" fn(PVOID, *mut u32) -> NTSTATUS>,
    submit_iso_out_urb: Option<unsafe extern "C" fn(PVOID, PVOID) -> NTSTATUS>,
    query_bus_information: Option<unsafe extern "C" fn(PVOID, u32, PVOID, *mut u32, *mut u32) -> NTSTATUS>,
    is_device_high_speed: Option<unsafe extern "C" fn(PVOID) -> u8>,
}

/// `USB_BUS_INTERFACE_USBDI_GUID` {B1A96A13-3DE0-4574-9B01-C08FEA65F8AD}.
static USBDI_GUID: GUID =
    GUID { Data1: 0xB1A9_6A13, Data2: 0x3DE0, Data3: 0x4574, Data4: [0x9B, 0x01, 0xC0, 0x8F, 0xEA, 0x65, 0xF8, 0xAD] };

unsafe extern "C" fn iface_noop(_ctx: PVOID) {}

unsafe extern "C" fn get_usbdi_version(_ctx: PVOID, info: *mut UsbdVersionInformation, caps: *mut u32) {
    unsafe {
        if !info.is_null() {
            (*info).usbdi_version = 0x0500;
            (*info).supported_usb_version = 0x0200;
        }
        if !caps.is_null() {
            *caps = 0;
        }
    }
}

unsafe extern "C" fn query_bus_time(_ctx: PVOID, frame: *mut u32) -> NTSTATUS {
    unsafe {
        if !frame.is_null() {
            *frame = 0;
        }
    }
    S_SUCCESS
}

unsafe extern "C" fn submit_iso_out_urb(_ctx: PVOID, _urb: PVOID) -> NTSTATUS {
    S_NOT_SUPPORTED
}

unsafe extern "C" fn query_bus_information(_: PVOID, _: u32, _: PVOID, _: *mut u32, _: *mut u32) -> NTSTATUS {
    S_NOT_SUPPORTED
}

unsafe extern "C" fn is_device_high_speed(_ctx: PVOID) -> u8 {
    0
}

pub(crate) unsafe fn add_usb_bus_interface(pdo: WDFDEVICE) -> NTSTATUS {
    // WDF copies the structure; it only needs to live for this call.
    let mut iface = UsbBusInterfaceV1 {
        size: core::mem::size_of::<UsbBusInterfaceV1>() as u16,
        version: 1, // USB_BUSIF_USBDI_VERSION_1
        bus_context: pdo.cast(),
        interface_reference: Some(iface_noop),
        interface_dereference: Some(iface_noop),
        get_usbdi_version: Some(get_usbdi_version),
        query_bus_time: Some(query_bus_time),
        submit_iso_out_urb: Some(submit_iso_out_urb),
        query_bus_information: Some(query_bus_information),
        is_device_high_speed: Some(is_device_high_speed),
    };
    let mut config = WDF_QUERY_INTERFACE_CONFIG {
        Size: core::mem::size_of::<WDF_QUERY_INTERFACE_CONFIG>() as ULONG,
        Interface: (&mut iface as *mut UsbBusInterfaceV1).cast(),
        InterfaceType: &USBDI_GUID,
        SendQueryToParentStack: 0,
        EvtDeviceProcessQueryInterfaceRequest: None,
        ImportInterface: 0,
    };
    unsafe { call_unsafe_wdf_function_binding!(WdfDeviceAddQueryInterface, pdo, &mut config) }
}
