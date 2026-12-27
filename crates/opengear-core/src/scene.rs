//! Scenes ("ambiances"): what the user saves from the current setup to bring back in one click.

use crate::color::{RgbEffectConfig, RgbLayer};
use crate::cooling::{FanChannelConfig, SoftwareFanRule};
use crate::driver::Value;
use crate::lighting::DeviceLightingConfig;
use crate::profile::KeyboardProfile;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A scene saved by the user. A part left out (`None` / empty) is not touched when it is applied.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Scene {
    pub name: String,
    #[serde(default)]
    pub lighting: Option<SceneLighting>,
    /// Software fan rules, keyed like [`KeyboardProfile::fan_rules`].
    #[serde(default)]
    pub fan_rules: Option<BTreeMap<String, SoftwareFanRule>>,
    #[serde(default)]
    pub live: LiveScene,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneLighting {
    pub enable_rgb: bool,
    pub rgb: RgbEffectConfig,
    #[serde(default)]
    pub rgb_layers: Vec<RgbLayer>,
    #[serde(default)]
    pub device_lighting: BTreeMap<String, DeviceLightingConfig>,
}

/// The part of a scene that lives in devices and Windows rather than in the profile.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LiveScene {
    /// Firmware fan curves, keyed by `"{device}::{header}"`.
    #[serde(default)]
    pub fan_curves: BTreeMap<String, FanChannelConfig>,
    /// Performance profile, backlight…, keyed by `"{device}::{setting}"`.
    #[serde(default)]
    pub settings: BTreeMap<String, Value>,
    /// Headset equalizer gains per device.
    #[serde(default)]
    pub equalizers: BTreeMap<String, Vec<i8>>,
    #[serde(default)]
    pub power_plan: Option<String>,
    #[serde(default)]
    pub output_volume_pct: Option<u8>,
}

impl LiveScene {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The values of `self` that are no longer in force in `now`: what to put back to undo.
    pub fn changed_since(&self, now: &Self) -> Self {
        fn diff<V: Clone + PartialEq>(
            a: &BTreeMap<String, V>,
            b: &BTreeMap<String, V>,
        ) -> BTreeMap<String, V> {
            a.iter()
                .filter(|(k, v)| b.get(*k) != Some(*v))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        }
        Self {
            fan_curves: diff(&self.fan_curves, &now.fan_curves),
            settings: diff(&self.settings, &now.settings),
            equalizers: diff(&self.equalizers, &now.equalizers),
            power_plan: self
                .power_plan
                .clone()
                .filter(|p| now.power_plan.as_ref() != Some(p)),
            output_volume_pct: self
                .output_volume_pct
                .filter(|v| now.output_volume_pct != Some(*v)),
        }
    }
}

impl SceneLighting {
    pub fn of(profile: &KeyboardProfile) -> Self {
        Self {
            enable_rgb: profile.enable_rgb,
            rgb: profile.rgb.clone(),
            rgb_layers: profile.rgb_layers.clone(),
            device_lighting: profile.device_lighting.clone(),
        }
    }

    /// Put the lighting back into `profile`. LED counts describe the hardware, not the scene:
    /// the current ones are kept, and a device the scene does not know is left alone.
    pub fn apply_to(&self, profile: &mut KeyboardProfile) {
        profile.enable_rgb = self.enable_rgb;
        profile.rgb = self.rgb.clone();
        profile.rgb_layers = self.rgb_layers.clone();
        for (id, saved) in &self.device_lighting {
            let entry = profile.device_lighting.entry(id.clone()).or_default();
            let counts = std::mem::take(&mut entry.zone_led_counts);
            *entry = saved.clone();
            if !counts.is_empty() {
                entry.zone_led_counts = counts;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::EffectKind;

    #[test]
    fn undo_only_puts_back_what_the_scene_changed() {
        let before = LiveScene {
            equalizers: [("a".into(), vec![0, 0]), ("b".into(), vec![1, 1])].into(),
            power_plan: Some("balanced".into()),
            output_volume_pct: Some(40),
            ..Default::default()
        };
        let after = LiveScene {
            equalizers: [("a".into(), vec![3, 0]), ("b".into(), vec![1, 1])].into(),
            power_plan: Some("balanced".into()),
            output_volume_pct: Some(70),
            ..Default::default()
        };
        let back = before.changed_since(&after);
        assert_eq!(back.equalizers, [("a".to_string(), vec![0i8, 0])].into());
        assert_eq!(back.power_plan, None);
        assert_eq!(back.output_volume_pct, Some(40));
        assert!(before.changed_since(&before).is_empty());
    }

    #[test]
    fn lighting_keeps_the_led_counts_of_the_hardware() {
        let mut saved_from = KeyboardProfile::default();
        saved_from.rgb.kind = EffectKind::Breathing;
        saved_from
            .device_lighting
            .entry("dev".into())
            .or_default()
            .zone_led_counts
            .insert("argb".into(), 30);
        let scene = SceneLighting::of(&saved_from);

        let mut now = KeyboardProfile::default();
        now.device_lighting
            .entry("dev".into())
            .or_default()
            .zone_led_counts
            .insert("argb".into(), 60);
        now.device_lighting
            .entry("other".into())
            .or_default()
            .enabled = false;
        scene.apply_to(&mut now);
        assert_eq!(now.rgb.kind, EffectKind::Breathing);
        assert_eq!(now.device_lighting["dev"].zone_led_counts["argb"], 60);
        assert!(!now.device_lighting["other"].enabled);
    }
}
