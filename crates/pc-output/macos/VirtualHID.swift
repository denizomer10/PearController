// Bridge from PearController (Rust) to Apple's CoreHID virtual devices.
//
// CoreHID (macOS 15+) is Apple's own, public HID API: a `HIDVirtualDevice`
// becomes a real HID device in the system without any driver or extension.
// It requires the `com.apple.developer.hid.virtual.device` entitlement.
// CoreHID only has a Swift API, so this file exposes a tiny C ABI
// (`pc_vhid_*`); all controller logic stays in Rust.

import CoreHID
import Foundation

private struct NoSuchReport: Error {}

@available(macOS 15, *)
private final class VirtualPad: HIDVirtualDeviceDelegate, @unchecked Sendable {
    let device: HIDVirtualDevice
    let features: [UInt8: Data]
    let lock = NSLock()
    var outputs: [(UInt8, UInt8, Data)] = []
    let reports: AsyncStream<Data>
    let continuation: AsyncStream<Data>.Continuation
    var pump: Task<Void, Never>?

    init?(properties: HIDVirtualDevice.Properties, features: [UInt8: Data]) {
        guard let device = HIDVirtualDevice(properties: properties) else { return nil }
        self.device = device
        self.features = features
        (reports, continuation) = AsyncStream.makeStream(of: Data.self, bufferingPolicy: .bufferingNewest(16))
    }

    func start() async {
        await device.activate(delegate: self)
        let device = self.device
        let reports = self.reports
        // One long-lived task delivers input reports in order.
        pump = Task {
            for await report in reports {
                try? await device.dispatchInputReport(data: report, timestamp: SuspendingClock.now)
            }
        }
    }

    // Host → device: output reports (rumble, LEDs) and feature writes.
    func hidVirtualDevice(_ device: HIDVirtualDevice, receivedSetReportRequestOfType type: HIDReportType,
                          id: HIDReportID?, data: Data) async throws {
        let kind: UInt8 = type == .feature ? 2 : 1
        lock.withLock {
            if outputs.count >= 64 { outputs.removeFirst() }
            outputs.append((kind, id?.rawValue ?? 0, data))
        }
    }

    // Host → device: feature reads (calibration, MAC address …).
    func hidVirtualDevice(_ device: HIDVirtualDevice, receivedGetReportRequestOfType type: HIDReportType,
                          id: HIDReportID?, maxSize: Int) async throws -> Data {
        guard type == .feature, let data = features[id?.rawValue ?? 0] else { throw NoSuchReport() }
        return data.prefix(maxSize)
    }
}

/// Create and activate a virtual device. `features` is packed as
/// `id:u8 len:u16le data…` records. Returns NULL if CoreHID refuses
/// (no entitlement, macOS older than 15, invalid descriptor).
@_cdecl("pc_vhid_create")
public func pc_vhid_create(_ descriptor: UnsafePointer<UInt8>, _ descriptorLen: Int,
                           _ vendorID: UInt32, _ productID: UInt32, _ version: UInt32, _ transport: UInt8,
                           _ product: UnsafePointer<CChar>, _ manufacturer: UnsafePointer<CChar>,
                           _ serial: UnsafePointer<CChar>,
                           _ features: UnsafePointer<UInt8>?, _ featuresLen: Int) -> UnsafeMutableRawPointer? {
    guard #available(macOS 15, *) else { return nil }
    var table: [UInt8: Data] = [:]
    if let features {
        var p = 0
        while p + 3 <= featuresLen {
            let id = features[p]
            let len = Int(features[p + 1]) | Int(features[p + 2]) << 8
            p += 3
            guard p + len <= featuresLen else { break }
            table[id] = Data(bytes: features + p, count: len)
            p += len
        }
    }
    let serialText = String(cString: serial)
    let properties = HIDVirtualDevice.Properties(
        descriptor: Data(bytes: descriptor, count: descriptorLen),
        vendorID: vendorID,
        productID: productID,
        transport: transport == 1 ? .bluetooth : .usb,
        product: String(cString: product),
        manufacturer: String(cString: manufacturer),
        versionNumber: UInt64(version),
        serialNumber: serialText,
        uniqueID: "PearController-\(serialText)")
    guard let pad = VirtualPad(properties: properties, features: table) else { return nil }
    let done = DispatchSemaphore(value: 0)
    Task {
        await pad.start()
        done.signal()
    }
    done.wait()
    return Unmanaged.passRetained(pad).toOpaque()
}

/// Queue an input report (non-blocking).
@_cdecl("pc_vhid_send")
public func pc_vhid_send(_ handle: UnsafeMutableRawPointer, _ data: UnsafePointer<UInt8>, _ len: Int) -> Int32 {
    guard #available(macOS 15, *) else { return -1 }
    let pad = Unmanaged<VirtualPad>.fromOpaque(handle).takeUnretainedValue()
    pad.continuation.yield(Data(bytes: data, count: len))
    return 0
}

/// Next host → device report: returns its length (copied into `out`, truncated
/// to `capacity`) with `kind` 1 = output, 2 = feature; -1 when there is none.
@_cdecl("pc_vhid_poll")
public func pc_vhid_poll(_ handle: UnsafeMutableRawPointer, _ out: UnsafeMutablePointer<UInt8>, _ capacity: Int,
                         _ kind: UnsafeMutablePointer<UInt8>, _ reportID: UnsafeMutablePointer<UInt8>) -> Int {
    guard #available(macOS 15, *) else { return -1 }
    let pad = Unmanaged<VirtualPad>.fromOpaque(handle).takeUnretainedValue()
    pad.lock.lock()
    defer { pad.lock.unlock() }
    guard !pad.outputs.isEmpty else { return -1 }
    let (k, id, data) = pad.outputs.removeFirst()
    kind.pointee = k
    reportID.pointee = id
    let n = min(data.count, capacity)
    data.copyBytes(to: out, count: n)
    return n
}

/// Remove the device and free the handle.
@_cdecl("pc_vhid_destroy")
public func pc_vhid_destroy(_ handle: UnsafeMutableRawPointer) {
    guard #available(macOS 15, *) else { return }
    let pad = Unmanaged<VirtualPad>.fromOpaque(handle).takeRetainedValue()
    pad.continuation.finish()
    pad.pump?.cancel()
}
