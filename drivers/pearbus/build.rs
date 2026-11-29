//! Links the driver against the WDK (KMDF 1.33) via `wdk-build`.
fn main() -> Result<(), wdk_build::ConfigError> {
    wdk_build::configure_wdk_binary_build()
}
