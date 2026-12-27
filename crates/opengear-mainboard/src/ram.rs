//! RAM inventory and RAM RGB through pluggable backends.
//!
//! A [`RamRgbBackend`] reaches the RGB controllers of the memory modules one way (PawnIO SMBus in
//! this crate, ASUS WMI in `opengear-asus`, the OpenRGB SDK in `opengear-openrgb`…). [`RamRgb`]
//! tries them in order and routes every later command to the backend that found each module.
//! Adding a transport = implementing the trait and registering it in the app.

pub use crate::ene::{EneRamMode, EneRamModule, RamEffect};
use anyhow::Result;
use opengear_core::Rgb;
use opengear_core::driver::{
    Connection, Device, DeviceInfo, DeviceKind, DeviceStatus, Driver, Setting, Value,
};
use opengear_core::lighting::{EffectParams, EffectRequest, HardwareEffect, Lighting, Zone};
use opengear_platform::{PawnIoAvailability, is_elevated, pawnio::pawnio_availability};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::{debug, info, warn};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhysicalDimmInfo {
    pub slot: String,
    pub manufacturer: String,
    pub part_number: String,
    pub capacity_gb: u32,
    pub speed_mts: u32,
    pub memory_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RamRgbStatus {
    pub is_admin: bool,
    /// At least one backend could reach the bus (modules found or not).
    pub bus_available: bool,
    #[serde(default)]
    pub pawnio_status: String,
    pub physical_dimms: Vec<PhysicalDimmInfo>,
    pub ene_modules: Vec<EneRamModule>,
    pub message: String,
    pub last_mode: String,
    pub last_color: String,
    pub last_speed: u8,
}

/// Result of one backend probe.
#[derive(Debug, Default)]
pub struct RamProbe {
    /// The backend could reach its bus / service.
    pub available: bool,
    pub modules: Vec<EneRamModule>,
}

/// One way of reaching RAM RGB controllers.
pub trait RamRgbBackend: Send + Sync {
    /// Short name shown to the user (`"PawnIO"`, `"ASUS WMI"`…).
    fn label(&self) -> &'static str;
    /// Whether this backend drives modules tagged `backend` (see [`EneRamModule::backend`]).
    fn handles(&self, backend: &str) -> bool;
    /// Needs administrator rights (skipped otherwise).
    fn requires_admin(&self) -> bool;
    fn probe(&self) -> RamProbe;
    /// Apply an effect; returns a short status line.
    fn apply(&self, modules: &[&EneRamModule], effect: &RamEffect) -> Result<String>;
    /// Switch modules to raw ENE modes; returns how many were updated.
    fn set_modes(&self, modules: &[(&EneRamModule, u8)]) -> Result<usize>;
    /// Stream per-LED direct RGB frames (`(module, led_colors, enter_direct_mode)`). Backends
    /// returning `Ok(None)` fall back to uniform Static updates via [`Self::apply`].
    fn apply_direct(&self, _frames: &[(&EneRamModule, &[Rgb], bool)]) -> Result<Option<usize>> {
        Ok(None)
    }
}

/// Read installed physical RAM sticks via native COM `Win32_PhysicalMemory` (no Admin required).
pub fn read_physical_dimms() -> Vec<PhysicalDimmInfo> {
    #[cfg(windows)]
    {
        let Ok(conn) = opengear_platform::wmi::WmiConn::connect(r"root\cimv2") else {
            return Vec::new();
        };
        let Ok(rows) = conn.query(
            "SELECT DeviceLocator, Manufacturer, PartNumber, Capacity, ConfiguredClockSpeed, SMBIOSMemoryType FROM Win32_PhysicalMemory",
        ) else {
            return Vec::new();
        };
        let text = |row: &std::collections::BTreeMap<String, opengear_platform::wmi::WmiVal>,
                    key: &str| {
            row.get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string()
        };
        rows.iter()
            .enumerate()
            .map(|(idx, row)| {
                let raw_slot = text(row, "DeviceLocator");
                let slot = if raw_slot.is_empty() || raw_slot == "DIMM 1" {
                    format!("DIMM #{}", idx + 1)
                } else {
                    raw_slot
                };
                let cap_bytes = row.get("Capacity").and_then(|v| v.as_u64()).unwrap_or(0);
                let memory_type = match row
                    .get("SMBIOSMemoryType")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                {
                    26 => "DDR4".to_string(),
                    34 => "DDR5".to_string(),
                    other => format!("Type-{other}"),
                };
                PhysicalDimmInfo {
                    slot,
                    manufacturer: text(row, "Manufacturer"),
                    part_number: text(row, "PartNumber"),
                    capacity_gb: ((cap_bytes as f64) / (1024.0 * 1024.0 * 1024.0)).round() as u32,
                    speed_mts: row
                        .get("ConfiguredClockSpeed")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as u32,
                    memory_type,
                }
            })
            .collect()
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// RAM RGB front-end over an ordered list of backends.
pub struct RamRgb {
    backends: Vec<Box<dyn RamRgbBackend>>,
}

fn describe(modules: &[EneRamModule]) -> String {
    modules
        .iter()
        .map(|m| {
            format!(
                "0x{:02X} {} [{} LEDs, {}]",
                m.address_7bit, m.firmware, m.led_count, m.backend
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl RamRgb {
    /// Backends are tried in this order; the first one that finds modules wins the probe.
    pub fn new(backends: Vec<Box<dyn RamRgbBackend>>) -> Self {
        Self { backends }
    }

    /// Probe available backends and physical SMBIOS DIMMs; when multiple physical DIMMs are
    /// present and the first responding backend sees fewer modules, later backends are also
    /// checked so an incomplete backend cannot hide the remaining DIMMs.
    pub fn probe(&self) -> RamRgbStatus {
        self.probe_with_dimms(read_physical_dimms())
    }

    fn probe_with_dimms(&self, physical_dimms: Vec<PhysicalDimmInfo>) -> RamRgbStatus {
        let admin = is_elevated();
        let pio = pawnio_availability();
        let mut status = RamRgbStatus {
            is_admin: admin,
            bus_available: false,
            pawnio_status: match pio {
                PawnIoAvailability::Ready => "ready",
                PawnIoAvailability::NeedsAdmin => "needs_admin",
                PawnIoAvailability::NotInstalled => "not_installed",
            }
            .to_string(),
            physical_dimms,
            ene_modules: Vec::new(),
            message: String::new(),
            last_mode: "Static".into(),
            last_color: "#00D2FF".into(),
            last_speed: 2,
        };
        let mut unavailable = Vec::new();
        let mut best: Option<(&'static str, RamProbe)> = None;
        let expected_dimms = status.physical_dimms.len();
        for backend in self
            .backends
            .iter()
            .filter(|b| admin || !b.requires_admin())
        {
            let probe = backend.probe();
            status.bus_available |= probe.available;
            info!(
                backend = backend.label(),
                available = probe.available,
                modules = probe.modules.len(),
                physical_dimms = expected_dimms,
                "Sonde RAM RGB"
            );
            if !probe.available {
                unavailable.push(backend.label());
            }
            if !probe.modules.is_empty() {
                let replace = best
                    .as_ref()
                    .is_none_or(|(_, cur)| probe.modules.len() > cur.modules.len());
                if replace {
                    best = Some((backend.label(), probe));
                }
                let enough = if expected_dimms > 0 {
                    best.as_ref()
                        .is_some_and(|(_, b)| b.modules.len() >= expected_dimms)
                } else {
                    true
                };
                if enough {
                    break;
                }
            }
        }
        if let Some((label, best_probe)) = best {
            for m in &best_probe.modules {
                info!(
                    backend = %m.backend,
                    addr = format_args!("0x{:02X}", m.address_7bit),
                    bus_arg = m.bus_arg,
                    fw = %m.firmware,
                    is_v2 = m.is_v2,
                    leds = m.led_count,
                    mode = m.current_mode,
                    "Barrette ENE détectée"
                );
            }
            if expected_dimms > best_probe.modules.len() {
                warn!(
                    detected_ene = best_probe.modules.len(),
                    physical_dimms = expected_dimms,
                    backend = label,
                    "Moins de contrôleurs ENE détectés que de barrettes RAM physiques"
                );
            }
            status.message = format!(
                "{} barrette(s) DDR RGB détectée(s) via {} ({}).",
                best_probe.modules.len(),
                label,
                describe(&best_probe.modules)
            );
            status.ene_modules = best_probe.modules;
            return status;
        }
        status.message = if !admin && pio == PawnIoAvailability::NeedsAdmin {
            "Pilote PawnIO détecté : relance OpenGear en administrateur pour piloter le RGB de ta RAM et lire la température CPU en natif.".into()
        } else if !admin {
            "Lance OpenGear en administrateur avec le pilote PawnIO pour piloter le RGB de la RAM, ou lance OpenRGB (serveur SDK, port 6742) sans droits admin.".into()
        } else if unavailable.is_empty() {
            "Aucun contrôleur RGB de RAM n'a répondu.".into()
        } else {
            format!(
                "Aucun contrôleur RGB de RAM n'a répondu (indisponible : {}).",
                unavailable.join(", ")
            )
        };
        warn!(status = %status.message, "Aucun contrôleur RAM RGB trouvé");
        status
    }

    fn backend_for(&self, tag: &str) -> Option<&dyn RamRgbBackend> {
        self.backends
            .iter()
            .find(|b| b.handles(tag))
            .map(|b| b.as_ref())
    }

    fn check_rights(&self, backend: &dyn RamRgbBackend) -> Result<()> {
        if backend.requires_admin() && !is_elevated() {
            anyhow::bail!(
                "Relance OpenGear en administrateur pour piloter la RAM via {}.",
                backend.label()
            );
        }
        Ok(())
    }

    /// Apply `effect` to every module (or only the one at `target_addr_7bit`).
    pub fn apply(
        &self,
        modules: &[EneRamModule],
        target_addr_7bit: Option<u8>,
        effect: &RamEffect,
    ) -> Result<String> {
        let targets: Vec<&EneRamModule> = modules
            .iter()
            .filter(|m| target_addr_7bit.is_none_or(|a| a == m.address_7bit))
            .collect();
        if targets.is_empty() {
            anyhow::bail!(
                "Aucune barrette RGB détectée à piloter (clique d'abord sur Scanner la RAM)."
            );
        }
        let mut results = Vec::new();
        for (backend, group) in self.group(&targets)? {
            self.check_rights(backend)?;
            debug!(
                backend = backend.label(),
                count = group.len(),
                addrs = ?group
                    .iter()
                    .map(|m| format!("0x{:02X}", m.address_7bit))
                    .collect::<Vec<_>>(),
                mode = ?effect.mode,
                color = %effect.color.to_hex(),
                save_eeprom = effect.save_eeprom,
                "Envoi effet RAM RGB"
            );
            let res = backend.apply(&group, effect).inspect_err(|err| {
                warn!(
                    backend = backend.label(),
                    save_eeprom = effect.save_eeprom,
                    ?err,
                    "Échec application effet RAM RGB"
                );
            })?;
            results.push(res);
        }
        Ok(results.join(" + "))
    }

    /// Switch modules to raw modes (lights off / restore); returns how many were updated.
    pub fn set_modes(&self, modes: &[(&EneRamModule, u8)]) -> Result<usize> {
        let mut applied = 0;
        for backend in &self.backends {
            let mine: Vec<(&EneRamModule, u8)> = modes
                .iter()
                .filter(|(m, _)| backend.handles(&m.backend))
                .copied()
                .collect();
            if mine.is_empty() {
                continue;
            }
            self.check_rights(backend.as_ref())?;
            applied += backend.set_modes(&mine)?;
        }
        Ok(applied)
    }

    /// Stream per-LED direct RGB frames; returns `Ok(Some(n))` when every backend supports direct mode.
    pub fn apply_direct(&self, frames: &[(&EneRamModule, &[Rgb], bool)]) -> Result<Option<usize>> {
        if frames.is_empty() {
            return Ok(Some(0));
        }
        let mut total = 0usize;
        for backend in &self.backends {
            let mine: Vec<(&EneRamModule, &[Rgb], bool)> = frames
                .iter()
                .filter(|(m, _, _)| backend.handles(&m.backend))
                .copied()
                .collect();
            if mine.is_empty() {
                continue;
            }
            self.check_rights(backend.as_ref())?;
            let Some(n) = backend.apply_direct(&mine)? else {
                return Ok(None);
            };
            total += n;
        }
        Ok(Some(total))
    }

    /// Group targets by owning backend, in backend order.
    fn group<'a>(
        &self,
        targets: &[&'a EneRamModule],
    ) -> Result<Vec<(&dyn RamRgbBackend, Vec<&'a EneRamModule>)>> {
        if let Some(orphan) = targets
            .iter()
            .find(|m| self.backend_for(&m.backend).is_none())
        {
            anyhow::bail!(
                "Aucun pilote pour la barrette gérée par « {} »",
                orphan.backend
            );
        }
        Ok(self
            .backends
            .iter()
            .filter_map(|b| {
                let mine: Vec<&EneRamModule> = targets
                    .iter()
                    .copied()
                    .filter(|m| b.handles(&m.backend))
                    .collect();
                (!mine.is_empty()).then_some((b.as_ref(), mine))
            })
            .collect())
    }
}

/// Driver exposing discovered ENE RGB RAM sticks as a single lighting device.
pub struct RamRgbDriver {
    ram: Arc<RamRgb>,
}

impl RamRgbDriver {
    pub fn new(ram: RamRgb) -> Self {
        Self { ram: Arc::new(ram) }
    }
}

impl Driver for RamRgbDriver {
    fn name(&self) -> &'static str {
        "ram_rgb"
    }

    fn usb_vendor_ids(&self) -> &'static [u16] {
        &[]
    }

    fn discover(&self) -> Vec<Box<dyn Device>> {
        let status = self.ram.probe();
        if status.ene_modules.is_empty() {
            return Vec::new();
        }
        vec![Box::new(RamRgbDevice::new(Arc::clone(&self.ram), status))]
    }
}

/// Discovered ENE DRAM RGB modules acting as a unified `Device` + `Lighting` target.
pub struct RamRgbDevice {
    ram: Arc<RamRgb>,
    pub status: RamRgbStatus,
    last_frames: Vec<Vec<Rgb>>,
    direct_active: Vec<bool>,
}

impl RamRgbDevice {
    pub fn new(ram: Arc<RamRgb>, status: RamRgbStatus) -> Self {
        let count = status.ene_modules.len();
        Self {
            ram,
            status,
            last_frames: vec![Vec::new(); count],
            direct_active: vec![false; count],
        }
    }

    #[cfg(test)]
    pub(crate) fn from_test_modules(ram: Arc<RamRgb>, modules: Vec<EneRamModule>) -> Self {
        let status = RamRgbStatus {
            is_admin: true,
            bus_available: true,
            pawnio_status: String::new(),
            physical_dimms: Vec::new(),
            ene_modules: modules,
            message: String::new(),
            last_mode: "Static".into(),
            last_color: "#00D2FF".into(),
            last_speed: 2,
        };
        Self::new(ram, status)
    }

    pub fn modules(&self) -> &[EneRamModule] {
        &self.status.ene_modules
    }
}

fn parse_dimm_zone_addr(zone_id: &str) -> Option<u8> {
    let hex = zone_id.strip_prefix("dimm_")?;
    u8::from_str_radix(hex, 16).ok()
}

impl Device for RamRgbDevice {
    fn info(&self) -> DeviceInfo {
        let backends: Vec<&str> = self
            .status
            .ene_modules
            .iter()
            .map(|m| m.backend.as_str())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        DeviceInfo {
            id: "mainboard:ram".into(),
            vendor: if backends.is_empty() {
                "SMBus".into()
            } else {
                backends.join(" / ")
            },
            model: format!(
                "Mémoire RAM RGB ({} barrettes)",
                self.status.ene_modules.len()
            ),
            kind: DeviceKind::Memory,
            connection: Connection::Internal,
            firmware: self.status.ene_modules.first().map(|m| m.firmware.clone()),
        }
    }

    fn status(&self) -> DeviceStatus {
        DeviceStatus::default()
    }

    fn settings(&self) -> Vec<Setting> {
        Vec::new()
    }

    fn lighting(&mut self) -> Option<&mut dyn Lighting> {
        (!self.status.ene_modules.is_empty()).then_some(self as &mut dyn Lighting)
    }

    fn apply_setting(&mut self, id: &str, _value: &Value) -> Result<()> {
        anyhow::bail!("Réglage RAM RGB inconnu : {id}")
    }
}

impl Lighting for RamRgbDevice {
    fn zones(&self) -> Vec<Zone> {
        self.status
            .ene_modules
            .iter()
            .map(|m| {
                let count = (m.led_count as usize).max(1);
                Zone::linear(
                    &format!("dimm_{:02x}", m.address_7bit),
                    &format!("Barrette 0x{:02X} ({})", m.address_7bit, m.backend),
                    count,
                    0.5,
                )
            })
            .collect()
    }

    fn max_fps(&self) -> u8 {
        // SMBus host transfers are relatively slow (~ms per register write).
        2
    }

    fn hardware_effects(&self) -> Vec<HardwareEffect> {
        let zone_ids: Vec<String> = self
            .status
            .ene_modules
            .iter()
            .map(|m| format!("dimm_{:02x}", m.address_7bit))
            .collect();
        EneRamMode::ALL
            .iter()
            .map(|&mode| HardwareEffect {
                id: mode.id().into(),
                label: mode.label().into(),
                params: EffectParams {
                    colors: if mode.uses_color() { (1, 1) } else { (0, 0) },
                    speed: (!matches!(mode, EneRamMode::Static | EneRamMode::Off))
                        .then_some((0, 4)),
                    brightness: None,
                    direction: true,
                    savable: true,
                },
                zones: zone_ids.clone(),
            })
            .collect()
    }

    fn set_frame(&mut self, colors: &[Rgb]) -> Result<()> {
        let mut slices: Vec<(usize, &[Rgb])> = Vec::with_capacity(self.status.ene_modules.len());
        let mut offset = 0usize;
        for idx in 0..self.status.ene_modules.len() {
            let count = (self.status.ene_modules[idx].led_count as usize).max(1);
            let end = (offset + count).min(colors.len());
            let slice = &colors[offset..end];
            offset = end;
            if slice.is_empty() {
                continue;
            }
            if self
                .last_frames
                .get(idx)
                .is_some_and(|prev| prev.as_slice() == slice)
            {
                continue;
            }
            slices.push((idx, slice));
        }
        if slices.is_empty() {
            return Ok(());
        }

        let direct_req: Vec<(&EneRamModule, &[Rgb], bool)> = slices
            .iter()
            .map(|&(idx, slice)| {
                let m = &self.status.ene_modules[idx];
                let enter = !self.direct_active.get(idx).copied().unwrap_or(false);
                (m, slice, enter)
            })
            .collect();
        match self.ram.apply_direct(&direct_req) {
            // A skipped stick (fingerprint lost, port busy) did not get the frame: report it and
            // keep nothing cached, so the next frame (identical or not) is sent again.
            Ok(Some(n)) if n < direct_req.len() => {
                let err = anyhow::anyhow!(
                    "Trame RAM RGB incomplète : {n}/{} barrette(s) mise(s) à jour",
                    direct_req.len()
                );
                warn!(?err, "Échec trame Direct per-LED RAM RGB");
                return Err(err);
            }
            Ok(Some(_)) => {
                for (idx, slice) in slices {
                    if let Some(prev) = self.last_frames.get_mut(idx) {
                        prev.clear();
                        prev.extend_from_slice(slice);
                    }
                    if let Some(d) = self.direct_active.get_mut(idx) {
                        *d = true;
                    }
                }
                return Ok(());
            }
            Ok(None) => {}
            Err(err) => {
                warn!(?err, "Échec trame Direct per-LED RAM RGB");
                return Err(err);
            }
        }

        for (idx, slice) in slices {
            let color = slice[slice.len() / 2];
            if self
                .last_frames
                .get(idx)
                .is_some_and(|prev| prev.len() == 1 && prev[0] == color)
            {
                continue;
            }
            let addr = self.status.ene_modules[idx].address_7bit;
            let eff = RamEffect {
                mode: EneRamMode::Static,
                color,
                speed: 2,
                reverse: false,
                save_eeprom: false,
            };
            if let Err(err) = self.ram.apply(&self.status.ene_modules, Some(addr), &eff) {
                warn!(
                    addr = format_args!("0x{addr:02X}"),
                    ?err,
                    "Échec trame Direct RAM RGB"
                );
                return Err(err);
            }
            if let Some(prev) = self.last_frames.get_mut(idx) {
                prev.clear();
                prev.push(color);
            }
        }
        Ok(())
    }

    fn apply_hardware_effect(&mut self, req: &EffectRequest) -> Result<()> {
        let mode = EneRamMode::from_str_id(&req.effect);
        // Hardware register: 0 = fastest .. 4 = slowest; EffectParams UI: 0 = slowest .. 4 = fastest.
        let wire_speed = 4u8.saturating_sub(req.speed.unwrap_or(2).min(4));
        let color = req.colors.first().copied().unwrap_or(Rgb::CYAN);
        let target_addr = req.zone.as_deref().and_then(parse_dimm_zone_addr);
        info!(
            mode = ?mode,
            color = %color.to_hex(),
            speed = wire_speed,
            reverse = req.reverse,
            save_eeprom = req.save,
            target_addr = ?target_addr.map(|a| format!("0x{a:02X}")),
            modules = self.status.ene_modules.len(),
            "Application effet matériel RAM RGB"
        );
        let effect = RamEffect {
            mode,
            color,
            speed: wire_speed,
            reverse: req.reverse,
            save_eeprom: req.save,
        };
        let summary = self
            .ram
            .apply(&self.status.ene_modules, target_addr, &effect)?;
        info!(summary = %summary, "Effet matériel RAM RGB appliqué");
        self.status.last_mode = mode.id().to_string();
        self.status.last_color = color.to_hex();
        self.status.last_speed = wire_speed;
        for m in &mut self.status.ene_modules {
            if target_addr.is_none_or(|a| a == m.address_7bit) {
                m.current_mode = mode as u8;
            }
        }
        self.direct_active.fill(false);
        self.last_frames.iter_mut().for_each(Vec::clear);
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        let pairs: Vec<(&EneRamModule, u8)> = self
            .status
            .ene_modules
            .iter()
            .map(|m| (m, m.current_mode))
            .collect();
        if !pairs.is_empty() {
            match self.ram.set_modes(&pairs) {
                Ok(n) => info!(restored = n, total = pairs.len(), "Contrôle RAM RGB libéré"),
                Err(err) => warn!(?err, "Échec restauration modes RAM RGB à la libération"),
            }
        }
        self.direct_active.fill(false);
        self.last_frames.iter_mut().for_each(Vec::clear);
        Ok(())
    }
}

/// ENE modules on the motherboard SMBus through PawnIO (AMD PIIX4 / Intel I801).
pub struct PawnIoRamBackend;

/// The ENE scan / apply logic of the SMBus RAM backend, over any `SmbusHost`.
/// Compiled where something drives it: PawnIO (Windows) and the lab.
#[cfg(any(windows, test, feature = "sim"))]
pub(crate) mod smbus_backend {
    use super::*;
    use crate::ene;
    use crate::smbus::SmbusController;
    use anyhow::Context;

    /// What the SMBus RAM backend needs from the machine: the cross-application SMBus mutex, the
    /// installed stick count and the host controllers with their ports. Production is
    /// `pawnio_backend::PawnIoHost`; the lab (`crate::sim`) plugs a simulated bus in here so the
    /// scan / apply logic below runs unchanged against it.
    pub(crate) trait SmbusHost {
        type Bus: crate::smbus::SmbusBus;
        type Lock;
        /// Hold the SMBus mutex; `None` when another program keeps it.
        fn lock(&self) -> Option<Self::Lock>;
        /// Installed sticks (`Win32_PhysicalMemory`), 0 when unknown.
        fn installed_dimms(&self) -> usize;
        fn open(&self, controller: SmbusController) -> Result<Self::Bus>;
        /// Ports to scan on this controller.
        fn ports(&self, bus: &Self::Bus) -> Vec<u16>;
        fn select_port(&self, bus: &Self::Bus, port: u16) -> Result<()>;
    }

    /// Pauses before asking again the sticks that did not answer.
    const RESCAN_SETTLE_MS: [u64; 4] = [40, 100, 200, 400];

    /// Whether a port scan probably missed ENE sticks because of transient SMBus contention.
    /// `installed` is the stick count reported by `Win32_PhysicalMemory` (0 when unknown): rescan
    /// while fewer ENE controllers than installed sticks answered. Unknown count: rescan a lone hit
    /// (RGB kits come in pairs). Nothing found on a port: it has no ENE stick, don't slow it down.
    pub(super) fn should_rescan_port(found: usize, installed: usize) -> bool {
        match installed {
            0 => found == 1,
            n => found > 0 && found < n,
        }
    }

    /// Merge ENE modules discovered across multiple SMBus ports without duplicating mirrored
    /// addresses (keeping the first port that saw each `address_7bit`).
    pub(super) fn merge_port_modules(out: &mut Vec<EneRamModule>, port_modules: Vec<EneRamModule>) {
        for m in port_modules {
            if !out
                .iter()
                .any(|existing| existing.address_7bit == m.address_7bit)
            {
                out.push(m);
            }
        }
    }

    pub(crate) fn probe<H: SmbusHost>(host: &H) -> RamProbe {
        let Some(_lock) = host.lock() else {
            warn!("Mutex SMBus occupé : impossible de sonder la RAM via PawnIO");
            return RamProbe::default();
        };
        let mut available = false;
        let installed = host.installed_dimms();
        for controller in [SmbusController::Piix4, SmbusController::I801] {
            let bus = match host.open(controller) {
                Ok(b) => b,
                Err(err) => {
                    debug!(
                        controller = controller.label(),
                        ?err,
                        "Contrôleur SMBus PawnIO absent"
                    );
                    continue;
                }
            };
            available = true;
            let mut found = Vec::new();
            for port in host.ports(&bus) {
                if let Err(err) = host.select_port(&bus, port) {
                    debug!(
                        controller = controller.label(),
                        port,
                        ?err,
                        "Sélection port SMBus échouée"
                    );
                    continue;
                }
                ene::remap_from_0x77(&bus);
                let mut modules = ene::scan(&bus, ene::ENE_RAM_ADDRESSES, port, controller.tag());
                // If an ENE stick was missed due to transient SMBus contention on boot/resume,
                // retry the remaining addresses after growing settle windows (one of 40 ms was
                // not always enough on real hardware). The SMBus mutex stays held on purpose:
                // releasing it would let another program change the selected port and add the
                // very contention we are waiting out.
                for settle_ms in RESCAN_SETTLE_MS {
                    if !should_rescan_port(modules.len(), installed) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(settle_ms));
                    let remaining: Vec<u8> = ene::ENE_RAM_ADDRESSES
                        .iter()
                        .copied()
                        .filter(|&a| !modules.iter().any(|m| m.address_7bit == a))
                        .collect();
                    let extra = ene::scan(&bus, &remaining, port, controller.tag());
                    merge_port_modules(&mut modules, extra);
                }
                if !modules.is_empty() {
                    info!(
                        controller = controller.label(),
                        port,
                        count = modules.len(),
                        "Modules ENE trouvés sur le port SMBus"
                    );
                    merge_port_modules(&mut found, modules);
                }
            }
            if !found.is_empty() {
                return RamProbe {
                    available,
                    modules: found,
                };
            }
        }
        RamProbe {
            available,
            modules: Vec::new(),
        }
    }

    /// Run `f` on each module's controller/port, under the SMBus lock.
    fn for_each_module<H: SmbusHost, T>(
        host: &H,
        modules: &[T],
        module_of: impl Fn(&T) -> &EneRamModule,
        mut f: impl FnMut(&H::Bus, &T) -> Result<bool>,
    ) -> Result<(usize, Vec<String>, Vec<SmbusController>)> {
        let _lock = host
            .lock()
            .context("Bus SMBus occupé par un autre logiciel")?;
        let mut applied = 0;
        let mut skipped = Vec::new();
        let mut used = Vec::new();
        for controller in [SmbusController::Piix4, SmbusController::I801] {
            let mine: Vec<&T> = modules
                .iter()
                .filter(|t| SmbusController::from_tag(&module_of(t).backend) == Some(controller))
                .collect();
            if mine.is_empty() {
                continue;
            }
            let bus = host.open(controller)?;
            used.push(controller);
            for t in mine {
                let m = module_of(t);
                if host.select_port(&bus, m.bus_arg).is_err() {
                    skipped.push(format!(
                        "0x{:02X} (port {} inaccessible)",
                        m.address_7bit, m.bus_arg
                    ));
                    continue;
                }
                if f(&bus, t)? {
                    applied += 1;
                } else {
                    skipped.push(format!("0x{:02X} (empreinte ENE absente)", m.address_7bit));
                }
            }
        }
        Ok((applied, skipped, used))
    }

    pub(crate) fn apply<H: SmbusHost>(
        host: &H,
        modules: &[&EneRamModule],
        effect: &RamEffect,
    ) -> Result<String> {
        let _lock = host
            .lock()
            .context("Bus SMBus occupé par un autre logiciel")?;
        let mut applied = 0usize;
        let mut used = Vec::new();
        for controller in [SmbusController::Piix4, SmbusController::I801] {
            let mine: Vec<&EneRamModule> = modules
                .iter()
                .copied()
                .filter(|m| SmbusController::from_tag(&m.backend) == Some(controller))
                .collect();
            if mine.is_empty() {
                continue;
            }
            let bus = host.open(controller)?;
            used.push(controller);
            let mut ports: Vec<u16> = mine.iter().map(|m| m.bus_arg).collect();
            ports.sort_unstable();
            ports.dedup();
            for port in ports {
                let on_port: Vec<&EneRamModule> =
                    mine.iter().copied().filter(|m| m.bus_arg == port).collect();
                if let Err(err) = host.select_port(&bus, port) {
                    warn!(
                        controller = controller.label(),
                        port,
                        ?err,
                        "Sélection port SMBus impossible lors de l'écriture RAM"
                    );
                    continue;
                }
                applied += ene::apply_all(&bus, &on_port, effect)?;
            }
        }
        anyhow::ensure!(
            applied > 0 && applied == modules.len(),
            "Écriture RAM RGB incomplète : {applied}/{} barrette(s) vérifiée(s)",
            modules.len()
        );
        Ok(format!(
            "OK PawnIO {} ({applied} DIMM{})",
            used.iter()
                .map(|c| c.label())
                .collect::<Vec<_>>()
                .join(" + "),
            if effect.save_eeprom {
                ", EEPROM sauvée"
            } else {
                ""
            }
        ))
    }

    pub(crate) fn set_modes<H: SmbusHost>(
        host: &H,
        modes: &[(&EneRamModule, u8)],
    ) -> Result<usize> {
        let (applied, _, _) = for_each_module(
            host,
            modes,
            |t| t.0,
            |bus, (m, mode)| ene::set_mode(bus, m, *mode),
        )?;
        Ok(applied)
    }

    pub(crate) fn apply_direct<H: SmbusHost>(
        host: &H,
        frames: &[(&EneRamModule, &[Rgb], bool)],
    ) -> Result<usize> {
        let (applied, _, _) = for_each_module(
            host,
            frames,
            |t| t.0,
            |bus, (m, cols, enter)| ene::apply_direct(bus, m, cols, *enter),
        )?;
        Ok(applied)
    }
}

#[cfg(windows)]
mod pawnio_backend {
    use super::smbus_backend::{self, SmbusHost};
    use super::*;
    use crate::smbus::{PawnIoSmbus, SmbusController, lock_smbus};
    use opengear_platform::named_mutex::NamedMutexGuard;

    /// The real machine: PawnIO SMBus modules and the cross-application mutex.
    pub(super) struct PawnIoHost;

    impl SmbusHost for PawnIoHost {
        type Bus = PawnIoSmbus;
        type Lock = NamedMutexGuard;

        fn lock(&self) -> Option<NamedMutexGuard> {
            lock_smbus()
        }

        fn installed_dimms(&self) -> usize {
            read_physical_dimms().len()
        }

        fn open(&self, controller: SmbusController) -> Result<PawnIoSmbus> {
            PawnIoSmbus::open(controller)
        }

        fn ports(&self, bus: &PawnIoSmbus) -> Vec<u16> {
            bus.ports().to_vec()
        }

        fn select_port(&self, bus: &PawnIoSmbus, port: u16) -> Result<()> {
            bus.select_port(port)
        }
    }

    pub(super) fn probe() -> RamProbe {
        if pawnio_availability() != PawnIoAvailability::Ready {
            debug!("PawnIO indisponible pour la sonde RAM SMBus");
            return RamProbe::default();
        }
        smbus_backend::probe(&PawnIoHost)
    }
}

impl RamRgbBackend for PawnIoRamBackend {
    fn label(&self) -> &'static str {
        "PawnIO"
    }

    fn handles(&self, backend: &str) -> bool {
        backend.starts_with("pawnio_")
    }

    fn requires_admin(&self) -> bool {
        true
    }

    fn probe(&self) -> RamProbe {
        #[cfg(windows)]
        {
            pawnio_backend::probe()
        }
        #[cfg(not(windows))]
        RamProbe::default()
    }

    fn apply(&self, modules: &[&EneRamModule], effect: &RamEffect) -> Result<String> {
        #[cfg(windows)]
        {
            smbus_backend::apply(&pawnio_backend::PawnIoHost, modules, effect)
        }
        #[cfg(not(windows))]
        {
            let _ = (modules, effect);
            anyhow::bail!("Non supporté hors Windows")
        }
    }

    fn set_modes(&self, modules: &[(&EneRamModule, u8)]) -> Result<usize> {
        #[cfg(windows)]
        {
            smbus_backend::set_modes(&pawnio_backend::PawnIoHost, modules)
        }
        #[cfg(not(windows))]
        {
            let _ = modules;
            anyhow::bail!("Non supporté hors Windows")
        }
    }

    fn apply_direct(&self, frames: &[(&EneRamModule, &[Rgb], bool)]) -> Result<Option<usize>> {
        #[cfg(windows)]
        {
            Ok(Some(smbus_backend::apply_direct(
                &pawnio_backend::PawnIoHost,
                frames,
            )?))
        }
        #[cfg(not(windows))]
        {
            let _ = frames;
            anyhow::bail!("Non supporté hors Windows")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::smbus_backend::{merge_port_modules, should_rescan_port};
    use super::*;
    use opengear_core::Rgb;
    use std::sync::Mutex;

    struct FakeBackend {
        tag: &'static str,
        admin: bool,
        modules: Vec<EneRamModule>,
        calls: Mutex<Vec<String>>,
    }

    fn module(addr: u8, backend: &str) -> EneRamModule {
        EneRamModule {
            address_7bit: addr,
            bus_arg: 0,
            firmware: "AUDA0".into(),
            is_v2: true,
            led_count: 8,
            current_mode: 1,
            backend: backend.into(),
        }
    }

    impl RamRgbBackend for FakeBackend {
        fn label(&self) -> &'static str {
            self.tag
        }
        fn handles(&self, backend: &str) -> bool {
            backend == self.tag
        }
        fn requires_admin(&self) -> bool {
            self.admin
        }
        fn probe(&self) -> RamProbe {
            RamProbe {
                available: true,
                modules: self.modules.clone(),
            }
        }
        fn apply(&self, modules: &[&EneRamModule], _: &RamEffect) -> Result<String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("apply:{}", modules.len()));
            Ok(self.tag.to_string())
        }
        fn set_modes(&self, modules: &[(&EneRamModule, u8)]) -> Result<usize> {
            Ok(modules.len())
        }
    }

    fn fake(tag: &'static str, admin: bool, modules: Vec<EneRamModule>) -> Box<dyn RamRgbBackend> {
        Box::new(FakeBackend {
            tag,
            admin,
            modules,
            calls: Mutex::new(Vec::new()),
        })
    }

    #[test]
    fn commands_are_routed_to_the_backend_that_found_each_module() {
        let ram = RamRgb::new(vec![
            fake("a", false, vec![]),
            fake("b", false, vec![module(0x71, "b")]),
        ]);
        let effect = RamEffect {
            mode: EneRamMode::Static,
            color: Rgb::new(1, 2, 3),
            speed: 2,
            reverse: false,
            save_eeprom: false,
        };
        let modules = vec![module(0x70, "a"), module(0x71, "b"), module(0x72, "b")];
        assert_eq!(ram.apply(&modules, None, &effect).unwrap(), "a + b");
        assert_eq!(ram.apply(&modules, Some(0x72), &effect).unwrap(), "b");
        let pairs: Vec<(&EneRamModule, u8)> = modules.iter().map(|m| (m, 0)).collect();
        assert_eq!(ram.set_modes(&pairs).unwrap(), 3);
        assert!(ram.apply(&[module(0x70, "zzz")], None, &effect).is_err());
        assert!(ram.apply(&[], None, &effect).is_err());
    }

    #[test]
    fn first_backend_with_modules_wins_the_probe() {
        let ram = RamRgb::new(vec![
            fake("a", false, vec![]),
            fake("b", false, vec![module(0x71, "b")]),
            fake("c", false, vec![module(0x72, "c")]),
        ]);
        let st = ram.probe();
        assert_eq!(st.ene_modules.len(), 1);
        assert_eq!(st.ene_modules[0].backend, "b");
        assert!(st.bus_available);
        assert!(st.message.contains("via b"));
    }

    #[test]
    fn ram_device_lighting_writes_exact_historical_smbus_registers() {
        use std::sync::Mutex as StdMutex;
        struct SharedBus(StdMutex<crate::ene::tests::FakeEneBus>);
        impl crate::smbus::SmbusBus for SharedBus {
            fn read_byte_data(&self, addr7: u8, cmd: u8) -> Option<u8> {
                self.0.lock().unwrap().read_byte_data(addr7, cmd)
            }
            fn write_byte_data(&self, addr7: u8, cmd: u8, val: u8) -> Result<()> {
                self.0.lock().unwrap().write_byte_data(addr7, cmd, val)
            }
            fn write_word_data(&self, addr7: u8, cmd: u8, word: u16) -> Result<()> {
                self.0.lock().unwrap().write_word_data(addr7, cmd, word)
            }
        }

        let bus_old = crate::ene::tests::FakeEneBus::with_module(0x71, "AUDA0-E6K5-0101", 8);
        let bus_new = crate::ene::tests::FakeEneBus::with_module(0x71, "AUDA0-E6K5-0101", 8);

        let mod_old = crate::ene::read_module(&bus_old, 0x71, 0, "fake_ene").unwrap();
        let mod_new = crate::ene::read_module(&bus_new, 0x71, 0, "fake_ene").unwrap();

        let col = Rgb::new(0x11, 0x22, 0x33);
        crate::ene::apply(
            &bus_old,
            &mod_old,
            &RamEffect {
                mode: EneRamMode::Static,
                color: col,
                speed: 2,
                reverse: false,
                save_eeprom: false,
            },
        )
        .unwrap();
        crate::ene::apply(
            &bus_old,
            &mod_old,
            &RamEffect {
                mode: EneRamMode::Breathing,
                color: col,
                speed: 1, // UI speed 3 -> wire speed 4 - 3 = 1
                reverse: true,
                save_eeprom: true,
            },
        )
        .unwrap();

        // Drive via SharedBus wrapper wrapped as Arc<RamRgb>
        struct SharedBackend(Arc<SharedBus>);
        impl RamRgbBackend for SharedBackend {
            fn label(&self) -> &'static str {
                "fake_ene"
            }
            fn handles(&self, b: &str) -> bool {
                b == "fake_ene"
            }
            fn requires_admin(&self) -> bool {
                false
            }
            fn probe(&self) -> RamProbe {
                RamProbe::default()
            }
            fn apply(&self, modules: &[&EneRamModule], effect: &RamEffect) -> Result<String> {
                for m in modules {
                    crate::ene::apply(self.0.as_ref(), m, effect)?;
                }
                Ok("fake_ene".into())
            }
            fn set_modes(&self, _m: &[(&EneRamModule, u8)]) -> Result<usize> {
                Ok(0)
            }
        }

        let shared = Arc::new(SharedBus(StdMutex::new(bus_new)));
        let ram = Arc::new(RamRgb::new(vec![Box::new(SharedBackend(Arc::clone(
            &shared,
        )))]));
        let mut dev = RamRgbDevice::from_test_modules(ram, vec![mod_new]);
        let frame = vec![col; 8];
        dev.set_frame(&frame).unwrap();
        // Second identical frame skips SMBus writes cleanly.
        dev.set_frame(&frame).unwrap();
        dev.apply_hardware_effect(&EffectRequest {
            effect: "Breathing".into(),
            zone: Some("dimm_71".into()),
            colors: vec![col],
            speed: Some(3),
            brightness: None,
            reverse: true,
            save: true,
        })
        .unwrap();

        let w_old = bus_old.writes.borrow().clone();
        let w_new = shared.0.lock().unwrap().writes.borrow().clone();
        assert_eq!(w_old, w_new);
    }

    #[test]
    fn rescan_only_when_ene_sticks_are_probably_missing() {
        // Known stick count: rescan while some installed sticks did not answer.
        assert!(should_rescan_port(1, 2));
        assert!(should_rescan_port(3, 4));
        assert!(!should_rescan_port(2, 2));
        assert!(!should_rescan_port(4, 4));
        // A port without any ENE stick is not rescanned.
        assert!(!should_rescan_port(0, 4));
        // Unknown count (WMI failed): only a lone hit is suspicious.
        assert!(should_rescan_port(1, 0));
        assert!(!should_rescan_port(2, 0));
        assert!(!should_rescan_port(0, 0));
    }

    #[test]
    fn merge_port_modules_collects_split_dimms_and_deduplicates_mirrors() {
        let mut m0 = module(0x70, "pawnio_piix4");
        m0.bus_arg = 0;
        let mut mirror = module(0x70, "pawnio_piix4");
        mirror.bus_arg = 1;
        let mut m1 = module(0x71, "pawnio_piix4");
        m1.bus_arg = 2;

        let mut merged = Vec::new();
        merge_port_modules(&mut merged, vec![m0]);
        merge_port_modules(&mut merged, vec![mirror, m1]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].address_7bit, 0x70);
        assert_eq!(merged[0].bus_arg, 0);
        assert_eq!(merged[1].address_7bit, 0x71);
        assert_eq!(merged[1].bus_arg, 2);
    }

    #[test]
    fn probe_prefers_complete_backend_when_physical_dimms_exceed_first_match() {
        let dimm = |slot: &str| PhysicalDimmInfo {
            slot: slot.into(),
            manufacturer: "G.Skill".into(),
            part_number: "F5".into(),
            capacity_gb: 16,
            speed_mts: 6000,
            memory_type: "DDR5".into(),
        };
        let ram = RamRgb::new(vec![
            fake("a", false, vec![module(0x70, "a")]),
            fake("b", false, vec![module(0x70, "b"), module(0x71, "b")]),
        ]);
        let st = ram.probe_with_dimms(vec![dimm("A2"), dimm("B2")]);
        assert_eq!(st.ene_modules.len(), 2);
        assert_eq!(st.ene_modules[0].backend, "b");
    }

    #[test]
    fn ram_device_per_led_direct_mode_programs_v1_v2_and_releases_cleanly() {
        use std::sync::Mutex as StdMutex;
        struct DirectBus(StdMutex<crate::ene::tests::FakeEneBus>);
        impl crate::smbus::SmbusBus for DirectBus {
            fn read_byte_data(&self, addr7: u8, cmd: u8) -> Option<u8> {
                self.0.lock().unwrap().read_byte_data(addr7, cmd)
            }
            fn write_byte_data(&self, addr7: u8, cmd: u8, val: u8) -> Result<()> {
                self.0.lock().unwrap().write_byte_data(addr7, cmd, val)
            }
            fn write_word_data(&self, addr7: u8, cmd: u8, word: u16) -> Result<()> {
                self.0.lock().unwrap().write_word_data(addr7, cmd, word)
            }
        }
        struct DirectBackend(Arc<DirectBus>);
        impl RamRgbBackend for DirectBackend {
            fn label(&self) -> &'static str {
                "direct_ene"
            }
            fn handles(&self, b: &str) -> bool {
                b == "direct_ene"
            }
            fn requires_admin(&self) -> bool {
                false
            }
            fn probe(&self) -> RamProbe {
                RamProbe::default()
            }
            fn apply(&self, modules: &[&EneRamModule], effect: &RamEffect) -> Result<String> {
                for m in modules {
                    crate::ene::apply(self.0.as_ref(), m, effect)?;
                }
                Ok("ok".into())
            }
            fn set_modes(&self, modes: &[(&EneRamModule, u8)]) -> Result<usize> {
                let mut n = 0;
                for (m, mode) in modes {
                    if crate::ene::set_mode(self.0.as_ref(), m, *mode)? {
                        n += 1;
                    }
                }
                Ok(n)
            }
            fn apply_direct(
                &self,
                frames: &[(&EneRamModule, &[Rgb], bool)],
            ) -> Result<Option<usize>> {
                let mut n = 0;
                for (m, cols, enter) in frames {
                    if crate::ene::apply_direct(self.0.as_ref(), m, cols, *enter)? {
                        n += 1;
                    }
                }
                Ok(Some(n))
            }
        }

        let mut raw = crate::ene::tests::FakeEneBus::with_module(0x70, "DIMM_LED-0102", 2);
        raw.load(0x71, "AUDA0-E6K5-0101", 2);
        raw.present.push(0x71);
        let shared = Arc::new(DirectBus(StdMutex::new(raw)));
        let m0 = crate::ene::read_module(shared.as_ref(), 0x70, 0, "direct_ene").unwrap();
        let m1 = crate::ene::read_module(shared.as_ref(), 0x71, 0, "direct_ene").unwrap();
        let ram = Arc::new(RamRgb::new(vec![Box::new(DirectBackend(Arc::clone(
            &shared,
        )))]));
        let mut dev = RamRgbDevice::from_test_modules(ram, vec![m0, m1]);

        let frame1 = vec![Rgb::RED, Rgb::GREEN, Rgb::BLUE, Rgb::CYAN];
        dev.set_frame(&frame1).unwrap();
        dev.set_frame(&frame1).unwrap(); // identical frame skipped
        let frame2 = vec![Rgb::CYAN, Rgb::GREEN, Rgb::BLUE, Rgb::RED];
        dev.set_frame(&frame2).unwrap();
        dev.release().unwrap();

        let writes = shared.0.lock().unwrap().writes.borrow().clone();
        // Frame 1 entered direct mode on both modules; frame 2 only updated DIMM 0 without REG_DIRECT.
        assert_eq!(
            writes.iter().filter(|&&w| w == (0x70, 0x8020, 1)).count(),
            1
        );
        assert_eq!(
            writes.iter().filter(|&&w| w == (0x71, 0x8020, 1)).count(),
            1
        );
        assert!(writes.contains(&(0x70, 0x8000, 0xFF))); // LED0 red
        assert!(writes.contains(&(0x71, 0x8100, 0x00))); // DIMM1 LED0 blue=(0,0,255) -> R=0
        assert!(writes.contains(&(0x71, 0x8101, 0xFF))); // B=255
        // Release exited direct mode (REG_DIRECT = 0) on both DIMMs
        assert!(writes.contains(&(0x70, 0x8020, 0)));
        assert!(writes.contains(&(0x71, 0x8020, 0)));
    }
}
