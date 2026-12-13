pub mod asetek;
pub mod bragi_cooling;
pub mod commander;
pub mod device;
pub mod hwp;
pub mod k70_tkl;
pub mod keymap;
pub mod legacy_headset;
pub mod model;
pub mod platinum;
pub mod proto;
pub mod psu;
#[cfg(any(test, feature = "sim"))]
pub mod sim;
pub mod transport;

pub use device::{
    CorsairCoolerCaps, CorsairDevice, CorsairDeviceInfo, CorsairDeviceKind, CorsairHeadsetCaps,
    CorsairMouseCaps,
};
pub use hwp::{
    CorsairFlashBackup, HwpLightingKind, HwpLightingLayer, HwpProfileInfo, corsair_backup_key,
    corsair_backup_path_for, list_corsair_backups, restore_corsair_backup,
};
pub use k70_tkl::{CorsairKeyboard, CorsairKeyboardInfo, LightingEndpoint};
pub use keymap::{
    K70_TKL_KEYS, K70_TKL_LED_COUNT, KeyDef, KeyboardLayoutDesc, key_code_for_led_index,
    keys_for_layout, layout_for_device,
};
pub use model::{COOLING_DRIVER_NAME, CorsairCoolingDriver, CorsairDriver, dump_first_hwp_flash};
pub use proto::BragiError;
