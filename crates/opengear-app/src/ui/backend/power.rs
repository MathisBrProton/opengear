//! Battery alerts, and settings lowered while a laptop runs on battery.

use super::BackendEngine;
use crate::tray_icon::tray_notify;
use crate::ui::UserEvent;
use opengear_core::driver::{Control, Setting, Value, setting_ids};
use tao::event_loop::EventLoopProxy;
use tracing::info;

/// One change made by the battery saver: `(setting, new value, previous value)`.
pub(crate) type SaverChange = (String, Value, Value);

/// What the battery saver changes on a device, from its settings: lowest profile, 60 Hz panel,
/// keyboard backlight off. Only settings that actually change are returned.
pub(crate) fn battery_saver_changes(settings: &[Setting]) -> Vec<SaverChange> {
    let mut out = Vec::new();
    for s in settings {
        let target = match (s.id.as_str(), &s.control) {
            (setting_ids::PERFORMANCE_PROFILE, Control::Choice { options })
                if options.iter().any(|o| o.id == setting_ids::PROFILE_QUIET) =>
            {
                Value::Text(setting_ids::PROFILE_QUIET.into())
            }
            (setting_ids::DISPLAY_REFRESH_RATE, Control::Choice { options })
                if options.iter().any(|o| o.id == "60") =>
            {
                Value::Text("60".into())
            }
            (setting_ids::BACKLIGHT, Control::Toggle) => Value::Bool(false),
            _ => continue,
        };
        if s.value != target {
            out.push((s.id.clone(), target, s.value.clone()));
        }
    }
    out
}

/// Highest refresh rate offered by a `DISPLAY_REFRESH_RATE` setting (restored on AC when the
/// previous rate is unknown).
pub(crate) fn highest_refresh_rate(settings: &[Setting]) -> Option<Value> {
    settings
        .iter()
        .find(|s| s.id == setting_ids::DISPLAY_REFRESH_RATE)
        .and_then(|s| match &s.control {
            Control::Choice { options } => options
                .iter()
                .filter_map(|o| o.id.parse::<u32>().ok())
                .max()
                .map(|hz| Value::Text(hz.to_string())),
            _ => None,
        })
}

pub(crate) fn battery_alert_step(
    last: Option<u8>,
    pct: u8,
    charging: bool,
) -> (Option<u8>, Option<u8>) {
    if charging || pct > 20 {
        return (None, None);
    }
    if pct <= 5 && last != Some(5) {
        return (Some(5), Some(5));
    }
    if pct <= 15 && last.is_none() {
        return (Some(15), Some(15));
    }
    (last, None)
}

impl BackendEngine {
    pub(super) fn handle_laptop_ac_transition(&mut self, proxy: &EventLoopProxy<UserEvent>) {
        if !self.laptop_battery.present {
            return;
        }
        let ac = self.laptop_battery.ac_online;
        let Some(prev) = self.last_ac_online else {
            self.last_ac_online = Some(ac);
            return;
        };
        if prev == ac {
            return;
        }
        self.last_ac_online = Some(ac);
        if !self.config.laptop_auto_battery_saver {
            return;
        }
        if !ac {
            info!(
                "Passage sur batterie — activation du profil autonomie (60 Hz + profil silencieux)"
            );
            self.ac_saved_settings.clear();
            let plan: Vec<(String, Vec<SaverChange>)> = self
                .driver_devices
                .iter()
                .map(|d| (d.info().id, battery_saver_changes(&d.settings())))
                .filter(|(_, changes)| !changes.is_empty())
                .collect();
            for (device, changes) in plan {
                for (setting, target, previous) in changes {
                    match self.set_device_setting(&device, &setting, &target) {
                        Ok(_) => self
                            .ac_saved_settings
                            .push((device.clone(), setting, previous)),
                        Err(e) => {
                            info!("Économie batterie : {setting} inchangé sur {device} ({e})")
                        }
                    }
                }
            }
        } else {
            info!("Passage sur secteur — restauration performances & fréquence d'écran");
            let saved = std::mem::take(&mut self.ac_saved_settings);
            // Without a saved rate (started on battery), the panel goes back to its fastest rate.
            let fallback_hz: Vec<(String, Value)> = self
                .driver_devices
                .iter()
                .filter_map(|d| {
                    let id = d.info().id;
                    let has_saved = saved.iter().any(|(dev, setting, _)| {
                        dev == &id && setting == setting_ids::DISPLAY_REFRESH_RATE
                    });
                    (!has_saved)
                        .then(|| highest_refresh_rate(&d.settings()))
                        .flatten()
                        .map(|v| (id, v))
                })
                .collect();
            let restores = saved.into_iter().chain(
                fallback_hz
                    .into_iter()
                    .map(|(d, v)| (d, setting_ids::DISPLAY_REFRESH_RATE.to_string(), v)),
            );
            for (device, setting, value) in restores {
                let current = self.device_mut(&device).and_then(|d| {
                    d.settings()
                        .into_iter()
                        .find(|s| s.id == setting)
                        .map(|s| s.value)
                });
                if current.as_ref() == Some(&value) {
                    continue;
                }
                if let Err(e) = self.set_device_setting(&device, &setting, &value) {
                    info!("Retour secteur : {setting} non restauré sur {device} ({e})");
                }
            }
        }
        self.push_state_if_visible(proxy);
    }

    pub(super) fn check_battery_alerts(&mut self) {
        if !self.config.battery_alerts {
            return;
        }
        let readings: Vec<(String, String, u8, bool)> = self
            .driver_devices
            .iter()
            .filter_map(|d| {
                let st = d.status();
                let pct = st.battery_pct?;
                let info = d.info();
                Some((info.id, info.model, pct, st.charging.unwrap_or(false)))
            })
            .collect();
        for (key, name, pct, charging) in readings {
            let last = self.battery_alerted.get(&key).copied();
            let (next, notify) = battery_alert_step(last, pct, charging);
            match next {
                Some(level) => {
                    self.battery_alerted.insert(key, level);
                }
                None => {
                    self.battery_alerted.remove(&key);
                }
            }
            if let Some(level) = notify {
                let body = format!("{name} : {pct} % restants — pense à la recharger.");
                let title = if level <= 5 {
                    "Batterie presque vide"
                } else {
                    "Batterie faible"
                };
                if !tray_notify(title, &body) {
                    info!("{title} — {body}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opengear_core::driver::{ChoiceOption, Section};

    fn profile(current: &str) -> Setting {
        Setting::choice(
            setting_ids::PERFORMANCE_PROFILE,
            "Mode",
            Section::Performance,
            ["quiet", "balanced", "performance"]
                .iter()
                .map(|id| ChoiceOption::new(*id, *id))
                .collect(),
            current,
        )
    }

    fn refresh(current: &str, rates: &[&str]) -> Setting {
        Setting::choice(
            setting_ids::DISPLAY_REFRESH_RATE,
            "Hz",
            Section::Power,
            rates.iter().map(|r| ChoiceOption::new(*r, *r)).collect(),
            current,
        )
    }

    #[test]
    fn battery_saver_lowers_profile_rate_and_backlight_and_remembers_them() {
        let settings = vec![
            profile("performance"),
            refresh("144", &["60", "144"]),
            Setting::toggle(setting_ids::BACKLIGHT, "Clavier", Section::Lighting, true),
            Setting::toggle("vendor.other", "Autre", Section::General, true),
        ];
        let changes = battery_saver_changes(&settings);
        assert_eq!(
            changes,
            vec![
                (
                    setting_ids::PERFORMANCE_PROFILE.to_string(),
                    Value::Text("quiet".into()),
                    Value::Text("performance".into())
                ),
                (
                    setting_ids::DISPLAY_REFRESH_RATE.to_string(),
                    Value::Text("60".into()),
                    Value::Text("144".into())
                ),
                (
                    setting_ids::BACKLIGHT.to_string(),
                    Value::Bool(false),
                    Value::Bool(true)
                ),
            ]
        );
    }

    #[test]
    fn battery_saver_skips_settings_already_low_or_unsupported() {
        let settings = vec![
            profile("quiet"),
            refresh("120", &["120", "165"]),
            Setting::toggle(setting_ids::BACKLIGHT, "Clavier", Section::Lighting, false),
        ];
        assert!(battery_saver_changes(&settings).is_empty());
        assert_eq!(
            highest_refresh_rate(&settings),
            Some(Value::Text("165".into()))
        );
        assert_eq!(highest_refresh_rate(&[profile("quiet")]), None);
    }

    #[test]
    fn battery_alerts_fire_once_at_15_then_once_at_5() {
        let mut last = None;
        let mut fired = Vec::new();
        for pct in [40, 21, 16, 15, 14, 12, 6, 5, 4, 3] {
            let (next, notify) = battery_alert_step(last, pct, false);
            last = next;
            if let Some(level) = notify {
                fired.push((pct, level));
            }
        }
        assert_eq!(fired, vec![(15, 15), (5, 5)]);
    }

    #[test]
    fn battery_alert_starts_at_5_when_first_seen_very_low() {
        assert_eq!(battery_alert_step(None, 3, false), (Some(5), Some(5)));
        assert_eq!(battery_alert_step(Some(5), 3, false), (Some(5), None));
    }

    #[test]
    fn charging_or_recharged_rearms_alerts() {
        assert_eq!(battery_alert_step(Some(5), 4, true), (None, None));
        assert_eq!(battery_alert_step(Some(15), 25, false), (None, None));
        assert_eq!(battery_alert_step(None, 14, false), (Some(15), Some(15)));
    }
}
