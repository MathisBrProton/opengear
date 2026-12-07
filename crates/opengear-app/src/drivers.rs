//! Registry of hardware backends: the one place where driver crates are plugged into the app.
//!
//! Supporting a new transport or vendor = implementing the relevant trait in its crate and adding
//! it to the matching list here. Nothing else in the app names a vendor implementation.

use opengear_asus::{AsusAuraDriver, AsusWmiCoolingDriver, AsusWmiRamBackend};
use opengear_core::driver::Driver;
use opengear_corsair::{CorsairCoolingDriver, CorsairDriver};
use opengear_hp::HpOmenDriver;
use opengear_hyperx::HyperXDriver;
use opengear_logitech::LogitechDriver;
use opengear_mainboard::{PawnIoRamBackend, RamRgb, RamRgbDriver, SuperIoCoolingDriver};
use opengear_nzxt::NzxtDriver;
use opengear_openrgb::{OpenRgbDriver, OpenRgbRamBackend};
use opengear_platform::{GpuCoolingDriver, LaptopDisplayDriver, VoiceMicDriver};
use opengear_razer::RazerDriver;
use opengear_steelseries::SteelSeriesDriver;

/// Device drivers discovered through the shared model (`opengear_core::driver`).
///
/// A new vendor plugs in here: its crate implements `Driver` + `Device`, and one line below makes
/// its devices appear with their status, settings and lighting in every view. Drivers marked
/// `experimental()` are only discovered when the user enables them.
pub fn device_drivers() -> Vec<Box<dyn Driver>> {
    vec![
        Box::new(CorsairDriver),
        Box::new(CorsairCoolingDriver),
        Box::new(LogitechDriver),
        Box::new(AsusAuraDriver),
        Box::new(AsusWmiCoolingDriver),
        Box::new(SuperIoCoolingDriver),
        Box::new(GpuCoolingDriver),
        Box::new(RamRgbDriver::new(ram_rgb())),
        Box::new(HpOmenDriver),
        Box::new(LaptopDisplayDriver),
        Box::new(VoiceMicDriver),
        Box::new(RazerDriver),
        Box::new(SteelSeriesDriver),
        Box::new(HyperXDriver),
        Box::new(NzxtDriver),
        Box::new(OpenRgbDriver),
    ]
}

pub fn dump_corsair_hwp() -> anyhow::Result<String> {
    opengear_corsair::dump_first_hwp_flash()
}

/// RAM RGB backends, in probe order: native SMBus first, then the board vendor interface, then
/// OpenRGB (the only one usable without administrator rights).
pub fn ram_rgb() -> RamRgb {
    RamRgb::new(vec![
        Box::new(PawnIoRamBackend),
        Box::new(AsusWmiRamBackend),
        Box::new(OpenRgbRamBackend),
    ])
}
