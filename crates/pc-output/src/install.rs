//! PearBus driver installation (Windows).
//!
//! The driver package (`pearbus.inf`, `pearbus.sys`, `pearbus.cat`) ships in
//! the `driver` folder next to `PearController.exe`. Installing needs
//! administrator rights, so the app re-launches itself elevated with
//! `--install-driver` (one UAC prompt); the elevated instance creates the
//! root-enumerated `Root\PearBus` device and binds the driver to it — the
//! same steps as `devcon install`, done with SetupAPI directly.

#![allow(non_camel_case_types, clippy::upper_case_acronyms)]

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

type HANDLE = isize;
type BOOL = i32;
const INVALID_HANDLE_VALUE: HANDLE = -1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GUID {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct SP_DEVINFO_DATA {
    cb_size: u32,
    class_guid: GUID,
    dev_inst: u32,
    reserved: usize,
}

#[repr(C)]
struct SHELLEXECUTEINFOW {
    cb_size: u32,
    mask: u32,
    hwnd: isize,
    verb: *const u16,
    file: *const u16,
    parameters: *const u16,
    directory: *const u16,
    show: i32,
    inst_app: isize,
    id_list: *mut c_void,
    class: *const u16,
    hkey_class: isize,
    hot_key: u32,
    icon_or_monitor: isize,
    process: HANDLE,
}

#[link(name = "setupapi")]
extern "system" {
    fn SetupDiGetINFClassW(inf: *const u16, guid: *mut GUID, name: *mut u16, size: u32, required: *mut u32) -> BOOL;
    fn SetupDiCreateDeviceInfoList(guid: *const GUID, hwnd: isize) -> HANDLE;
    fn SetupDiCreateDeviceInfoW(
        set: HANDLE,
        name: *const u16,
        guid: *const GUID,
        description: *const u16,
        hwnd: isize,
        flags: u32,
        data: *mut SP_DEVINFO_DATA,
    ) -> BOOL;
    fn SetupDiSetDeviceRegistryPropertyW(
        set: HANDLE,
        data: *mut SP_DEVINFO_DATA,
        property: u32,
        buffer: *const u8,
        size: u32,
    ) -> BOOL;
    fn SetupDiCallClassInstaller(function: u32, set: HANDLE, data: *mut SP_DEVINFO_DATA) -> BOOL;
    fn SetupDiGetClassDevsW(guid: *const GUID, enumerator: *const u16, hwnd: isize, flags: u32) -> HANDLE;
    fn SetupDiEnumDeviceInfo(set: HANDLE, index: u32, data: *mut SP_DEVINFO_DATA) -> BOOL;
    fn SetupDiGetDeviceRegistryPropertyW(
        set: HANDLE,
        data: *mut SP_DEVINFO_DATA,
        property: u32,
        reg_type: *mut u32,
        buffer: *mut u8,
        size: u32,
        required: *mut u32,
    ) -> BOOL;
    fn SetupDiDestroyDeviceInfoList(set: HANDLE) -> BOOL;
}

#[link(name = "newdev")]
extern "system" {
    fn UpdateDriverForPlugAndPlayDevicesW(
        hwnd: isize,
        hardware_id: *const u16,
        inf: *const u16,
        flags: u32,
        reboot: *mut BOOL,
    ) -> BOOL;
    fn DiUninstallDriverW(hwnd: isize, inf: *const u16, flags: u32, reboot: *mut BOOL) -> BOOL;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteExW(info: *mut SHELLEXECUTEINFOW) -> BOOL;
    fn IsUserAnAdmin() -> BOOL;
}

#[link(name = "kernel32")]
extern "system" {
    fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
    fn GetExitCodeProcess(h: HANDLE, code: *mut u32) -> BOOL;
    fn CloseHandle(h: HANDLE) -> BOOL;
}

const DICD_GENERATE_ID: u32 = 1;
const SPDRP_HARDWAREID: u32 = 1;
const DIF_REGISTERDEVICE: u32 = 0x19;
const DIF_REMOVE: u32 = 0x05;
const DIGCF_ALLCLASSES: u32 = 0x04;
const INSTALLFLAG_FORCE: u32 = 1;
const SEE_MASK_NOCLOSEPROCESS: u32 = 0x40;
const SW_HIDE: i32 = 0;

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn last_error(what: &str) -> std::io::Error {
    let e = std::io::Error::last_os_error();
    std::io::Error::new(e.kind(), format!("{what}: {e}"))
}

/// The driver package shipped next to the executable.
pub fn package_inf() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let inf = exe.parent()?.join("driver").join("pearbus.inf");
    inf.exists().then_some(inf)
}

/// Install the driver: elevates with one UAC prompt when needed.
pub fn install_pearbus() -> std::io::Result<()> {
    if unsafe { IsUserAnAdmin() } != 0 {
        return install_elevated();
    }
    run_elevated("--install-driver")
}

/// Remove the PearBus device and driver package.
pub fn uninstall_pearbus() -> std::io::Result<()> {
    if unsafe { IsUserAnAdmin() } != 0 {
        return uninstall_elevated();
    }
    run_elevated("--uninstall-driver")
}

/// Re-launch this executable as administrator and wait for it.
fn run_elevated(args: &str) -> std::io::Result<()> {
    let exe = wide(std::env::current_exe()?);
    let (verb, params) = (wide("runas"), wide(args));
    let mut info = SHELLEXECUTEINFOW {
        cb_size: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        mask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: 0,
        verb: verb.as_ptr(),
        file: exe.as_ptr(),
        parameters: params.as_ptr(),
        directory: std::ptr::null(),
        show: SW_HIDE,
        inst_app: 0,
        id_list: std::ptr::null_mut(),
        class: std::ptr::null(),
        hkey_class: 0,
        hot_key: 0,
        icon_or_monitor: 0,
        process: 0,
    };
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(last_error("administrator prompt declined"));
    }
    let mut code = 1u32;
    unsafe {
        WaitForSingleObject(info.process, u32::MAX);
        GetExitCodeProcess(info.process, &mut code);
        CloseHandle(info.process);
    }
    match code {
        0 => Ok(()),
        2 => Err(std::io::Error::other(
            "the driver package is not signed for this PC: enable test signing (bcdedit /set testsigning on) \
             until the signed driver is released",
        )),
        3 => {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "driver package missing next to PearController.exe"))
        }
        c => Err(std::io::Error::other(format!("driver installation failed (code {c})"))),
    }
}

/// Hardware ids of devices of every class whose ids include `Root\PearBus`.
fn remove_bus_devices() -> usize {
    let mut removed = 0;
    unsafe {
        let set = SetupDiGetClassDevsW(std::ptr::null(), std::ptr::null(), 0, DIGCF_ALLCLASSES);
        if set == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut i = 0;
        loop {
            let mut data = SP_DEVINFO_DATA {
                cb_size: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                class_guid: GUID::default(),
                dev_inst: 0,
                reserved: 0,
            };
            if SetupDiEnumDeviceInfo(set, i, &mut data) == 0 {
                break;
            }
            i += 1;
            let mut buf = [0u8; 1024];
            let mut ty = 0;
            if SetupDiGetDeviceRegistryPropertyW(
                set,
                &mut data,
                SPDRP_HARDWAREID,
                &mut ty,
                buf.as_mut_ptr(),
                buf.len() as u32,
                std::ptr::null_mut(),
            ) == 0
            {
                continue;
            }
            let units: Vec<u16> = buf.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let ids = String::from_utf16_lossy(&units);
            if ids.split('\0').any(|id| id.eq_ignore_ascii_case(pearbus_proto::BUS_HARDWARE_ID))
                && SetupDiCallClassInstaller(DIF_REMOVE, set, &mut data) != 0
            {
                removed += 1;
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    removed
}

fn create_bus_device(inf: &Path) -> std::io::Result<()> {
    unsafe {
        let inf_w = wide(inf);
        let mut class = GUID::default();
        let mut class_name = [0u16; 64];
        if SetupDiGetINFClassW(inf_w.as_ptr(), &mut class, class_name.as_mut_ptr(), 64, std::ptr::null_mut()) == 0 {
            return Err(last_error("reading pearbus.inf"));
        }
        let set = SetupDiCreateDeviceInfoList(&class, 0);
        if set == INVALID_HANDLE_VALUE {
            return Err(last_error("SetupDiCreateDeviceInfoList"));
        }
        let mut data = SP_DEVINFO_DATA {
            cb_size: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            class_guid: GUID::default(),
            dev_inst: 0,
            reserved: 0,
        };
        let result = (|| {
            if SetupDiCreateDeviceInfoW(
                set,
                class_name.as_ptr(),
                &class,
                std::ptr::null(),
                0,
                DICD_GENERATE_ID,
                &mut data,
            ) == 0
            {
                return Err(last_error("SetupDiCreateDeviceInfo"));
            }
            // REG_MULTI_SZ: id, NUL, NUL.
            let mut ids = wide(pearbus_proto::BUS_HARDWARE_ID);
            ids.push(0);
            let bytes: Vec<u8> = ids.iter().flat_map(|u| u.to_le_bytes()).collect();
            if SetupDiSetDeviceRegistryPropertyW(set, &mut data, SPDRP_HARDWAREID, bytes.as_ptr(), bytes.len() as u32)
                == 0
            {
                return Err(last_error("setting the hardware id"));
            }
            if SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, &mut data) == 0 {
                return Err(last_error("registering Root\\PearBus"));
            }
            Ok(())
        })();
        SetupDiDestroyDeviceInfoList(set);
        result
    }
}

/// Runs as administrator (`--install-driver`).
pub fn install_elevated() -> std::io::Result<()> {
    let inf = package_inf()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "driver\\pearbus.inf not found"))?;
    // Reinstall cleanly: one bus device only.
    remove_bus_devices();
    create_bus_device(&inf)?;
    let (id, inf_w) = (wide(pearbus_proto::BUS_HARDWARE_ID), wide(&inf));
    let mut reboot = 0;
    if unsafe { UpdateDriverForPlugAndPlayDevicesW(0, id.as_ptr(), inf_w.as_ptr(), INSTALLFLAG_FORCE, &mut reboot) }
        == 0
    {
        let e = std::io::Error::last_os_error();
        remove_bus_devices();
        return Err(e);
    }
    Ok(())
}

/// Runs as administrator (`--uninstall-driver`).
pub fn uninstall_elevated() -> std::io::Result<()> {
    remove_bus_devices();
    if let Some(inf) = package_inf() {
        let inf_w = wide(inf);
        let mut reboot = 0;
        unsafe { DiUninstallDriverW(0, inf_w.as_ptr(), 0, &mut reboot) };
    }
    Ok(())
}

/// Exit code for the elevated helper: 0 ok, 2 signature rejected, 3 missing package, 1 other.
pub fn exit_code(r: &std::io::Result<()>) -> i32 {
    match r {
        Ok(()) => 0,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 3,
        // ERROR_INVALID_IMAGE_HASH / TRUST_E_NOSIGNATURE / ERROR_AUTHENTICODE_* family.
        Err(e) if matches!(e.raw_os_error(), Some(577 | -2146762496 | -536870353 | -536870354)) => 2,
        Err(_) => 1,
    }
}
