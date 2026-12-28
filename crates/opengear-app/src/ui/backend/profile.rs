//! Applying the active profile to the devices and to the keyboard hook.

use super::BackendEngine;
use super::lighting::{
    apply_validated_hw_effect, release_device_lighting, seed_and_resize_device_lighting,
};
use opengear_core::driver::{Device, DeviceKind};
use opengear_core::lighting::LightingOverride;
use opengear_core::{AppConfig, EffectKind};
use tracing::error;

pub(crate) fn migrate_legacy_profiles(config: &mut AppConfig, devices: &mut [Box<dyn Device>]) {
    let key_codes: Vec<Option<String>> = devices
        .iter_mut()
        .filter(|d| d.info().kind == DeviceKind::Keyboard)
        .find_map(|d| {
            d.lighting().map(|l| {
                l.zones()
                    .into_iter()
                    .flat_map(|z| z.leds.into_iter().map(|led| led.key_code))
                    .collect()
            })
        })
        .unwrap_or_default();
    for prof in &mut config.profiles {
        if prof.lighting_migrated {
            continue;
        }
        prof.rgb
            .migrate_per_key_codes(|idx| key_codes.get(idx).and_then(|o| o.as_deref()));
        prof.lighting_migrated = true;
    }
}

impl BackendEngine {
    pub(crate) fn sync_input_rules(&mut self) {
        let prof = self.config.active_profile_mut().clone();
        self.input_engine.update_rules(
            prof.win_lock,
            &prof.bindings,
            &prof.mouse_bindings,
            &prof.layers,
            &prof.mouse_layers,
            &prof.socd,
            prof.key_chatter_ms,
            prof.mouse_debounce_ms,
        );
    }

    pub(crate) fn profile_needs_input_engine(&mut self) -> bool {
        let p = self.config.active_profile_mut();
        let any_reactive = p.rgb.kind == EffectKind::ReactiveTyping
            || p.rgb_layers
                .iter()
                .any(|l| l.enabled && l.effect.kind == EffectKind::ReactiveTyping)
            || p.device_lighting.values().any(|cfg| {
                cfg.enabled
                    && std::iter::once(cfg.mode.as_ref())
                        .flatten()
                        .chain(cfg.zones.values())
                        .any(|ov| {
                            matches!(
                                ov,
                                LightingOverride::Software { effect }
                                if effect.kind == EffectKind::ReactiveTyping
                            )
                        })
            });
        p.socd.enabled
            || p.key_chatter_ms > 0
            || p.mouse_debounce_ms > 0
            || p.win_lock
            || !p.bindings.is_empty()
            || !p.mouse_bindings.is_empty()
            || p.layers.values().any(|m| !m.is_empty())
            || p.mouse_layers.values().any(|m| !m.is_empty())
            || any_reactive
    }

    pub(crate) fn reapply_runtime_state(&mut self) {
        self.stop_players();
        seed_and_resize_device_lighting(&mut self.config, &mut self.driver_devices);
        let prof = self.config.active_profile_mut().clone();
        self.blackout.applied = false;
        self.invalidate_rgb_frames();
        for dev in &mut self.driver_devices {
            let id = dev.info().id;
            let Some(lighting) = dev.lighting() else {
                continue;
            };
            if let Some(cfg) = prof.device_lighting.get(&id) {
                if !cfg.enabled {
                    release_device_lighting(lighting, Some(cfg));
                } else if let Some(LightingOverride::Hardware { request }) = &cfg.mode {
                    let _ = apply_validated_hw_effect(lighting, request);
                }
                for ov in cfg.zones.values() {
                    if let LightingOverride::Hardware { request } = ov {
                        let _ = apply_validated_hw_effect(lighting, request);
                    }
                }
            }
        }
        if self.profile_needs_input_engine()
            && !self.input_engine.is_running()
            && let Err(e) = self.input_engine.start()
        {
            error!("Moteur clavier non redémarré : {e}");
        }
    }

    pub(crate) fn apply_restored_config(&mut self) {
        migrate_legacy_profiles(&mut self.config, &mut self.driver_devices);
        self.sync_input_rules();
        let need_engine = self.profile_needs_input_engine();
        if need_engine && !self.input_engine.is_running() {
            let _ = self.input_engine.start();
        } else if !need_engine && self.input_engine.is_running() {
            self.input_engine.stop();
        }
        self.reapply_runtime_state();
        self.apply_profile_fan_rules();
        self.apply_profile_power_plan();
        self.persist_config();
    }

    /// Bring up the profile linked to the program in the foreground, or go back to the profile
    /// chosen by the user. Returns whether the active profile changed.
    pub(crate) fn follow_foreground_app(&mut self, exe: Option<&str>) -> bool {
        let Some(exe) = exe.filter(|e| *e != "opengear.exe") else {
            return false;
        };
        let exists = |cfg: &AppConfig, n: &str| cfg.profiles.iter().any(|p| p.name == n);
        let linked = self
            .config
            .profiles
            .iter()
            .find(|p| p.linked_apps.iter().any(|a| a.eq_ignore_ascii_case(exe)))
            .map(|p| p.name.clone());
        let target = match linked {
            Some(name) if name != self.config.active_profile => name,
            None if self.auto_switched && exists(&self.config, &self.manual_profile_name) => {
                self.manual_profile_name.clone()
            }
            _ => return false,
        };
        if !self.auto_switched {
            self.manual_profile_name = self.config.active_profile.clone();
        }
        self.auto_switched = target != self.manual_profile_name;
        self.config.active_profile = target;
        self.apply_restored_config();
        true
    }
}
