//! Vendor-neutral Windows services shared by every OpenGear driver crate.
//!
//! Nothing in this crate may depend on a hardware brand: vendor-specific protocols (ASUS
//! `ASUSManagement`, HP `hpqBIntM`, …) live in their own crate and build on top of [`wmi`].

pub mod audio_fx;
pub mod elevation;
pub mod games;
pub mod gpu_cooling;
pub mod keyboard;
pub mod laptop;
pub mod laptop_display;
pub mod mic_monitor;
#[cfg(windows)]
pub mod named_mutex;
pub mod pawnio;
pub mod power;
#[cfg(windows)]
pub(crate) mod registry;
pub mod storage_temp;
pub mod telemetry;
pub mod voice_analysis;
pub mod voice_apo;
pub mod voice_dsp;
#[cfg(windows)]
pub mod wasapi;
pub mod wmi;

pub use elevation::{
    is_elevated, is_within_dir, program_files_dir, relaunch_as_admin, run_elevated_command,
};
pub use gpu_cooling::{GPU_MIN_FAN_PCT, GpuCoolingDevice, GpuCoolingDriver};
pub use keyboard::{KeyResolver, OsKeyboardLayout};
pub use laptop::{
    DisplayInfo, LaptopBatteryInfo, is_laptop_chassis, read_display_info, read_laptop_battery,
    set_display_brightness, set_display_refresh_rate,
};
pub use laptop_display::{LaptopDisplayDevice, LaptopDisplayDriver};
pub use pawnio::PawnIoAvailability;
pub use power::{PowerPlan, list_power_plans, set_active_power_plan};
pub use storage_temp::read_nvme_max_temp_c;
pub use telemetry::{GpuTelemetry, StaticSystemInfo, SystemTelemetry, TelemetryCollector};
pub use voice_apo::{VoiceMicDevice, VoiceMicDriver};
