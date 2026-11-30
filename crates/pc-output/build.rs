//! On macOS, compiles the CoreHID bridge (`macos/VirtualHID.swift`) into a
//! static library. Swift's object files carry autolink entries for the
//! Swift runtime and CoreHID, so only the SDK library search path is added.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=macos/VirtualHID.swift");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        Ok(other) => panic!("unsupported macOS architecture {other}"),
        Err(_) => "arm64",
    };
    let sdk = String::from_utf8(Command::new("xcrun").args(["--show-sdk-path"]).output().unwrap().stdout).unwrap();
    let sdk = sdk.trim();
    let lib = out.join("libpcvhid.a");
    let status = Command::new("xcrun")
        .args(["swiftc", "-parse-as-library", "-emit-library", "-static", "-O", "-module-name", "PCVirtualHID"])
        .args(["-target", &format!("{arch}-apple-macos13"), "-sdk", sdk])
        .arg("macos/VirtualHID.swift")
        .arg("-o")
        .arg(&lib)
        .status()
        .expect("running swiftc (Xcode command line tools are required on macOS)");
    assert!(status.success(), "swiftc failed for macos/VirtualHID.swift");

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=pcvhid");
    // The SDK's Swift libraries have absolute install names (/usr/lib/swift),
    // so every binary linking pc-output (app and tests) finds the OS runtime.
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    // CoreHID is macOS 15+: weak-link so the app still starts on older systems.
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,CoreHID");
}
