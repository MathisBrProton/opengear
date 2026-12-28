//! Live lighting: effects computed here and streamed to the devices.

use super::BackendEngine;
use super::player::{LiveInputs, Player, Scene};
use opengear_core::driver::Device;
use opengear_core::lighting::{
    DeviceLightingConfig, EffectRequest, Lighting, LightingOverride, frame_len,
};
use opengear_core::{AppConfig, EffectKind, Rgb};
use opengear_openrgb::server::{OpenRgbSdkServer, OpenRgbServerEvent, SdkController};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::info;

/// Who lights what. Devices with a sink have their own [`Player`]; the frames of the others are
/// computed and sent from the backend thread.
#[derive(Default)]
pub(crate) struct LiveLighting {
    inputs: Arc<LiveInputs>,
    players: HashMap<String, Player>,
    /// Devices whose sink did not open: when to try again.
    retry_at: HashMap<String, Instant>,
    /// Devices another program lights through the OpenRGB bridge: until when to leave them.
    borrowed: HashMap<String, Instant>,
    pub last_frame_at: HashMap<String, Instant>,
    pub last_frames: HashMap<String, Vec<Rgb>>,
    pub active_devices: HashSet<String>,
    /// The backend thread has frames of its own to send soon.
    pub busy: bool,
    pub thermal: bool,
}

/// How long the OpenRGB bridge keeps a device after its last frame.
const BORROWED_FOR: Duration = Duration::from_secs(2);

/// Why the lighting is off for now, whatever the profile says.
#[derive(Default)]
pub(crate) struct Blackout {
    pub lock: bool,
    pub idle: bool,
    pub applied: bool,
}

pub(crate) fn seed_and_resize_device_lighting(
    config: &mut AppConfig,
    devices: &mut [Box<dyn Device>],
) {
    let omen_sync = config.omen_sync_rgb;
    for prof in &mut config.profiles {
        for d in devices.iter_mut() {
            let id = d.info().id;
            let is_corsair = id.starts_with("corsair:");
            let is_asus = id.starts_with("asus_aura:");
            let is_omen = id.starts_with("hp_omen:");
            if d.lighting().is_none() {
                continue;
            }
            prof.device_lighting.entry(id).or_insert_with(|| {
                let mut cfg = DeviceLightingConfig::default();
                if is_corsair {
                    cfg.enabled = prof.enable_rgb;
                } else if is_asus {
                    cfg.enabled = prof.sync_asus_aura || prof.silent_loop3_thermal_rgb;
                    if prof.silent_loop3_thermal_rgb
                        && let Some(ch) = prof.silent_loop3_argb_channel
                    {
                        let mut eff = prof.rgb.clone();
                        eff.kind = EffectKind::Thermal;
                        cfg.zones.insert(
                            format!("ch_{ch}"),
                            LightingOverride::Software { effect: eff },
                        );
                    }
                    for (&ch, &count) in &prof.asus_argb_led_counts {
                        cfg.zone_led_counts
                            .insert(format!("ch_{ch}"), count.clamp(1, 120) as u16);
                    }
                } else if is_omen {
                    cfg.enabled = omen_sync;
                } else {
                    cfg.enabled = false;
                }
                cfg
            });
        }
    }

    let counts_map: HashMap<String, Vec<(String, u16)>> = config
        .active_profile_mut()
        .device_lighting
        .iter()
        .map(|(dev_id, cfg)| {
            (
                dev_id.clone(),
                cfg.zone_led_counts
                    .iter()
                    .map(|(z, &c)| (z.clone(), c))
                    .collect(),
            )
        })
        .collect();

    for d in devices.iter_mut() {
        let id = d.info().id;
        if let Some(counts) = counts_map.get(&id)
            && let Some(lighting) = d.lighting()
        {
            for (zone_id, led_count) in counts {
                let _ = lighting.resize_zone(zone_id, *led_count);
            }
        }
    }
}

pub(crate) fn apply_validated_hw_effect(
    lighting: &mut dyn Lighting,
    req: &EffectRequest,
) -> anyhow::Result<()> {
    let effects = lighting.hardware_effects();
    let def = effects
        .iter()
        .find(|e| e.id == req.effect)
        .ok_or_else(|| anyhow::anyhow!("Effet matériel inconnu : {}", req.effect))?;
    let validated = def.validate(req)?;
    lighting.apply_hardware_effect(&validated)
}

/// Releases software control and, when a hardware effect (`last_hardware` / `last_zone_hardware`)
/// was previously configured on this device, restores it in volatile RAM (`save = false`) instead
/// of leaving controllers such as ASUS Aura on their fallback mode.
pub(crate) fn release_device_lighting(
    lighting: &mut dyn Lighting,
    cfg: Option<&DeviceLightingConfig>,
) {
    if let Err(err) = lighting.release() {
        tracing::warn!(?err, "Échec release éclairage matériel");
    }
    if let Some(c) = cfg {
        if let Some(ref req) = c.last_hardware {
            let mut restore = req.clone();
            restore.save = false;
            tracing::info!(
                effect = %restore.effect,
                colors = ?restore.colors.iter().map(|c| c.to_hex()).collect::<Vec<_>>(),
                "Restauration effet matériel mémorisé (appareil)"
            );
            if let Err(err) = apply_validated_hw_effect(lighting, &restore) {
                tracing::warn!(?err, effect = %restore.effect, "Échec restauration effet matériel appareil");
            }
        }
        for (zid, req) in &c.last_zone_hardware {
            let mut restore = req.clone();
            restore.save = false;
            if restore.zone.is_none() {
                restore.zone = Some(zid.clone());
            }
            tracing::info!(
                zone = %zid,
                effect = %restore.effect,
                colors = ?restore.colors.iter().map(|c| c.to_hex()).collect::<Vec<_>>(),
                "Restauration effet matériel mémorisé (zone)"
            );
            if let Err(err) = apply_validated_hw_effect(lighting, &restore) {
                tracing::warn!(?err, zone = %zid, effect = %restore.effect, "Échec restauration effet matériel zone");
            }
        }
    }
}

pub(crate) fn thermal_rgb(temp_c: f32) -> Rgb {
    let t = temp_c.clamp(30.0, 85.0);
    if t < 48.0 {
        let f = (t - 30.0) / 18.0;
        Rgb::new(0, (208.0 + f * 25.0) as u8, (255.0 - f * 105.0) as u8)
    } else if t < 66.0 {
        let f = (t - 48.0) / 18.0;
        Rgb::new(
            (f * 255.0) as u8,
            (233.0 - f * 48.0) as u8,
            (150.0 - f * 120.0) as u8,
        )
    } else {
        let f = (t - 66.0) / 19.0;
        Rgb::new(255, (185.0 - f * 155.0) as u8, (30.0 + f * 40.0) as u8)
    }
}

impl LiveLighting {
    /// One frame of a device without a sink, when it is due.
    fn send_frame(
        &mut self,
        id: &str,
        lighting: &mut dyn Lighting,
        scene: &Scene,
        started: Instant,
    ) {
        let animated = scene.animated();
        let shown = self.last_frames.get(id);
        self.busy |= animated || shown.is_none();
        let every = match (shown, animated) {
            (None, _) => Duration::ZERO,
            (_, true) => Duration::from_millis(35),
            (_, false) => Duration::from_secs(1),
        };
        let every = every.max(Duration::from_secs(1) / u32::from(lighting.max_fps().max(1)));
        if (self.last_frame_at.get(id)).is_some_and(|at| at.elapsed() < every) {
            return;
        }
        let frame = scene.render(started.elapsed().as_secs_f64(), &self.inputs);
        let first_activation = self.active_devices.insert(id.to_string());
        if shown != Some(&frame) {
            let _ = lighting.set_frame(&frame);
            // Not remembered on the very first activation, so that one more frame confirms it:
            // some controllers drop the first one as they leave their own effect.
            if !first_activation {
                self.last_frames.insert(id.to_string(), frame);
            }
        }
        self.last_frame_at.insert(id.to_string(), Instant::now());
    }
}

impl BackendEngine {
    /// Send the current colours again to the devices without a player. A player follows every
    /// change by itself, and starts again after anything else touched its device.
    pub(crate) fn invalidate_rgb_frames(&mut self) {
        self.live.last_frame_at.clear();
        self.live.last_frames.clear();
    }

    pub(crate) fn invalidate_rgb_frame_for(&mut self, dev_id: &str) {
        self.live.last_frame_at.remove(dev_id);
        self.live.last_frames.remove(dev_id);
    }

    /// Stop streaming to the devices, before anything else touches their lights. The next
    /// [`Self::tick_lighting`] starts again where needed.
    pub(crate) fn stop_players(&mut self) {
        // Told all at once: dropping a player waits for the frame it is sending.
        let players = std::mem::take(&mut self.live.players);
        players.values().for_each(Player::close);
    }

    pub(crate) fn stop_player(&mut self, dev_id: &str) {
        self.live.players.remove(dev_id);
    }

    /// What each device lit by OpenGear shows now.
    fn scenes(&mut self) -> HashMap<String, Scene> {
        let prof = self.config.active_profile_mut().clone();
        let mut scenes = HashMap::new();
        for d in &mut self.driver_devices {
            let id = d.info().id;
            if let Some(lighting) = d.lighting()
                && let Some(cfg) = prof.device_lighting.get(&id)
                && let placement = self.config.device_placements.get(&id)
                && let Some(scene) = Scene::new(
                    &prof,
                    cfg.clone(),
                    lighting.zones(),
                    placement.copied().unwrap_or_default(),
                )
            {
                scenes.insert(id, scene);
            }
        }

        let needs = |kind| scenes.values().any(|s: &Scene| s.uses(kind));
        let typing = needs(EffectKind::ReactiveTyping);
        self.live.thermal = needs(EffectKind::Thermal);
        self.live.inputs.want(
            needs(EffectKind::Ambilight),
            needs(EffectKind::AudioVisualizer),
        );
        let mut keys = Arc::default();
        if typing {
            if !self.headless && !self.input_engine.is_running() {
                let _ = self.input_engine.start();
            }
            keys = Arc::new(self.keyboard_view().key_centers());
        }
        let thermal = self.compute_thermal_rgb();
        for scene in scenes.values_mut() {
            scene.feed(thermal, &keys);
        }
        scenes
    }

    fn compute_thermal_rgb(&self) -> Rgb {
        let sensors = self.latest_sensors();
        let temp = sensors
            .cpu_temp_c
            .or(self.last_tel.gpu.edge_temp_c)
            .or(self.last_tel.gpu.hotspot_temp_c)
            .unwrap_or(35.0 + self.last_tel.cpu_usage_pct * 0.5);
        thermal_rgb(temp)
    }

    /// Bring the lights in line with the profile: start, update or stop the players, send the
    /// frames of the devices without one, and release what OpenGear no longer lights.
    pub(crate) fn tick_lighting(&mut self) {
        let mut scenes = self.scenes();
        let now = Instant::now();
        self.live.borrowed.retain(|_, until| now < *until);
        self.live.retry_at.retain(|_, at| now < *at);
        self.live.busy = false;
        let kept = |id: &String, _: &mut Player| scenes.contains_key(id);
        self.live.players.retain(kept);

        for dev in &mut self.driver_devices {
            let info = dev.info();
            let id = info.id;
            let Some(lighting) = dev.lighting() else {
                continue;
            };
            if self.live.borrowed.contains_key(&id) {
                continue;
            }
            let Some(scene) = scenes.remove(&id) else {
                if self.live.active_devices.remove(&id) {
                    let prof = self.config.active_profile_mut();
                    release_device_lighting(lighting, prof.device_lighting.get(&id));
                }
                self.live.last_frames.remove(&id);
                continue;
            };
            if let Some(player) = self.live.players.get(&id) {
                player.play(scene);
                continue;
            }
            if self.live.retry_at.contains_key(&id) {
                continue;
            }
            let started = match lighting.open_sink() {
                Ok(None) => {
                    self.live.send_frame(&id, lighting, &scene, self.start_time);
                    continue;
                }
                Ok(Some(sink)) => Player::start(
                    info.model,
                    sink,
                    scene,
                    lighting.max_fps(),
                    self.start_time,
                    Arc::clone(&self.live.inputs),
                )
                .map_err(anyhow::Error::from),
                Err(err) => Err(err),
            };
            match started {
                Ok(player) => {
                    self.live.active_devices.insert(id.clone());
                    self.live.players.insert(id, player);
                }
                Err(err) => {
                    tracing::warn!(?err, "Éclairage de {id} non démarré");
                    self.live.retry_at.insert(id, now + Duration::from_secs(2));
                }
            }
        }
    }

    pub(crate) fn sync_openrgb_server(&mut self) {
        if self.headless || !self.config.openrgb_server_enabled {
            self.openrgb_server = None;
            self.openrgb_server_error = None;
            return;
        }
        let controllers: Vec<SdkController> = self
            .driver_devices
            .iter_mut()
            .filter_map(|d| {
                let info = d.info();
                d.lighting()
                    .map(|l| SdkController::from_device(&info, l.zones()))
            })
            .collect();
        if let Some(ref srv) = self.openrgb_server {
            srv.set_controllers(controllers);
            self.openrgb_server_error = None;
            return;
        }
        match OpenRgbSdkServer::start("127.0.0.1:6742", controllers) {
            Ok(srv) => {
                self.openrgb_server = Some(srv);
                self.openrgb_server_error = None;
            }
            Err(e) => {
                tracing::warn!("Pont OpenRGB SDK non démarré : {e:#}");
                self.openrgb_server = None;
                self.openrgb_server_error = Some(e.to_string());
            }
        }
    }

    pub(super) fn poll_openrgb_server(&mut self) {
        let Some(ref srv) = self.openrgb_server else {
            return;
        };
        let events = srv.poll_events();
        if events.is_empty() || self.suspended || self.blackout.applied {
            return;
        }
        // Keep only the latest frame per device in this tick.
        let mut latest_frames: HashMap<String, Vec<Rgb>> = HashMap::new();
        for ev in events {
            if let OpenRgbServerEvent::UpdateLeds { device_id, colors } = ev {
                latest_frames.insert(device_id, colors);
            }
        }
        for dev in &mut self.driver_devices {
            let id = dev.info().id;
            let Some(frame) = latest_frames.get(&id) else {
                continue;
            };
            self.live.players.remove(&id);
            if let Some(lighting) = dev.lighting()
                && lighting.set_frame(frame).is_ok()
            {
                self.live.active_devices.insert(id.clone());
                self.live.last_frames.remove(&id);
                let until = Instant::now() + BORROWED_FOR;
                self.live.borrowed.insert(id, until);
            }
        }
    }

    pub(crate) fn push_blackout_frame(&mut self) {
        self.stop_players();
        for dev in &mut self.driver_devices {
            if let Some(lighting) = dev.lighting() {
                let is_fast = lighting.max_fps() >= 20;
                if self.blackout.applied && !is_fast {
                    continue;
                }
                let len = frame_len(&lighting.zones());
                let _ = lighting.set_frame(&vec![Rgb::BLACK; len]);
            }
        }
        if !self.blackout.applied {
            info!("Éclairage coupé (session verrouillée ou inactivité)");
        }
        self.live.last_frames.clear();
        self.blackout.applied = true;
    }

    pub(super) fn end_blackout(&mut self) {
        let prof = self.config.active_profile_mut().clone();
        for dev in &mut self.driver_devices {
            let id = dev.info().id;
            let Some(lighting) = dev.lighting() else {
                continue;
            };
            let cfg = prof.device_lighting.get(&id);
            let enabled = cfg.is_some_and(|c| c.enabled);
            if !enabled {
                release_device_lighting(lighting, cfg);
            } else if let Some(LightingOverride::Hardware { request }) =
                cfg.and_then(|c| c.mode.as_ref())
            {
                let _ = apply_validated_hw_effect(lighting, request);
            }
        }
        self.invalidate_rgb_frames();
        self.blackout.applied = false;
        info!("Éclairage rétabli");
    }
}
