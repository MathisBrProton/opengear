//! Devices appearing and disappearing.

use super::BackendEngine;
use super::lighting::seed_and_resize_device_lighting;
use crate::system_events::SysEvent;
use crate::ui::BackendMsg;
use opengear_core::{DetectedDevice, scan_hid_devices};
use opengear_platform::list_power_plans;
use std::sync::mpsc::Sender;
use tracing::info;

pub(crate) fn signature_from_detected(devices: &[DetectedDevice]) -> Vec<(u16, u16, u16)> {
    let mut sig: Vec<(u16, u16, u16)> = devices
        .iter()
        .map(|d| (d.vid, d.pid, d.usage_page))
        .collect();
    sig.sort_unstable();
    sig.dedup();
    sig
}

pub(crate) fn compute_hid_signature() -> Vec<(u16, u16, u16)> {
    signature_from_detected(&scan_hid_devices(false).unwrap_or_default())
}

pub(crate) fn changed_vendors(old: &[(u16, u16, u16)], new: &[(u16, u16, u16)]) -> Vec<u16> {
    let mut v: Vec<u16> = old
        .iter()
        .filter(|e| !new.contains(e))
        .chain(new.iter().filter(|e| !old.contains(e)))
        .map(|e| e.0)
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

impl BackendEngine {
    /// Compare the devices with the last known ones without making the app wait: listing them
    /// takes over 100 ms. A difference comes back as a normal change of devices.
    pub(crate) fn look_for_missed_change(&self, tx: Sender<BackendMsg>) {
        let known = self.last_hid_sig.clone();
        let look = move || {
            if compute_hid_signature() != known {
                let _ = tx.send(BackendMsg::SysEvent(SysEvent::DevicesChanged));
            }
        };
        let _ = std::thread::Builder::new()
            .name("opengear-usb-check".into())
            .spawn(look);
    }

    pub(crate) fn check_hotplug(&mut self) -> bool {
        let sig = compute_hid_signature();
        if sig == self.last_hid_sig {
            return false;
        }
        let vendors = changed_vendors(&self.last_hid_sig, &sig);
        info!("Changement USB/HID détecté ({vendors:04X?}) — reconnexion ciblée…");
        self.last_hid_sig = sig;
        self.reconnect_vendors(&vendors);
        self.reapply_runtime_state();
        true
    }

    pub(crate) fn check_dormant_wireless(&mut self) -> bool {
        let added = crate::ui::devices::discover_dormant_wireless(
            &mut self.driver_devices,
            &self.drivers,
            &self.config.experimental_drivers,
        );
        if added == 0 {
            return false;
        }
        info!(
            added,
            "Périphérique sans fil réveillé détecté automatiquement"
        );
        seed_and_resize_device_lighting(&mut self.config, &mut self.driver_devices);
        self.invalidate_keyboard_view();
        self.refresh_curve_states();
        if !self.headless {
            self.sync_openrgb_server();
            self.sync_tray_state();
        }
        true
    }

    pub(crate) fn reconnect_vendors(&mut self, vendors: &[u16]) {
        let enabled = &self.config.experimental_drivers;
        let touched_prefixes: Vec<String> = self
            .drivers
            .iter()
            .filter(|d| {
                (!d.experimental() || enabled.contains(d.name()))
                    && d.usb_vendor_ids().iter().any(|v| vendors.contains(v))
            })
            .map(|d| format!("{}:", d.name()))
            .collect();
        self.rediscover_drivers_for(vendors);
        seed_and_resize_device_lighting(&mut self.config, &mut self.driver_devices);
        for prefix in &touched_prefixes {
            self.live
                .last_frame_at
                .retain(|id, _| !id.starts_with(prefix));
            self.live
                .last_frames
                .retain(|id, _| !id.starts_with(prefix));
            self.live
                .active_devices
                .retain(|id| !id.starts_with(prefix));
        }
        self.invalidate_keyboard_view();
        self.scanned_devices = scan_hid_devices(false).unwrap_or_default();
        self.sync_tray_state();
    }

    pub(crate) fn reconnect_all(&mut self) {
        self.stop_players();
        self.driver_devices =
            crate::ui::devices::discover_all(&self.drivers, &self.config.experimental_drivers);
        seed_and_resize_device_lighting(&mut self.config, &mut self.driver_devices);
        self.invalidate_rgb_frames();
        self.live.active_devices.clear();
        self.invalidate_keyboard_view();

        self.fans.keepalive.clear();
        self.refresh_curve_states();
        if !self.headless {
            self.sync_cooling_marker();
            self.power_plans = list_power_plans();
            self.scanned_devices = scan_hid_devices(false).unwrap_or_default();
            self.last_hid_sig = compute_hid_signature();
            self.sync_openrgb_server();
            self.sync_tray_state();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_brand_that_changed_is_reconnected() {
        let before = [
            (0x046D, 0xC547, 0xFF00),
            (0x0B05, 0x19AF, 0xFF72),
            (0x1B1C, 0x1B73, 0xFF42),
        ];
        let after = [(0x0B05, 0x19AF, 0xFF72), (0x1B1C, 0x1B73, 0xFF42)];
        assert_eq!(changed_vendors(&before, &after), vec![0x046D]);
        assert_eq!(changed_vendors(&after[..1], &after), vec![0x1B1C]);
        assert!(changed_vendors(&before, &before).is_empty());
    }
}
