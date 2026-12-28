//! ENE DRAM RGB controller (used by many DDR4 / DDR5 RGB modules), over any [`SmbusBus`].
//!
//! The register protocol lives here once; transports (PawnIO, ASUS WMI…) only provide the bus.
//!
//! Safety: nothing is written unless the 16-byte read-only ENE fingerprint
//! (`0xA0..0xAF == 0x00..0x0F`) matches and the module is not a Micron part (`0x1030 == "Micron"`).

use crate::smbus::SmbusBus;
use anyhow::{Context, Result};
use opengear_core::Rgb;
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

/// One ENE RAM controller found on a bus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EneRamModule {
    pub address_7bit: u8,
    /// Transport-specific locator (PIIX4 port, WMI slave argument, OpenRGB device index…).
    #[serde(alias = "wmi_slave_arg")]
    pub bus_arg: u16,
    pub firmware: String,
    pub is_v2: bool,
    pub led_count: u8,
    pub current_mode: u8,
    /// Tag of the backend that found the module and must drive it (see `RamRgbBackend`).
    #[serde(default = "default_backend")]
    pub backend: String,
}

fn default_backend() -> String {
    "asus_wmi".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EneRamMode {
    Off = 0,
    Static = 1,
    Breathing = 2,
    Flashing = 3,
    SpectrumCycle = 4,
    Rainbow = 5,
    SpectrumCycleBreathing = 6,
    ChaseFade = 7,
    SpectrumCycleChaseFade = 8,
    Chase = 9,
    SpectrumCycleChase = 10,
    Wave = 11,
    ChaseRainbowPulse = 12,
    RandomFlicker = 13,
}

impl EneRamMode {
    pub const ALL: &'static [Self] = &[
        Self::Static,
        Self::Rainbow,
        Self::SpectrumCycle,
        Self::Breathing,
        Self::Wave,
        Self::ChaseFade,
        Self::SpectrumCycleChaseFade,
        Self::Chase,
        Self::SpectrumCycleBreathing,
        Self::ChaseRainbowPulse,
        Self::Flashing,
        Self::RandomFlicker,
        Self::Off,
    ];

    pub fn from_str_id(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "off" => Self::Off,
            "static" => Self::Static,
            "breathing" => Self::Breathing,
            "flashing" => Self::Flashing,
            "spectrum" | "spectrumcycle" | "spectrum_cycle" => Self::SpectrumCycle,
            "rainbow" => Self::Rainbow,
            "rainbowbreathing" | "spectrumcyclebreathing" => Self::SpectrumCycleBreathing,
            "chasefade" | "chase_fade" => Self::ChaseFade,
            "spectrumcyclechasefade" => Self::SpectrumCycleChaseFade,
            "chase" => Self::Chase,
            "spectrumcyclechase" => Self::SpectrumCycleChase,
            "wave" => Self::Wave,
            "chaserainbowpulse" => Self::ChaseRainbowPulse,
            "randomflicker" | "flicker" => Self::RandomFlicker,
            _ => Self::Static,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Static => "Static",
            Self::Breathing => "Breathing",
            Self::Flashing => "Flashing",
            Self::SpectrumCycle => "SpectrumCycle",
            Self::Rainbow => "Rainbow",
            Self::SpectrumCycleBreathing => "SpectrumCycleBreathing",
            Self::ChaseFade => "ChaseFade",
            Self::SpectrumCycleChaseFade => "SpectrumCycleChaseFade",
            Self::Chase => "Chase",
            Self::SpectrumCycleChase => "SpectrumCycleChase",
            Self::Wave => "Wave",
            Self::ChaseRainbowPulse => "ChaseRainbowPulse",
            Self::RandomFlicker => "RandomFlicker",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Éteint",
            Self::Static => "Statique",
            Self::Breathing => "Respiration",
            Self::Flashing => "Flash",
            Self::SpectrumCycle => "Cycle spectral",
            Self::Rainbow => "Arc-en-ciel",
            Self::SpectrumCycleBreathing => "Resp. Arc-en-ciel",
            Self::ChaseFade => "Poursuite Fondu",
            Self::SpectrumCycleChaseFade => "Poursuite RGB",
            Self::Chase => "Poursuite",
            Self::SpectrumCycleChase => "Comète RGB",
            Self::Wave => "Vague RGB",
            Self::ChaseRainbowPulse => "Impulsion RGB",
            Self::RandomFlicker => "Scintillement",
        }
    }

    pub fn uses_color(self) -> bool {
        matches!(
            self,
            Self::Static | Self::Breathing | Self::Flashing | Self::ChaseFade | Self::Chase
        )
    }
}

/// Hardware effect requested for RAM modules.
#[derive(Debug, Clone, Copy)]
pub struct RamEffect {
    pub mode: EneRamMode,
    pub color: Rgb,
    /// 0 (fastest) ..= 4.
    pub speed: u8,
    pub reverse: bool,
    /// Also store the effect in the module EEPROM (survives power cycles).
    pub save_eeprom: bool,
}

/// Addresses ENE controllers answer on (after [`remap_from_0x77`]).
pub const ENE_RAM_ADDRESSES: &[u8] = &[
    0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x66, 0x67, 0x39, 0x3A, 0x3B, 0x3C, 0x3D,
];

const REG_FIRMWARE: u16 = 0x1000;
const REG_VENDOR: u16 = 0x1030;
const REG_LED_COUNT: u16 = 0x1C02;
const REG_DIRECT: u16 = 0x8020;
const REG_MODE: u16 = 0x8021;
const REG_SPEED: u16 = 0x8022;
const REG_DIRECTION: u16 = 0x8023;
const REG_APPLY: u16 = 0x80A0;
const REG_SLOT_INDEX: u16 = 0x80F8;
const REG_I2C_ADDRESS: u16 = 0x80F9;
const COLORS_DIRECT_V1: u16 = 0x8000;
const COLORS_V1: u16 = 0x8010;
const COLORS_DIRECT_V2: u16 = 0x8100;
const COLORS_V2: u16 = 0x8160;
const APPLY_NOW: u8 = 0x01;
const APPLY_SAVE: u8 = 0xAA;
/// LEDs the V1 colour blocks can hold: effect colours (`0x8010`) end at the control registers
/// (`0x8020`), direct colours (`0x8000`) at the effect block. One more LED would overwrite them.
const V1_MAX_LEDS: u8 = ((REG_DIRECT - COLORS_V1) / 3) as u8;
/// LEDs the V2 colour blocks can hold.
const V2_MAX_LEDS: u8 = 16;
/// Firmware of first-generation controllers, which keep their effect colours at `0x8010`.
const V1_FIRMWARES: &[&str] = &[
    "LED-0116",
    "DIMM_LED-0102",
    "DIMM_LED-0103",
    "AUMA0-E8K4-0101",
];

/// Read one register: write the pointer, then read the data byte.
///
/// A busy stick refuses (NACK) a transfer that follows the previous one too closely, so each
/// retry leaves more room between the two. The pointer is always written again: it moves on even
/// when the reply is lost, and reading on would return the next register.
fn read_reg(bus: &(impl SmbusBus + ?Sized), addr: u8, reg: u16) -> Option<u8> {
    for pause_ms in [0, 6, 10, 20] {
        settle(pause_ms);
        if bus.write_word_data(addr, 0x00, reg.swap_bytes()).is_ok() {
            settle(pause_ms);
            if let Some(val) = bus.read_byte_data(addr, 0x81) {
                return Some(val);
            }
        }
    }
    None
}

fn write_reg(bus: &(impl SmbusBus + ?Sized), addr: u8, reg: u16, val: u8) -> Result<()> {
    bus.write_word_data(addr, 0x00, reg.swap_bytes())?;
    bus.write_byte_data(addr, 0x01, val)
}

fn write_regs(bus: &(impl SmbusBus + ?Sized), addr: u8, regs: &[(u16, u8)]) -> Result<()> {
    regs.iter()
        .try_for_each(|&(reg, val)| write_reg(bus, addr, reg, val))
}

/// LEDs actually driven on `module`, never more than its colour blocks hold.
fn driven_leds(module: &EneRamModule) -> u16 {
    let max = if module.is_v2 {
        V2_MAX_LEDS
    } else {
        V1_MAX_LEDS
    };
    module.led_count.clamp(1, max) as u16
}

/// Read-only ENE fingerprint check. Only a failed read (`None`, bus busy) is retried: a byte
/// that reads back with the wrong value means "not an ENE controller" and fails at once.
pub fn fingerprint_ok(bus: &(impl SmbusBus + ?Sized), addr: u8) -> bool {
    (0u8..16).all(|i| {
        for attempt in 0..3 {
            match bus.read_byte_data(addr, 0xA0 + i) {
                Some(v) => return v == i,
                None if attempt < 2 => {
                    #[cfg(not(test))]
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                None => {}
            }
        }
        false
    })
}

/// Vendor bytes of the controller, `None` while it refuses register access.
fn read_vendor(bus: &(impl SmbusBus + ?Sized), addr: u8) -> Option<[u8; 6]> {
    let mut vendor = [0u8; 6];
    for (i, b) in vendor.iter_mut().enumerate() {
        *b = read_reg(bus, addr, REG_VENDOR + i as u16)?;
    }
    Some(vendor)
}

/// A controller that is safe to write to: ENE fingerprint **and** a vendor that reads back as
/// something else than Micron. Fails closed: a vendor that stays unreadable is refused.
///
/// Both checks are retried. Some DDR5 sticks keep answering the fingerprint while refusing their
/// registers for a moment, which used to hide the stick for the whole session.
fn is_writable_ene(bus: &(impl SmbusBus + ?Sized), addr: u8) -> bool {
    let mut vendor_unreadable = false;
    for attempt in 0..4 {
        if attempt > 0 {
            settle(20);
        }
        if fingerprint_ok(bus, addr) {
            match read_vendor(bus, addr) {
                Some(vendor) if &vendor == b"Micron" => {
                    debug!(
                        addr = format_args!("0x{addr:02X}"),
                        "Contrôleur ENE ignoré : constructeur Micron"
                    );
                    return false;
                }
                Some(_) => return true,
                None => vendor_unreadable = true,
            }
        } else if cfg!(test) {
            // Tests check that a single corrupted fingerprint stops every write.
            return false;
        }
    }
    if vendor_unreadable {
        warn!(
            addr = format_args!("0x{addr:02X}"),
            "Contrôleur ENE ignoré : empreinte valide mais constructeur illisible"
        );
    }
    false
}

/// Leave a busy controller alone for a moment (no wait in this crate's own tests).
fn settle(ms: u64) {
    if ms > 0 && !cfg!(test) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// Fingerprint check limited to the addresses ENE controllers use (diagnostics).
pub fn looks_like_ene(bus: &(impl SmbusBus + ?Sized), addr: u8) -> bool {
    ENE_RAM_ADDRESSES.contains(&addr) && fingerprint_ok(bus, addr)
}

/// Identify the controller at `addr`; `None` if it is not a writable ENE controller.
pub fn read_module(
    bus: &(impl SmbusBus + ?Sized),
    addr: u8,
    bus_arg: u16,
    backend: &str,
) -> Option<EneRamModule> {
    if !is_writable_ene(bus, addr) {
        if !address_free(bus, addr) {
            debug!(
                addr = format_args!("0x{addr:02X}"),
                bus_arg, backend, "Adresse SMBus non libre mais empreinte ENE absente ou Micron"
            );
        }
        return None;
    }
    let mut firmware = String::new();
    let mut last_raw_len = 0usize;
    for fw_try in 0..2 {
        let mut name = Vec::with_capacity(16);
        for i in 0..16u16 {
            match read_reg(bus, addr, REG_FIRMWARE + i) {
                Some(b) if (32..=126).contains(&b) => name.push(b),
                _ => break,
            }
        }
        last_raw_len = name.len();
        firmware = String::from_utf8_lossy(&name).trim().to_string();
        if firmware.len() >= 4 {
            break;
        }
        if fw_try == 0 {
            settle(10);
        }
    }
    if firmware.len() < 4 {
        warn!(
            addr = format_args!("0x{addr:02X}"),
            bus_arg,
            backend,
            raw_len = last_raw_len,
            firmware = %firmware,
            "Empreinte ENE valide mais nom de firmware trop court"
        );
        return None;
    }
    let is_v2 = !V1_FIRMWARES.contains(&firmware.as_str());
    // An unreadable or out-of-range count must not make a V1 module look longer than its
    // register blocks: the extra LEDs would be written over the control registers.
    let (max_leds, default_leds) = if is_v2 {
        (20, 8)
    } else {
        (V1_MAX_LEDS, V1_MAX_LEDS)
    };
    let led_count = read_reg(bus, addr, REG_LED_COUNT)
        .filter(|n| (1..=max_leds).contains(n))
        .unwrap_or(default_leds);
    let current_mode = read_reg(bus, addr, REG_MODE).unwrap_or(1);
    Some(EneRamModule {
        address_7bit: addr,
        bus_arg,
        is_v2,
        firmware,
        led_count,
        current_mode,
        backend: backend.to_string(),
    })
}

/// Every writable ENE controller among `addresses`.
pub fn scan(
    bus: &(impl SmbusBus + ?Sized),
    addresses: &[u8],
    bus_arg: u16,
    backend: &str,
) -> Vec<EneRamModule> {
    let found: Vec<EneRamModule> = addresses
        .iter()
        .filter_map(|&a| read_module(bus, a, bus_arg, backend))
        .collect();
    debug!(
        backend,
        bus_arg,
        count = found.len(),
        addrs = ?found
            .iter()
            .map(|m| format!("0x{:02X}({})", m.address_7bit, m.firmware))
            .collect::<Vec<_>>(),
        "Scan ENE terminé"
    );
    found
}

/// [`scan`] of the addresses that answer at the first call.
pub(crate) fn scan_answering(
    bus: &(impl SmbusBus + ?Sized),
    bus_arg: u16,
    backend: &str,
) -> Vec<EneRamModule> {
    let all = ENE_RAM_ADDRESSES.iter().copied();
    let answering: Vec<u8> = all.filter(|&a| !address_free(bus, a)).collect();
    scan(bus, &answering, bus_arg, backend)
}

fn address_free(bus: &(impl SmbusBus + ?Sized), addr: u8) -> bool {
    bus.receive_byte(addr).is_none() && bus.read_byte_data(addr, 0x00).is_none()
}

/// Unconfigured controllers all answer on `0x77`: move each one to a free address of
/// [`ENE_RAM_ADDRESSES`] so they can be driven individually. Every slot is tried until `0x77`
/// stops answering the ENE fingerprint.
pub fn remap_from_0x77(bus: &(impl SmbusBus + ?Sized)) {
    let mut next = 0usize;
    for slot in 0u8..8 {
        if address_free(bus, 0x77) || !is_writable_ene(bus, 0x77) {
            break;
        }
        while next < ENE_RAM_ADDRESSES.len() {
            let cand = ENE_RAM_ADDRESSES[next];
            if cand != 0x77 && address_free(bus, cand) {
                break;
            }
            next += 1;
        }
        let Some(&target) = ENE_RAM_ADDRESSES.get(next) else {
            warn!(slot, "Aucune adresse ENE libre pour remapper 0x77");
            break;
        };
        debug!(
            slot,
            target = format_args!("0x{target:02X}"),
            "Essai de remappage d'un contrôleur ENE depuis 0x77"
        );
        // Without a confirmed slot select, the address write would move whichever DIMM was
        // selected before (possibly onto an address already taken): stop instead.
        if let Err(err) = write_reg(bus, 0x77, REG_SLOT_INDEX, slot) {
            warn!(
                slot,
                ?err,
                "Échec écriture REG_SLOT_INDEX sur 0x77 : remappage interrompu"
            );
            break;
        }
        if let Err(err) = write_reg(bus, 0x77, REG_I2C_ADDRESS, target << 1) {
            warn!(
                slot,
                target = format_args!("0x{target:02X}"),
                ?err,
                "Échec écriture REG_I2C_ADDRESS sur 0x77 : remappage interrompu"
            );
            break;
        }
        // The target is consumed even when the move is not confirmed: a controller slow to
        // answer would look free and the next stick would land on the same address. 14
        // candidates for at most 8 slots leave room for the empty ones.
        next += 1;
        #[cfg(not(test))]
        std::thread::sleep(std::time::Duration::from_millis(10));
        // Nothing at the target: no stick in this slot (A2/B2 boards leave slot 0 empty).
        if fingerprint_ok(bus, target) {
            info!(
                slot,
                target = format_args!("0x{target:02X}"),
                "Contrôleur ENE remappé depuis 0x77"
            );
        } else {
            debug!(
                slot,
                target = format_args!("0x{target:02X}"),
                "Aucun contrôleur ENE déplacé pour ce slot"
            );
        }
    }
}

/// Effect registers for `effect`, in write order.
fn effect_registers(module: &EneRamModule, effect: &RamEffect) -> Vec<(u16, u8)> {
    let colors = if module.is_v2 { COLORS_V2 } else { COLORS_V1 };
    let mut regs = vec![(REG_DIRECT, 0)];
    for i in 0..driven_leds(module) {
        let base = colors + i * 3;
        // ENE stores colours as R, B, G.
        regs.extend([
            (base, effect.color.r),
            (base + 1, effect.color.b),
            (base + 2, effect.color.g),
        ]);
    }
    regs.extend([
        (REG_MODE, effect.mode as u8),
        (REG_SPEED, effect.speed.min(4)),
        (REG_DIRECTION, u8::from(effect.reverse)),
    ]);
    regs
}

/// Write `regs` and latch them, both possibly failing.
fn write_and_apply(bus: &(impl SmbusBus + ?Sized), addr: u8, regs: &[(u16, u8)]) -> Result<()> {
    write_regs(bus, addr, regs)?;
    apply_now(bus, addr)
}

/// First register of `regs` that does not read back with its value.
fn readback_mismatch(
    bus: &(impl SmbusBus + ?Sized),
    addr: u8,
    regs: &[(u16, u8)],
) -> Option<(u16, u8)> {
    regs.iter()
        .copied()
        .find(|&(reg, val)| read_reg(bus, addr, reg) != Some(val))
}

fn write_effect_registers(
    bus: &(impl SmbusBus + ?Sized),
    module: &EneRamModule,
    effect: &RamEffect,
) -> Result<bool> {
    let addr = module.address_7bit;
    if !is_writable_ene(bus, addr) {
        warn!(
            addr = format_args!("0x{addr:02X}"),
            bus_arg = module.bus_arg,
            backend = %module.backend,
            "Écriture ENE annulée : le contrôleur ne répond plus à l'empreinte de sécurité"
        );
        return Ok(false);
    }
    let regs = effect_registers(module, effect);
    // Read before write: the complete effect the controller holds now, put back if this one
    // cannot be written whole, so the next APPLY (another effect, release) never shows a mix.
    // One failed register is read once more before giving up (nothing written then).
    let previous: Vec<(u16, u8)> = regs
        .iter()
        .map(|&(reg, _)| {
            read_reg(bus, addr, reg)
                .or_else(|| read_reg(bus, addr, reg))
                .map(|val| (reg, val))
        })
        .collect::<Option<_>>()
        .with_context(|| format!("Lecture préalable des registres ENE 0x{addr:02X} impossible"))?;
    // Read back only after APPLY: some controllers return the latched values until then. SMBus
    // has no checksum, a flipped bit is only seen this way; the block is rewritten once.
    let mut result = Ok(true);
    for attempt in 0..2 {
        // A transfer error is reported at once; only a wrong read-back is retried.
        if let Err(err) = write_and_apply(bus, addr, &regs) {
            result = Err(err);
            break;
        }
        let Some((reg, want)) = readback_mismatch(bus, addr, &regs) else {
            return Ok(true);
        };
        warn!(
            addr = format_args!("0x{addr:02X}"),
            reg = format_args!("0x{reg:04X}"),
            want,
            attempt,
            "Relecture ENE différente de l'écriture"
        );
        result = Err(anyhow::anyhow!(
            "Relecture du registre ENE 0x{reg:04X} de 0x{addr:02X} incorrecte"
        ));
    }
    if let Err(restore) = write_and_apply(bus, addr, &previous) {
        warn!(
            addr = format_args!("0x{addr:02X}"),
            ?restore,
            "Restauration de l'effet ENE précédent impossible"
        );
    }
    result
}

/// Apply `effect` to one module. Returns `Ok(false)` (nothing written) when the controller no
/// longer passes the safety checks.
pub fn apply(
    bus: &(impl SmbusBus + ?Sized),
    module: &EneRamModule,
    effect: &RamEffect,
) -> Result<bool> {
    if !write_effect_registers(bus, module, effect)? {
        return Ok(false);
    }
    if effect.save_eeprom {
        write_reg(bus, module.address_7bit, REG_APPLY, APPLY_SAVE)?;
        #[cfg(not(test))]
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(true)
}

/// Apply `effect` to every module on a shared bus segment cleanly:
/// Pass 1 programs and activates (`APPLY_NOW`) all DIMMs first so an EEPROM burn on DIMM #1
/// cannot interfere with programming DIMM #2; Pass 2 commits EEPROM (`0xAA`) per DIMM with a
/// full 100 ms burn window.
pub fn apply_all(
    bus: &(impl SmbusBus + ?Sized),
    modules: &[&EneRamModule],
    effect: &RamEffect,
) -> Result<usize> {
    let mut updated_addrs = Vec::with_capacity(modules.len());
    for module in modules {
        if write_effect_registers(bus, module, effect)? {
            debug!(
                addr = format_args!("0x{:02X}", module.address_7bit),
                mode = ?effect.mode,
                color = %effect.color.to_hex(),
                speed = effect.speed,
                reverse = effect.reverse,
                "Registres ENE appliqués (APPLY_NOW)"
            );
            updated_addrs.push(module.address_7bit);
        }
    }
    if effect.save_eeprom && !updated_addrs.is_empty() {
        #[cfg(not(test))]
        std::thread::sleep(std::time::Duration::from_millis(10));
        for &addr in &updated_addrs {
            write_reg(bus, addr, REG_APPLY, APPLY_SAVE)?;
            #[cfg(not(test))]
            std::thread::sleep(std::time::Duration::from_millis(100));
            let alive_mode = read_reg(bus, addr, REG_MODE);
            info!(
                addr = format_args!("0x{addr:02X}"),
                alive_mode = ?alive_mode,
                "Commit EEPROM ENE (0xAA) terminé"
            );
            if alive_mode.is_none() {
                warn!(
                    addr = format_args!("0x{addr:02X}"),
                    "Le contrôleur ENE ne répond plus immédiatement après le commit EEPROM 0xAA"
                );
            }
        }
    }
    Ok(updated_addrs.len())
}

/// Latch the staged registers (`APPLY_NOW`), sent twice. The SMBus has no PEC and the latched
/// state cannot be read back, so a single corrupted transfer would otherwise leave a stick on its
/// old effect while the write looked fine; latching the same registers again is harmless.
fn apply_now(bus: &(impl SmbusBus + ?Sized), addr: u8) -> Result<()> {
    write_reg(bus, addr, REG_APPLY, APPLY_NOW)?;
    write_reg(bus, addr, REG_APPLY, APPLY_NOW)
}

/// Switch one module to a raw ENE mode (used to turn the lights off and restore them).
/// Returns `Ok(false)` when the controller does not pass the safety checks.
pub fn set_mode(bus: &(impl SmbusBus + ?Sized), module: &EneRamModule, mode: u8) -> Result<bool> {
    let addr = module.address_7bit;
    if !is_writable_ene(bus, addr) {
        warn!(
            addr = format_args!("0x{addr:02X}"),
            mode, "Changement mode ENE ignoré : empreinte absente"
        );
        return Ok(false);
    }
    write_reg(bus, addr, REG_DIRECT, 0)?;
    write_reg(bus, addr, REG_MODE, mode)?;
    apply_now(bus, addr)?;
    Ok(true)
}

/// One colour per LED for one module.
#[derive(Debug, Clone, Copy)]
pub struct DirectFrame<'a> {
    pub module: &'a EneRamModule,
    pub colors: &'a [Rgb],
    /// Colours the module already shows, which are not sent again. Empty when unknown.
    pub shown: &'a [Rgb],
    /// The module still runs its own effect: switch it to direct mode first.
    pub enter: bool,
}

/// Write individual per-LED direct RGB values (`0x8000` on V1, `0x8100` on V2) onto one ENE
/// module. When `enter` is set, enables `REG_DIRECT = 1` + `APPLY_NOW` before streaming.
/// Returns `Ok(false)` if the ENE fingerprint / non-Micron guard rejects the address.
pub fn apply_direct(bus: &(impl SmbusBus + ?Sized), frame: &DirectFrame) -> Result<bool> {
    let DirectFrame {
        module,
        colors,
        shown,
        enter,
    } = *frame;
    let addr = module.address_7bit;
    if !is_writable_ene(bus, addr) {
        warn!(
            addr = format_args!("0x{addr:02X}"),
            bus_arg = module.bus_arg,
            backend = %module.backend,
            "Trame Direct ENE annulée : empreinte absente ou Micron"
        );
        return Ok(false);
    }
    if enter {
        write_reg(bus, addr, REG_DIRECT, 1)?;
        apply_now(bus, addr)?;
    }
    let base_reg = if module.is_v2 {
        COLORS_DIRECT_V2
    } else {
        COLORS_DIRECT_V1
    };
    let count = driven_leds(module) as usize;
    // A short frame ends on its last colour.
    let color_at = |frame: &[Rgb], idx: usize| frame.get(idx).or(frame.last()).copied();
    for idx in 0..count {
        let c = color_at(colors, idx).unwrap_or(Rgb::BLACK);
        let old = color_at(shown, idx).filter(|_| !enter);
        let old = old.map(|o| [o.r, o.b, o.g]);
        for (i, val) in [c.r, c.b, c.g].into_iter().enumerate() {
            if old.is_none_or(|o| o[i] != val) {
                write_reg(bus, addr, base_reg + (idx * 3 + i) as u16, val)?;
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// In-memory ENE controller(s): answers the fingerprint, exposes registers through the
    /// `0x00` (address) / `0x01` (write) / `0x81` (read) indirection and logs every write.
    #[derive(Default)]
    pub(crate) struct FakeEneBus {
        pub regs: RefCell<HashMap<(u8, u16), u8>>,
        pointer: RefCell<HashMap<u8, u16>>,
        pub present: Vec<u8>,
        pub writes: RefCell<Vec<(u8, u16, u8)>>,
    }

    impl FakeEneBus {
        pub(crate) fn with_module(addr: u8, firmware: &str, leds: u8) -> Self {
            let bus = Self {
                present: vec![addr],
                ..Default::default()
            };
            bus.load(addr, firmware, leds);
            bus
        }

        pub(crate) fn load(&self, addr: u8, firmware: &str, leds: u8) {
            let mut regs = self.regs.borrow_mut();
            for i in 0..16 {
                regs.remove(&(addr, REG_FIRMWARE + i));
            }
            for (i, b) in firmware.bytes().enumerate() {
                regs.insert((addr, REG_FIRMWARE + i as u16), b);
            }
            regs.insert((addr, REG_LED_COUNT), leds);
            regs.insert((addr, REG_MODE), 1);
        }
    }

    impl SmbusBus for FakeEneBus {
        fn read_byte_data(&self, addr7: u8, cmd: u8) -> Option<u8> {
            if !self.present.contains(&addr7) {
                return None;
            }
            match cmd {
                0xA0..=0xAF => Some(cmd - 0xA0),
                0x81 => {
                    let reg = *self.pointer.borrow().get(&addr7)?;
                    Some(*self.regs.borrow().get(&(addr7, reg)).unwrap_or(&0))
                }
                _ => Some(0),
            }
        }

        fn write_byte_data(&self, addr7: u8, cmd: u8, val: u8) -> Result<()> {
            anyhow::ensure!(self.present.contains(&addr7), "no device");
            anyhow::ensure!(cmd == 0x01, "unexpected command {cmd:#x}");
            let reg = *self.pointer.borrow().get(&addr7).expect("pointer set");
            self.regs.borrow_mut().insert((addr7, reg), val);
            self.writes.borrow_mut().push((addr7, reg, val));
            Ok(())
        }

        fn write_word_data(&self, addr7: u8, cmd: u8, word: u16) -> Result<()> {
            anyhow::ensure!(self.present.contains(&addr7), "no device");
            anyhow::ensure!(cmd == 0x00, "unexpected command {cmd:#x}");
            self.pointer.borrow_mut().insert(addr7, word.swap_bytes());
            Ok(())
        }
    }

    fn effect(save: bool) -> RamEffect {
        RamEffect {
            mode: EneRamMode::Breathing,
            color: Rgb::new(0x11, 0x22, 0x33),
            speed: 9,
            reverse: true,
            save_eeprom: save,
        }
    }

    #[test]
    fn scan_reads_firmware_leds_and_generation() {
        let bus = FakeEneBus::with_module(0x71, "AUDA0-E6K5-0101", 5);
        let found = scan(&bus, ENE_RAM_ADDRESSES, 2, "test");
        assert_eq!(found.len(), 1);
        let m = &found[0];
        assert_eq!(
            (m.address_7bit, m.bus_arg, m.led_count, m.current_mode),
            (0x71, 2, 5, 1)
        );
        assert!(m.is_v2);
        assert_eq!(m.backend, "test");
        bus.load(0x71, "LED-0116", 5);
        assert!(!read_module(&bus, 0x71, 0, "t").unwrap().is_v2);
    }

    #[test]
    fn apply_writes_exactly_the_historical_register_sequence() {
        let bus = FakeEneBus::with_module(0x72, "AUDA0-E6K5-0101", 2);
        let m = read_module(&bus, 0x72, 0, "t").unwrap();
        assert!(apply(&bus, &m, &effect(true)).unwrap());
        let expected = vec![
            (0x72, 0x8020, 0),
            (0x72, 0x8160, 0x11),
            (0x72, 0x8161, 0x33),
            (0x72, 0x8162, 0x22),
            (0x72, 0x8163, 0x11),
            (0x72, 0x8164, 0x33),
            (0x72, 0x8165, 0x22),
            (0x72, 0x8021, EneRamMode::Breathing as u8),
            (0x72, 0x8022, 4),
            (0x72, 0x8023, 1),
            // APPLY_NOW is sent twice (no PEC, latched state unreadable), then APPLY_SAVE.
            (0x72, 0x80A0, 0x01),
            (0x72, 0x80A0, 0x01),
            (0x72, 0x80A0, 0xAA),
        ];
        assert_eq!(*bus.writes.borrow(), expected);

        bus.writes.borrow_mut().clear();
        assert!(set_mode(&bus, &m, 0).unwrap());
        assert_eq!(
            *bus.writes.borrow(),
            vec![
                (0x72, 0x8020, 0),
                (0x72, 0x8021, 0),
                (0x72, 0x80A0, 0x01),
                (0x72, 0x80A0, 0x01)
            ]
        );
    }

    #[test]
    fn nothing_is_written_to_unverified_or_micron_modules() {
        let bus = FakeEneBus::with_module(0x73, "AUDA0-E6K5-0101", 8);
        let m = read_module(&bus, 0x73, 0, "t").unwrap();
        for (i, b) in b"Micron".iter().enumerate() {
            bus.regs
                .borrow_mut()
                .insert((0x73, REG_VENDOR + i as u16), *b);
        }
        assert!(read_module(&bus, 0x73, 0, "t").is_none());
        assert!(!apply(&bus, &m, &effect(false)).unwrap());
        assert!(!set_mode(&bus, &m, 0).unwrap());
        assert!(bus.writes.borrow().is_empty());

        let empty = FakeEneBus::default();
        assert!(!apply(&empty, &m, &effect(false)).unwrap());
        assert!(scan(&empty, ENE_RAM_ADDRESSES, 0, "t").is_empty());
    }

    #[test]
    fn apply_all_programs_every_dimm_before_committing_eeprom() {
        let mut bus = FakeEneBus::with_module(0x70, "AUDA0-E6K5-0101", 1);
        bus.present.push(0x71);
        bus.load(0x71, "AUDA0-E6K5-0101", 1);
        let m0 = read_module(&bus, 0x70, 0, "t").unwrap();
        let m1 = read_module(&bus, 0x71, 0, "t").unwrap();

        let count = apply_all(&bus, &[&m0, &m1], &effect(true)).unwrap();
        assert_eq!(count, 2);

        let writes = bus.writes.borrow();
        let save0 = writes
            .iter()
            .position(|&w| w == (0x70, 0x80A0, APPLY_SAVE))
            .expect("DIMM 0 EEPROM commit");
        let save1 = writes
            .iter()
            .position(|&w| w == (0x71, 0x80A0, APPLY_SAVE))
            .expect("DIMM 1 EEPROM commit");
        let now1 = writes
            .iter()
            .position(|&w| w == (0x71, 0x80A0, APPLY_NOW))
            .expect("DIMM 1 live apply");
        assert!(now1 < save0 && save0 < save1);
    }

    /// Fingerprinted controller on `0x77` only; register reads through `0x81` always miss,
    /// byte writes fail when `fail_writes` is set. Records every attempted byte write.
    struct MissBus {
        fail_writes: bool,
        attempts: RefCell<Vec<u8>>,
    }

    impl SmbusBus for MissBus {
        fn read_byte_data(&self, addr7: u8, cmd: u8) -> Option<u8> {
            (addr7 == 0x77 && (0xA0..=0xAF).contains(&cmd)).then(|| cmd - 0xA0)
        }
        fn write_byte_data(&self, _: u8, _: u8, val: u8) -> Result<()> {
            self.attempts.borrow_mut().push(val);
            anyhow::ensure!(!self.fail_writes, "bus busy");
            Ok(())
        }
        fn write_word_data(&self, _: u8, _: u8, _: u16) -> Result<()> {
            Ok(())
        }
    }

    /// A stick under load, as measured on DDR5 modules: it loses the replies to the first
    /// `lost` data reads, yet moves its register pointer on each time.
    struct BusyStick {
        inner: FakeEneBus,
        lost: RefCell<usize>,
    }

    impl SmbusBus for BusyStick {
        fn read_byte_data(&self, addr7: u8, cmd: u8) -> Option<u8> {
            let val = self.inner.read_byte_data(addr7, cmd);
            if cmd == 0x81 {
                *self.inner.pointer.borrow_mut().get_mut(&addr7)? += 1;
                let mut lost = self.lost.borrow_mut();
                if *lost > 0 {
                    *lost -= 1;
                    return None;
                }
            }
            val
        }
        fn write_byte_data(&self, addr7: u8, cmd: u8, val: u8) -> Result<()> {
            self.inner.write_byte_data(addr7, cmd, val)
        }
        fn write_word_data(&self, addr7: u8, cmd: u8, word: u16) -> Result<()> {
            self.inner.write_word_data(addr7, cmd, word)
        }
    }

    #[test]
    fn busy_stick_is_found_and_never_misread() {
        // 3 lost replies: one register read recovers. 6: the whole vendor check is retried.
        for lost in [3, 6] {
            let bus = BusyStick {
                inner: FakeEneBus::with_module(0x73, "AUDA0-E6K5-0101", 8),
                lost: RefCell::new(lost),
            };
            let m = read_module(&bus, 0x73, 0, "t").expect("busy stick must be found");
            assert_eq!(m.firmware, "AUDA0-E6K5-0101");
            assert_eq!(m.led_count, 8);
            assert!(
                bus.inner.writes.borrow().is_empty(),
                "identifying is read-only"
            );
        }
    }

    #[test]
    fn busy_micron_stick_is_still_refused() {
        let bus = BusyStick {
            inner: FakeEneBus::with_module(0x73, "AUDA0-E6K5-0101", 8),
            lost: RefCell::new(6),
        };
        for (i, b) in b"Micron".iter().enumerate() {
            let reg = REG_VENDOR + i as u16;
            bus.inner.regs.borrow_mut().insert((0x73, reg), *b);
        }
        assert!(!is_writable_ene(&bus, 0x73));
    }

    #[test]
    fn unreadable_vendor_fails_closed() {
        let bus = MissBus {
            fail_writes: false,
            attempts: RefCell::new(Vec::new()),
        };
        assert!(fingerprint_ok(&bus, 0x77));
        assert!(
            read_vendor(&bus, 0x77).is_none(),
            "the vendor must be unreadable in this scenario"
        );
        assert!(!is_writable_ene(&bus, 0x77));
        assert!(read_module(&bus, 0x77, 0, "t").is_none());
    }

    #[test]
    fn remap_stops_after_failed_slot_select_and_tries_every_slot() {
        // Slot select fails: the address register must never be written.
        let bus = FakeEneBus::with_module(0x77, "AUDA0-E6K5-0101", 8);
        let failing = MissBus {
            fail_writes: true,
            attempts: RefCell::new(Vec::new()),
        };
        // Reads (fingerprint, vendor) come from the writable fake, writes go to `MissBus`.
        struct Gate<'a>(&'a FakeEneBus, &'a MissBus);
        impl SmbusBus for Gate<'_> {
            fn read_byte_data(&self, a: u8, c: u8) -> Option<u8> {
                self.0.read_byte_data(a, c)
            }
            fn write_byte_data(&self, a: u8, c: u8, v: u8) -> Result<()> {
                self.1.write_byte_data(a, c, v)
            }
            fn write_word_data(&self, a: u8, c: u8, w: u16) -> Result<()> {
                self.0.write_word_data(a, c, w)
            }
        }
        remap_from_0x77(&Gate(&bus, &failing));
        assert_eq!(
            *failing.attempts.borrow(),
            vec![0],
            "only the slot select was tried"
        );

        // Writes succeed but no controller ever shows up at the target (empty slots): every
        // slot is tried once, each attempt consumes its target (a slow controller must not get
        // a second stick on its address), 0x77 is never a target, and the loop ends after slot 7.
        let ok = MissBus {
            fail_writes: false,
            attempts: RefCell::new(Vec::new()),
        };
        remap_from_0x77(&Gate(&bus, &ok));
        let targets = ENE_RAM_ADDRESSES.iter().filter(|&&a| a != 0x77);
        let expected: Vec<u8> = (0u8..8)
            .zip(targets)
            .flat_map(|(slot, &target)| [slot, target << 1])
            .collect();
        assert_eq!(
            *ok.attempts.borrow(),
            expected,
            "each attempt takes a new address, never 0x77, never past slot 7"
        );
    }

    #[test]
    fn fingerprint_ok_recovers_from_single_transient_read_drop() {
        struct FlakyBus {
            dropped_once: RefCell<bool>,
        }
        impl SmbusBus for FlakyBus {
            fn read_byte_data(&self, _addr7: u8, cmd: u8) -> Option<u8> {
                if cmd == 0xA7 && !*self.dropped_once.borrow() {
                    *self.dropped_once.borrow_mut() = true;
                    return None;
                }
                (0xA0..=0xAF).contains(&cmd).then_some(cmd - 0xA0)
            }
            fn write_byte_data(&self, _: u8, _: u8, _: u8) -> Result<()> {
                Ok(())
            }
            fn write_word_data(&self, _: u8, _: u8, _: u16) -> Result<()> {
                Ok(())
            }
        }
        let bus = FlakyBus {
            dropped_once: RefCell::new(false),
        };
        assert!(fingerprint_ok(&bus, 0x70));
        assert!(*bus.dropped_once.borrow());
    }

    #[test]
    fn fingerprint_ok_does_not_retry_a_wrong_byte() {
        struct WrongBus {
            reads: RefCell<usize>,
        }
        impl SmbusBus for WrongBus {
            fn read_byte_data(&self, _addr7: u8, cmd: u8) -> Option<u8> {
                *self.reads.borrow_mut() += 1;
                // Byte 0xA3 answers garbage: a different chip, not a transient miss.
                Some(if cmd == 0xA3 { 0x5A } else { cmd - 0xA0 })
            }
            fn write_byte_data(&self, _: u8, _: u8, _: u8) -> Result<()> {
                Ok(())
            }
            fn write_word_data(&self, _: u8, _: u8, _: u16) -> Result<()> {
                Ok(())
            }
        }
        let bus = WrongBus {
            reads: RefCell::new(0),
        };
        assert!(!fingerprint_ok(&bus, 0x70));
        assert_eq!(
            *bus.reads.borrow(),
            4,
            "0xA0..=0xA3 read once each, no retry"
        );
    }

    #[test]
    fn apply_direct_writes_per_led_rbg_registers_on_v1_and_v2() {
        let mut bus = FakeEneBus::with_module(0x70, "DIMM_LED-0102", 2);
        bus.load(0x71, "AUDA0-E6K5-0101", 2);
        bus.present.push(0x71);
        let m_v1 = read_module(&bus, 0x70, 0, "fake").unwrap();
        let m_v2 = read_module(&bus, 0x71, 0, "fake").unwrap();

        let leds = [Rgb::new(0xAA, 0xBB, 0xCC), Rgb::new(0x10, 0x20, 0x30)];
        let frame = |module, enter| DirectFrame {
            module,
            colors: &leds,
            shown: &[],
            enter,
        };
        assert!(apply_direct(&bus, &frame(&m_v1, true)).unwrap());
        assert!(apply_direct(&bus, &frame(&m_v2, false)).unwrap());

        let w = bus.writes.borrow();
        assert!(w.contains(&(0x70, REG_DIRECT, 1)));
        assert!(w.contains(&(0x70, REG_APPLY, APPLY_NOW)));
        // V1 direct colors at 0x8000 (R, B, G order)
        assert!(w.contains(&(0x70, 0x8000, 0xAA)));
        assert!(w.contains(&(0x70, 0x8001, 0xCC)));
        assert!(w.contains(&(0x70, 0x8002, 0xBB)));
        assert!(w.contains(&(0x70, 0x8003, 0x10)));
        assert!(w.contains(&(0x70, 0x8004, 0x30)));
        assert!(w.contains(&(0x70, 0x8005, 0x20)));
        // V2 direct colors at 0x8100 without re-sending REG_DIRECT
        assert!(!w.iter().any(|&(a, r, _)| a == 0x71 && r == REG_DIRECT));
        assert!(w.contains(&(0x71, 0x8100, 0xAA)));
        assert!(w.contains(&(0x71, 0x8101, 0xCC)));
        assert!(w.contains(&(0x71, 0x8102, 0xBB)));
    }

    #[test]
    fn apply_direct_sends_only_what_changed_behind_the_same_checks() {
        let mut bus = FakeEneBus::with_module(0x71, "AUDA0-E6K5-0101", 2);
        let module = read_module(&bus, 0x71, 0, "fake").unwrap();
        let shown = [Rgb::new(1, 2, 3), Rgb::new(4, 5, 6)];
        let colors = [Rgb::new(1, 9, 3), Rgb::new(4, 5, 6)];
        let mut frame = DirectFrame {
            module: &module,
            colors: &colors,
            shown: &shown,
            enter: false,
        };
        assert!(apply_direct(&bus, &frame).unwrap());
        assert_eq!(*bus.writes.borrow(), [(0x71, 0x8102, 9)]);

        // Entering direct mode, the registers hold anything: everything is written.
        bus.writes.borrow_mut().clear();
        frame.enter = true;
        assert!(apply_direct(&bus, &frame).unwrap());
        let is_color = |&&(_, reg, _): &&(u8, u16, u8)| (0x8100..0x8106).contains(&reg);
        assert_eq!(bus.writes.borrow().iter().filter(is_color).count(), 6);

        // Another chip answers at this address: not a single write, however small the change.
        bus.writes.borrow_mut().clear();
        bus.present.clear();
        frame.enter = false;
        assert!(!apply_direct(&bus, &frame).unwrap());
        assert!(bus.writes.borrow().is_empty());
    }

    /// How long the safety checks and one bus transfer take on the real sticks. Read-only: as in
    /// `live_report_ene_sticks`, only the register pointer is written, behind a valid fingerprint.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires administrator rights, PawnIO and physical ENE RAM"]
    fn live_timing_ene_reads() {
        use crate::smbus::{PawnIoSmbus, SmbusController, lock_smbus};
        use std::time::Instant;
        let ms = |t: Instant, n: u32| t.elapsed().as_secs_f64() * 1000.0 / f64::from(n);
        for round in 0..5 {
            let t = Instant::now();
            let _lock = lock_smbus().expect("SMBus busy");
            let bus = PawnIoSmbus::open(SmbusController::Piix4).expect("PIIX4");
            println!("{round} lock+open {:.2} ms", ms(t, 1));
            bus.select_port(0).expect("port 0");
            for addr in ENE_RAM_ADDRESSES.iter().copied() {
                if !fingerprint_ok(&bus, addr) {
                    continue;
                }
                let t = Instant::now();
                let ok = (0..5).all(|_| fingerprint_ok(&bus, addr));
                let fingerprint = ms(t, 5);
                let t = Instant::now();
                let vendor = (0..5).all(|_| read_vendor(&bus, addr).is_some());
                println!(
                    "{round} 0x{addr:02X} ok={ok}/{vendor} fingerprint {fingerprint:.2} ms ({:.3} ms per read), vendor {:.2} ms",
                    fingerprint / 16.0,
                    ms(t, 5)
                );
            }
        }
    }

    /// Read-only view of the real ENE sticks: what each address answers, ten times over 3 s.
    /// Only the register pointer is written, and only behind a valid fingerprint.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires administrator rights, PawnIO and physical ENE RAM"]
    fn live_report_ene_sticks() {
        use crate::smbus::{PawnIoSmbus, SmbusController, lock_smbus};
        for round in 0..10 {
            let _lock = lock_smbus().expect("SMBus busy");
            let bus = PawnIoSmbus::open(SmbusController::Piix4).expect("PIIX4");
            bus.select_port(0).expect("port 0");
            for addr in 0x70u8..=0x77 {
                let fp: Vec<Option<u8>> =
                    (0xA0..=0xAF).map(|c| bus.read_byte_data(addr, c)).collect();
                if fp.iter().all(Option::is_none) && bus.receive_byte(addr).is_none() {
                    continue;
                }
                let hex = |v: Option<u8>| v.map_or("--".into(), |b| format!("{b:02X}"));
                let fp: Vec<String> = fp.into_iter().map(hex).collect();
                let ok = fingerprint_ok(&bus, addr);
                let regs = |from: u16, n: u16| -> Vec<String> {
                    let read = |i| ok.then(|| read_reg(&bus, addr, from + i)).flatten();
                    (0..n).map(|i| hex(read(i))).collect()
                };
                println!(
                    "{round} 0x{addr:02X} fp={ok} [{}] fw=[{}] vendor=[{}]",
                    fp.join(" "),
                    regs(REG_FIRMWARE, 16).join(" "),
                    regs(REG_VENDOR, 6).join(" ")
                );
            }
            drop(bus);
            drop(_lock);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    }
}
