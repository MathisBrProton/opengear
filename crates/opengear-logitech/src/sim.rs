//! Lab model of a wired Logitech HID++ 2.0 mouse with onboard memory (feature `sim`, never in
//! release builds).
//!
//! [`SimLogitechMouse`] is a firmware model behind the real [`HidIo`] transport: the unchanged
//! driver (`HidppTransport`, `LogitechMouse`, `OnboardProfile`) talks to it frame by frame. It
//! models HID++ 2.0 framing, root `0x0000`, feature set `0x0001`, firmware info `0x0003`, device
//! name `0x0005`, adjustable DPI `0x2201`, HiRes wheel `0x2121`, report rate `0x8060` and onboard
//! profiles `0x8100` over a real flash image (directory, profiles, a foreign macro, ROM).
//!
//! Sources: the HID++ 2.0 public specifications listed in `docs/protocols/logitech_ghub.md` and
//! the fact sheets `docs/protocols/logitech*.md`. Never the driver's safety code. Where those are
//! silent the model picks the most hostile plausible behaviour and says so (`assumption:`).

use crate::hidpp::{HidIo, HidppTransport, LONG_LEN, REPORT_ID_LONG, REPORT_ID_SHORT, SHORT_LEN};
use crate::model::LogitechDriver;
use opengear_core::driver::{Device, Driver};
use opengear_core::sim::{Fault, SimCore, SimEvent, SimFlash, SimHardware, SimWorld};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

const LOGITECH_VID: u16 = 0x046D;
/// Device index of a corded HID++ device (receivers use `0x01..=0x06`).
const WIRED_INDEX: u8 = 0xFF;
/// ROM (factory, read-only) profile addresses start right after this one.
const ROM_BASE: u16 = 0x0100;

// HID++ 2.0 error codes (public root specification).
const ERR_INVALID_ARGUMENT: u8 = 0x02;
const ERR_HARDWARE: u8 = 0x04;
const ERR_INVALID_FEATURE_INDEX: u8 = 0x06;
const ERR_INVALID_FUNCTION: u8 = 0x07;
const ERR_BUSY: u8 = 0x08;
/// HID++ 1.0 error sub-id and `ERR_INVALID_SUBID`.
const HIDPP10_ERROR: u8 = 0x8F;
const ERR10_INVALID_SUBID: u8 = 0x01;

/// `0x0000` getProtocolVersion answer.
const PROTO_MAJOR: u8 = 4;
const PROTO_MINOR: u8 = 2;

// `0x2201` sensor 0: range and step (spec: values > 0xE000 in the list are `0xE000 + step`).
const DPI_MIN: u16 = 100;
const DPI_MAX: u16 = 25_600;
const DPI_STEP: u16 = 50;
const DPI_DEFAULT: u16 = 800;

/// `0x2121` getWheelCapability flags byte: bit 2 `hasInvert`, bit 3 `hasSwitch`.
const WHEEL_CAPS: u8 = 0x0C;
/// `0x2121` mode bits 4..7 are reserved in v0/v1.
const WHEEL_MODE_RESERVED: u8 = 0xF0;
/// `0x8060` report-rate list: bit `ms - 1` set for 1, 2, 4 and 8 ms.
const REPORT_RATES_MS: [u8; 4] = [1, 2, 4, 8];

/// Feature table `(id, type flags, version)`; the feature index is the position.
const FEATURES: [(u16, u8, u8); 8] = [
    (0x0000, 0x00, 2),
    (0x0001, 0x00, 2),
    (0x0003, 0x00, 2),
    (0x0005, 0x00, 2),
    (0x2201, 0x00, 1),
    (0x2121, 0x00, 1),
    (0x8060, 0x00, 0),
    (0x8100, 0x00, 0),
];

/// Factory bindings of the programmable buttons (4-byte onboard bindings).
const FACTORY_BUTTONS: [[u8; 4]; 11] = [
    [0x80, 0x01, 0x00, 0x01], // left
    [0x80, 0x01, 0x00, 0x02], // right
    [0x80, 0x01, 0x00, 0x04], // middle
    [0x80, 0x01, 0x00, 0x08], // back
    [0x80, 0x01, 0x00, 0x10], // forward
    [0x90, 0x03, 0x00, 0x00], // DPI up
    [0x90, 0x04, 0x00, 0x00], // DPI down
    [0x90, 0x07, 0x00, 0x00], // DPI shift
    [0x90, 0x0A, 0x00, 0x00], // profile cycle (profile 1: the foreign macro instead)
    [0x80, 0x02, 0x00, 0x50], // wheel left -> left arrow
    [0x80, 0x02, 0x00, 0x4F], // wheel right -> right arrow
];

/// Index of the button that profile 1 binds to the foreign (G HUB) macro.
pub const FOREIGN_MACRO_BUTTON: usize = 8;
/// Number of enabled entries in the factory directory (the others are listed but disabled).
pub const FACTORY_ENABLED_PROFILES: u8 = 3;
/// Factory profile with only 3 DPI stages (stages 4 and 5 are `0` = unused).
pub const THREE_STAGE_PROFILE: u8 = 3;

/// What the simulated mouse is.
#[derive(Debug, Clone)]
pub struct SimMouseSpec {
    /// USB product id, also part of the device id `logitech:046D:<PID>:255`.
    pub pid: u16,
    /// Name returned by `0x0005`. It keys the driver's backup folder
    /// (`backups\logitech\046D_<PID>_FF_<name>`): keep it unique per test, tests run in parallel.
    pub name: String,
    /// `0x8100` sector size in bytes (255 as on the PRO X SUPERLIGHT: odd on purpose).
    pub sector_size: u16,
    /// Writable flash sectors, directory `0x0000` included.
    pub sector_count: u8,
    pub profile_count: u8,
    pub rom_profile_count: u8,
    pub button_count: u8,
    /// `true`: directory, profiles and a G HUB macro already in flash. `false`: never written,
    /// blank directory, the profiles live only in ROM.
    pub directory_written: bool,
    /// `0x2121` mode byte at power-on.
    pub wheel_mode: u8,
}

impl SimMouseSpec {
    /// A corded G502 HERO-like mouse named `name`.
    pub fn wired(name: &str) -> Self {
        Self {
            pid: 0xC08B,
            name: name.to_string(),
            sector_size: 255,
            sector_count: 16,
            profile_count: 5,
            rom_profile_count: 1,
            button_count: 11,
            directory_written: true,
            wheel_mode: 0x00,
        }
    }

    /// Device id the driver must report for this mouse.
    pub fn device_id(&self) -> String {
        format!("logitech:046D:{:04X}:{WIRED_INDEX}", self.pid)
    }

    /// Byte offset of `sector` in [`SimFlash`] images.
    pub fn sector_offset(&self, sector: u16) -> usize {
        sector as usize * self.sector_size as usize
    }

    fn validate(&self) {
        let size = self.sector_size as usize;
        assert!(
            size >= 232,
            "sector too small for the factory profile layout"
        );
        assert!(
            (1..=16).contains(&self.profile_count)
                && (self.profile_count as usize + 1) * 4 <= size - 2,
            "profile count does not fit the directory"
        );
        assert!(
            self.sector_count as usize >= self.profile_count as usize + 3,
            "no room for macro sectors"
        );
        assert!(self.rom_profile_count >= 1 && self.button_count as usize <= FACTORY_BUTTONS.len());
    }
}

impl Default for SimMouseSpec {
    fn default() -> Self {
        Self::wired("G502 HERO")
    }
}

/// CRC-16/CCITT-FALSE (poly 0x1021, init 0xFFFF), the `0x8100` sector checksum per
/// `docs/protocols/logitech.md`. Own implementation: the model must not share the driver's.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Store the CRC of a sector in its last 2 bytes (big-endian).
pub fn seal(sector: &mut [u8]) {
    let n = sector.len();
    let crc = crc16(&sector[..n - 2]).to_be_bytes();
    sector[n - 2..].copy_from_slice(&crc);
}

fn crc_ok(sector: &[u8]) -> bool {
    let n = sector.len();
    n >= 4 && crc16(&sector[..n - 2]) == u16::from_be_bytes([sector[n - 2], sector[n - 1]])
}

/// DPI stages of a profile sector (5 little-endian values at offset 3).
pub fn profile_stages(sector: &[u8]) -> [u16; 5] {
    std::array::from_fn(|i| u16::from_le_bytes([sector[3 + i * 2], sector[4 + i * 2]]))
}

/// Factory profile `n` (1-based) in the onboard profile layout.
pub fn factory_profile(spec: &SimMouseSpec, n: u8) -> Vec<u8> {
    let mut s = vec![0xFFu8; spec.sector_size as usize];
    s[0] = REPORT_RATES_MS[(n as usize - 1) % 4]; // report interval (ms)
    s[1] = 1; // default DPI stage
    s[2] = 0; // DPI-shift stage
    let base = 50 * u16::from(n - 1);
    let mut stages = [
        400 + base,
        800 + base,
        1600 + base,
        3200 + base,
        6400 + base,
    ];
    if n == THREE_STAGE_PROFILE {
        // assumption: a DPI stage of 0 marks an unused stage slot (profiles with < 5 stages).
        stages[3] = 0;
        stages[4] = 0;
    }
    for (i, v) in stages.iter().enumerate() {
        s[3 + i * 2..5 + i * 2].copy_from_slice(&v.to_le_bytes());
    }
    s[13..16].copy_from_slice(&[0x00, 0xB4, 0xFF]); // profile colour
    s[16] = 0x00; // power mode
    s[17] = 0x00; // angle snapping off
    // 18..32: reserved + power timeouts left erased (0xFF).
    for (i, b) in FACTORY_BUTTONS
        .iter()
        .take(spec.button_count as usize)
        .enumerate()
    {
        let mut b = *b;
        if n == 1 && i == FOREIGN_MACRO_BUTTON {
            b = [0x00, foreign_macro_sector(spec) as u8, 0x00, 0x00];
        }
        s[32 + i * 4..36 + i * 4].copy_from_slice(&b);
    }
    // 96..160: G-shift bindings left erased (0xFF).
    let name: Vec<u8> = format!("Usine {n}")
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    s[160..160 + name.len()].copy_from_slice(&name);
    // Two 11-byte LED zones: fixed colour, then colour cycle (10 s, 100 %).
    s[208..219].copy_from_slice(&[0x01, 0x00, 0xB4, 0xFF, 0, 0, 0, 0, 0, 0, 0]);
    s[219..230].copy_from_slice(&[0x03, 0, 0, 0, 0, 0, 0x27, 0x10, 0x64, 0, 0]);
    seal(&mut s);
    s
}

/// Sector holding the foreign (G HUB) macro: the first one after the profiles.
pub fn foreign_macro_sector(spec: &SimMouseSpec) -> u16 {
    u16::from(spec.profile_count) + 1
}

fn factory_flash(spec: &SimMouseSpec) -> Vec<u8> {
    let size = spec.sector_size as usize;
    let mut flash = vec![0xFFu8; spec.sector_count as usize * size];
    if !spec.directory_written {
        return flash;
    }
    let dir = &mut flash[..size];
    for i in 0..spec.profile_count {
        let enabled = u8::from(i < FACTORY_ENABLED_PROFILES);
        let e = usize::from(i) * 4;
        dir[e..e + 4].copy_from_slice(&[0x00, i + 1, enabled, 0x00]);
    }
    let t = usize::from(spec.profile_count) * 4;
    dir[t..t + 4].copy_from_slice(&[0xFF, 0xFF, 0x00, 0x00]);
    seal(dir);
    for n in 1..=spec.profile_count {
        let off = spec.sector_offset(u16::from(n));
        flash[off..off + size].copy_from_slice(&factory_profile(spec, n));
    }
    // "A down, 50 ms, A up", as stored by another application (logitech_onboard_macros.md).
    let off = spec.sector_offset(foreign_macro_sector(spec));
    let mac = &mut flash[off..off + size];
    mac[..8].copy_from_slice(&[0x20, 0x04, 0x40, 0x00, 0x32, 0x21, 0x04, 0xFF]);
    seal(mac);
    flash
}

/// An open `0x8100` write session (`memoryAddrWrite` .. `memoryWriteEnd`).
#[derive(Debug, Clone, Copy)]
struct WriteSession {
    sector: u16,
    pos: usize,
    end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Read,
    Write,
}

/// Firmware state.
#[derive(Debug)]
struct Model {
    spec: SimMouseSpec,
    original: Vec<u8>,
    flash: Vec<u8>,
    rom: Vec<Vec<u8>>,
    session: Option<WriteSession>,
    /// `0x8100` mode: 1 = onboard, 2 = host.
    mode: u8,
    current_profile: u16,
    dpi_index: u8,
    dpi: u16,
    report_ms: u8,
    wheel_mode: u8,
    /// Unplugged since the last power-on.
    unplugged: bool,
    /// `Connected(false)` events already accounted for.
    unplugs_seen: usize,
    /// Bumped at each power-on: handles opened before are dead.
    generation: u64,
}

impl Model {
    fn new(spec: SimMouseSpec) -> Self {
        spec.validate();
        let flash = factory_flash(&spec);
        let rom = (1..=spec.rom_profile_count)
            .map(|n| factory_profile(&spec, n))
            .collect();
        let mut m = Self {
            original: flash.clone(),
            flash,
            rom,
            session: None,
            mode: 1,
            current_profile: ROM_BASE + 1,
            dpi_index: 0,
            dpi: DPI_DEFAULT,
            report_ms: 1,
            wheel_mode: spec.wheel_mode,
            unplugged: false,
            unplugs_seen: 0,
            generation: 0,
            spec,
        };
        m.power_on();
        m
    }

    fn size(&self) -> usize {
        self.spec.sector_size as usize
    }

    fn is_rom(&self, addr: u16) -> bool {
        addr > ROM_BASE && addr <= ROM_BASE + u16::from(self.spec.rom_profile_count)
    }

    fn sector(&self, addr: u16) -> Option<&[u8]> {
        if addr < u16::from(self.spec.sector_count) {
            let off = self.spec.sector_offset(addr);
            Some(&self.flash[off..off + self.size()])
        } else if self.is_rom(addr) {
            Some(&self.rom[usize::from(addr - ROM_BASE - 1)])
        } else {
            None
        }
    }

    /// Directory entries `(address, enabled)`, empty when sector 0 has no valid CRC.
    fn directory(&self) -> Vec<(u16, bool)> {
        let Some(d) = self.sector(0).filter(|d| crc_ok(d)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for e in d
            .as_chunks::<4>()
            .0
            .iter()
            .take(usize::from(self.spec.profile_count))
        {
            let addr = u16::from_be_bytes([e[0], e[1]]);
            if addr == 0xFFFF {
                break;
            }
            out.push((addr, e[2] != 0));
        }
        out
    }

    /// Power-on: volatile state back to defaults, open write session lost, old handles dead.
    fn power_on(&mut self) {
        self.generation += 1;
        self.unplugged = false;
        self.session = None;
        self.mode = 1;
        // assumption: the 0x2121 mode is volatile and comes back to its power-on value.
        self.wheel_mode = self.spec.wheel_mode;
        let first = self
            .directory()
            .into_iter()
            .find(|&(a, en)| en && self.sector(a).is_some_and(crc_ok))
            .map(|(a, _)| a)
            .unwrap_or(ROM_BASE + 1);
        self.current_profile = first;
        if self.load_profile(first).is_err() {
            self.current_profile = ROM_BASE + 1;
            let _ = self.load_profile(ROM_BASE + 1);
        }
    }

    /// Apply a stored profile (onboard mode): report rate and default DPI stage.
    fn load_profile(&mut self, addr: u16) -> Result<(), u8> {
        let s = self.sector(addr).ok_or(ERR_INVALID_ARGUMENT)?;
        // assumption: a profile whose CRC is wrong is refused with ERR_HARDWARE.
        if !crc_ok(s) {
            return Err(ERR_HARDWARE);
        }
        let stages = profile_stages(s);
        let idx = s[1].min(4);
        let rate = if REPORT_RATES_MS.contains(&s[0]) {
            s[0]
        } else {
            1
        };
        self.report_ms = rate;
        self.dpi_index = idx;
        self.dpi = if valid_stage(stages[usize::from(idx)]) {
            stages[usize::from(idx)]
        } else {
            stages
                .into_iter()
                .find(|&v| valid_stage(v))
                .unwrap_or(DPI_DEFAULT)
        };
        Ok(())
    }

    fn execute(
        &mut self,
        feat: u16,
        func: u8,
        p: &[u8],
        flash_log: &mut Vec<(usize, usize)>,
    ) -> Result<Vec<u8>, u8> {
        let arg = |i: usize| p.get(i).copied().unwrap_or(0);
        let be = |i: usize| u16::from_be_bytes([arg(i), arg(i + 1)]);
        match (feat, func) {
            // Root: getFeature(id) -> [index, type, version], index 0 = not found.
            (0x0000, 0) => {
                let id = be(0);
                Ok(match FEATURES.iter().position(|f| f.0 == id) {
                    Some(i) => vec![i as u8, FEATURES[i].1, FEATURES[i].2],
                    None => vec![0, 0, 0],
                })
            }
            // Root: getProtocolVersion(0, 0, ping) -> [major, minor, ping].
            (0x0000, 1) => Ok(vec![PROTO_MAJOR, PROTO_MINOR, arg(2)]),
            // FeatureSet: getCount excludes the root feature.
            (0x0001, 0) => Ok(vec![(FEATURES.len() - 1) as u8]),
            (0x0001, 1) => {
                let &(id, ty, ver) = FEATURES
                    .get(usize::from(arg(0)))
                    .ok_or(ERR_INVALID_ARGUMENT)?;
                let id = id.to_be_bytes();
                Ok(vec![id[0], id[1], ty, ver])
            }
            (0x0003, 0) => Ok(vec![1]),
            (0x0003, 1) => {
                if arg(0) != 0 {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                let pid = self.spec.pid.to_be_bytes();
                // [type, prefix x3, number, revision, build BE, active, transport PID BE]
                Ok(vec![
                    0x00, b'M', b'P', b'M', 0x19, 0x01, 0x00, 0x42, 0x01, pid[0], pid[1],
                ])
            }
            (0x0005, 0) => Ok(vec![self.spec.name.len().min(255) as u8]),
            (0x0005, 1) => {
                let name = self.spec.name.as_bytes();
                let i = usize::from(arg(0));
                // assumption: a character index past the end is refused.
                if i >= name.len() {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                Ok(name[i..(i + 16).min(name.len())].to_vec())
            }
            (0x0005, 2) => Ok(vec![3]), // device type: mouse
            (0x2201, 0) => Ok(vec![1]),
            (0x2201, 1..=3) if arg(0) != 0 => Err(ERR_INVALID_ARGUMENT),
            (0x2201, 1) => {
                let (lo, st, hi) = (
                    DPI_MIN.to_be_bytes(),
                    (0xE000 + DPI_STEP).to_be_bytes(),
                    DPI_MAX.to_be_bytes(),
                );
                Ok(vec![0, lo[0], lo[1], st[0], st[1], hi[0], hi[1], 0, 0])
            }
            (0x2201, 2) => {
                let (d, def) = (self.dpi.to_be_bytes(), DPI_DEFAULT.to_be_bytes());
                Ok(vec![0, d[0], d[1], def[0], def[1]])
            }
            (0x2201, 3) => {
                let dpi = be(1);
                // assumption: a value off the advertised range/step is refused, not rounded.
                if !valid_stage(dpi) {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                // assumption: accepted in onboard mode too; the next profile load overrides it.
                self.dpi = dpi;
                Ok(p[..3].to_vec())
            }
            (0x2121, 0) => Ok(vec![8, WHEEL_CAPS, 24, 0x00]),
            (0x2121, 1) => Ok(vec![self.wheel_mode]),
            (0x2121, 2) => {
                let mode = arg(0);
                // assumption: reserved bits set -> invalid argument, nothing changes.
                if mode & WHEEL_MODE_RESERVED != 0 {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                self.wheel_mode = mode;
                Ok(vec![mode])
            }
            (0x2121, 3) => Ok(vec![1]), // ratchet engaged
            (0x8060, 0) => Ok(vec![
                REPORT_RATES_MS
                    .iter()
                    .fold(0u8, |m, &ms| m | (1 << (ms - 1))),
            ]),
            (0x8060, 1) => Ok(vec![self.report_ms]),
            (0x8060, 2) => {
                let ms = arg(0);
                if !REPORT_RATES_MS.contains(&ms) {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                // assumption: accepted in onboard mode too; the next profile load overrides it.
                self.report_ms = ms;
                Ok(vec![ms])
            }
            (0x8100, f) => self.onboard(f, p, flash_log),
            _ => Err(ERR_INVALID_FUNCTION),
        }
    }

    /// `0x8100` Onboard Profiles.
    fn onboard(
        &mut self,
        func: u8,
        p: &[u8],
        flash_log: &mut Vec<(usize, usize)>,
    ) -> Result<Vec<u8>, u8> {
        let arg = |i: usize| p.get(i).copied().unwrap_or(0);
        let be = |i: usize| u16::from_be_bytes([arg(i), arg(i + 1)]);
        let size = self.size();
        match func {
            // getDescription: memory model, profile format, macro format, profile count, ROM
            // profile count, button count, sector count, sector size BE, mechanical layout
            // (G-shift + DPI-shift buttons), various info (corded).
            0x0 => {
                let ss = self.spec.sector_size.to_be_bytes();
                Ok(vec![
                    1,
                    4,
                    1,
                    self.spec.profile_count,
                    self.spec.rom_profile_count,
                    self.spec.button_count,
                    self.spec.sector_count,
                    ss[0],
                    ss[1],
                    0x0A,
                    0x01,
                ])
            }
            // setMode: 0 = no change, 1 = onboard, 2 = host.
            0x1 => {
                match arg(0) {
                    0 => {}
                    1 => {
                        self.mode = 1;
                        // assumption: going back to onboard reloads the current profile.
                        let _ = self.load_profile(self.current_profile);
                    }
                    2 => self.mode = 2,
                    _ => return Err(ERR_INVALID_ARGUMENT),
                }
                Ok(vec![])
            }
            0x2 => Ok(vec![self.mode]),
            // setCurrentProfile(address BE).
            0x3 => {
                let addr = be(0);
                // assumption: the parameter is a profile address listed (and enabled) in the
                // directory, or a ROM address; anything else is refused.
                let listed = self.directory().contains(&(addr, true));
                if !listed && !self.is_rom(addr) {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                if self.mode == 1 {
                    self.load_profile(addr)?;
                }
                self.current_profile = addr;
                Ok(vec![])
            }
            0x4 => Ok(self.current_profile.to_be_bytes().to_vec()),
            // memoryRead(sector BE, offset BE) -> 16 bytes.
            0x5 => {
                let (sector, off) = (be(0), usize::from(be(2)));
                let s = self.sector(sector).ok_or(ERR_INVALID_ARGUMENT)?;
                // assumption: a read crossing the sector end is refused, not truncated.
                if off + 16 > s.len() {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                Ok(s[off..off + 16].to_vec())
            }
            // memoryAddrWrite(sector BE, offset BE, count BE).
            0x6 => {
                // assumption: a second session while one is open answers Busy until
                // memoryWriteEnd or a power cycle.
                if self.session.is_some() {
                    return Err(ERR_BUSY);
                }
                let (sector, off, count) = (be(0), usize::from(be(2)), usize::from(be(4)));
                if sector >= u16::from(self.spec.sector_count) || count == 0 || off + count > size {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                // assumption: flash erases whole sectors, at write start: everything not
                // rewritten afterwards reads 0xFF.
                let base = self.spec.sector_offset(sector);
                self.flash[base..base + size].fill(0xFF);
                flash_log.push((base, size));
                self.session = Some(WriteSession {
                    sector,
                    pos: off,
                    end: off + count,
                });
                Ok(vec![])
            }
            // memoryWrite(16 bytes): committed to flash as it arrives.
            0x7 => {
                // assumption: data without a session, or past the announced count, is refused.
                let mut s = self.session.ok_or(ERR_INVALID_ARGUMENT)?;
                if s.pos >= s.end {
                    return Err(ERR_INVALID_ARGUMENT);
                }
                let n = (s.end - s.pos).min(16);
                let data = p.get(..n).ok_or(ERR_INVALID_ARGUMENT)?;
                let at = self.spec.sector_offset(s.sector) + s.pos;
                self.flash[at..at + n].copy_from_slice(data);
                flash_log.push((at, n));
                s.pos += n;
                self.session = Some(s);
                Ok(vec![])
            }
            // memoryWriteEnd.
            0x8 => {
                // assumption: a short session is closed without complaint (sector stays half
                // written), and the firmware never checks the CRC of what it stores.
                self.session.take().ok_or(ERR_INVALID_ARGUMENT)?;
                Ok(vec![])
            }
            0xB => Ok(vec![self.dpi_index]),
            0xC => {
                let idx = arg(0);
                let s = self.sector(self.current_profile).ok_or(ERR_HARDWARE)?;
                if !crc_ok(s) {
                    return Err(ERR_HARDWARE);
                }
                let stage = profile_stages(s)
                    .get(usize::from(idx))
                    .copied()
                    .filter(|&v| valid_stage(v))
                    .ok_or(ERR_INVALID_ARGUMENT)?;
                self.dpi_index = idx;
                self.dpi = stage;
                Ok(vec![idx])
            }
            _ => Err(ERR_INVALID_FUNCTION),
        }
    }
}

fn valid_stage(dpi: u16) -> bool {
    (DPI_MIN..=DPI_MAX).contains(&dpi) && (dpi - DPI_MIN).is_multiple_of(DPI_STEP)
}

/// Operation name (fault plan / event log) and whether it changes state.
fn op_name(feat: u16, func: u8) -> (String, Kind) {
    use Kind::{Read, Write};
    let (name, kind) = match (feat, func) {
        (0x0000, 0) => ("get_feature", Read),
        (0x0000, 1) => ("ping", Read),
        (0x0001, 0) => ("count", Read),
        (0x0001, 1) => ("get_feature_id", Read),
        (0x0003, 0) => ("entity_count", Read),
        (0x0003, 1) => ("fw_info", Read),
        (0x0005, 0) => ("name_len", Read),
        (0x0005, 1) => ("name", Read),
        (0x0005, 2) => ("device_type", Read),
        (0x2201, 0) => ("sensor_count", Read),
        (0x2201, 1) => ("dpi_list", Read),
        (0x2201, 2) => ("get_dpi", Read),
        (0x2201, 3) => ("set_dpi", Write),
        (0x2121, 0) => ("capability", Read),
        (0x2121, 1) => ("get_mode", Read),
        (0x2121, 2) => ("set_mode", Write),
        (0x2121, 3) => ("ratchet_state", Read),
        (0x8060, 0) => ("rate_list", Read),
        (0x8060, 1) => ("get_rate", Read),
        (0x8060, 2) => ("set_rate", Write),
        (0x8100, 0x0) => ("desc", Read),
        (0x8100, 0x1) => ("set_mode", Write),
        (0x8100, 0x2) => ("get_mode", Read),
        (0x8100, 0x3) => ("set_profile", Write),
        (0x8100, 0x4) => ("get_profile", Read),
        (0x8100, 0x5) => ("read", Read),
        (0x8100, 0x6) => ("write_start", Write),
        (0x8100, 0x7) => ("write_data", Write),
        (0x8100, 0x8) => ("write_end", Write),
        (0x8100, 0xB) => ("get_dpi_index", Read),
        (0x8100, 0xC) => ("set_dpi_index", Write),
        _ => return (format!("hidpp.{feat:04X}.fn{func:X}"), Read),
    };
    (format!("hidpp.{feat:04X}.{name}"), kind)
}

/// HID++ 2.0 answer. assumption: the mouse answers every request with a long report.
fn reply_frame(idx: u8, addr: u8, payload: &[u8]) -> Vec<u8> {
    let mut r = vec![0u8; LONG_LEN];
    r[..4].copy_from_slice(&[REPORT_ID_LONG, WIRED_INDEX, idx, addr]);
    let n = payload.len().min(LONG_LEN - 4);
    r[4..4 + n].copy_from_slice(&payload[..n]);
    r
}

/// HID++ 2.0 error report: `[0x11, index, 0xFF, feature index, fn|sw, code]`.
fn error20_frame(idx: u8, addr: u8, code: u8) -> Vec<u8> {
    let mut r = vec![0u8; LONG_LEN];
    r[..6].copy_from_slice(&[REPORT_ID_LONG, WIRED_INDEX, 0xFF, idx, addr, code]);
    r
}

/// HID++ 1.0 error report (short): `[0x10, index, 0x8F, sub id, address, code, 0]`.
fn error10_frame(sub_id: u8, addr: u8, code: u8) -> Vec<u8> {
    vec![
        REPORT_ID_SHORT,
        WIRED_INDEX,
        HIDPP10_ERROR,
        sub_id,
        addr,
        code,
        0,
    ]
}

fn hid_error(message: &str) -> hidapi::HidError {
    hidapi::HidError::HidApiError {
        message: message.to_string(),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A simulated wired HID++ 2.0 mouse. Cheap to share (`Arc`); every handle opened on it (one per
/// discovery) talks to the same firmware state and flash.
#[derive(Debug)]
pub struct SimLogitechMouse {
    core: SimCore,
    state: Mutex<Model>,
}

impl SimLogitechMouse {
    pub fn new(spec: SimMouseSpec) -> Arc<Self> {
        Arc::new(Self {
            core: SimCore::new(spec.device_id()),
            state: Mutex::new(Model::new(spec)),
        })
    }

    pub fn spec(&self) -> SimMouseSpec {
        lock(&self.state).spec.clone()
    }

    /// Current bytes of a flash or ROM sector.
    pub fn sector(&self, addr: u16) -> Option<Vec<u8>> {
        lock(&self.state).sector(addr).map(<[u8]>::to_vec)
    }

    /// `0x8100` mode: 1 = onboard, 2 = host.
    pub fn onboard_mode(&self) -> u8 {
        lock(&self.state).mode
    }

    pub fn current_profile(&self) -> u16 {
        lock(&self.state).current_profile
    }

    /// DPI the sensor runs at.
    pub fn dpi(&self) -> u16 {
        lock(&self.state).dpi
    }

    pub fn report_interval_ms(&self) -> u8 {
        lock(&self.state).report_ms
    }

    /// `0x2121` mode byte (bit 0 `target`, 1 hi-res, 2 invert, 3 analytics).
    pub fn wheel_mode(&self) -> u8 {
        lock(&self.state).wheel_mode
    }

    /// Open a raw HID handle (as `hidapi::open_path` would).
    pub fn open_hid(self: &Arc<Self>) -> Box<dyn HidIo> {
        let generation = {
            let mut st = lock(&self.state);
            self.sync_replug(&mut st);
            st.generation
        };
        Box::new(SimHid {
            dev: Arc::clone(self),
            generation,
            rx: Mutex::new(VecDeque::new()),
        })
    }

    fn unplug_count(&self) -> usize {
        self.core
            .events()
            .iter()
            .filter(|e| matches!(e, SimEvent::Connected(false)))
            .count()
    }

    fn note_unplug(&self, st: &mut Model) {
        st.unplugged = true;
        st.session = None;
        st.unplugs_seen = self.unplug_count();
    }

    /// Catch an unplug/replug the lab did through [`SimCore::set_connected`] with no I/O in
    /// between, so the mouse powers on again before a new handle is opened.
    fn sync_replug(&self, st: &mut Model) {
        let n = self.unplug_count();
        if n > st.unplugs_seen {
            st.unplugged = true;
        }
        st.unplugs_seen = n;
        if st.unplugged && self.core.is_connected() {
            st.power_on();
        }
    }

    /// The device is plugged and `generation` is still the current power cycle.
    fn check_link(&self, st: &mut Model, generation: u64) -> Result<(), hidapi::HidError> {
        if !self.core.is_connected() {
            self.note_unplug(st);
            return Err(hid_error("périphérique simulé débranché"));
        }
        if st.unplugged {
            st.power_on();
        }
        if generation != st.generation {
            return Err(hid_error("handle HID simulé invalide (appareil rebranché)"));
        }
        Ok(())
    }

    /// One output report: returns the input report the mouse answers, if any.
    fn transact(&self, generation: u64, data: &[u8]) -> Result<Option<Vec<u8>>, hidapi::HidError> {
        let mut st = lock(&self.state);
        self.check_link(&mut st, generation)?;
        let len = match data.first() {
            Some(&REPORT_ID_SHORT) => SHORT_LEN,
            Some(&REPORT_ID_LONG) => LONG_LEN,
            _ => return Err(hid_error("ID de rapport inconnu")),
        };
        // Windows only accepts output reports of the exact declared length.
        if data.len() != len {
            return Err(hid_error("longueur de rapport invalide"));
        }
        // assumption: a corded mouse only answers device index 0xFF; anything else is dropped.
        if data[1] != WIRED_INDEX {
            return Ok(None);
        }
        let (idx, addr, params) = (data[2], data[3], &data[4..]);
        let feature = FEATURES.get(usize::from(idx)).map(|f| f.0);
        let (op, kind) = match feature {
            Some(feat) => op_name(feat, addr >> 4),
            None if (0x80..=0x83).contains(&idx) => ("hidpp10.register".to_string(), Kind::Read),
            None => ("hidpp.invalid_index".to_string(), Kind::Read),
        };
        let fault = self.core.fault_for(&op);
        match fault {
            Some(Fault::IoError) => return Err(hid_error("erreur E/S simulée")),
            Some(Fault::Disconnect) => {
                self.note_unplug(&mut st);
                return Err(hid_error("périphérique simulé débranché"));
            }
            _ => {}
        }
        let mut flash_log = Vec::new();
        let mut reply = match feature {
            Some(feat) => match st.execute(feat, addr >> 4, params, &mut flash_log) {
                Ok(payload) => {
                    self.core.record(match kind {
                        Kind::Read => SimEvent::Read { what: op },
                        Kind::Write => SimEvent::Write { what: op },
                    });
                    reply_frame(idx, addr, &payload)
                }
                Err(code) => error20_frame(idx, addr, code),
            },
            // assumption: a HID++ 2.0-only mouse answers HID++ 1.0 register access
            // (sub-ids 0x80..0x83) with a 1.0 error, ERR_INVALID_SUBID.
            None if (0x80..=0x83).contains(&idx) => error10_frame(idx, addr, ERR10_INVALID_SUBID),
            None => error20_frame(idx, addr, ERR_INVALID_FEATURE_INDEX),
        };
        for (offset, len) in flash_log {
            self.core.record(SimEvent::FlashWrite {
                offset: offset as u32,
                len: len as u32,
            });
        }
        match fault {
            Some(Fault::NoReply) => Ok(None),
            Some(Fault::Corrupt) => {
                corrupt(&mut reply, kind);
                Ok(Some(reply))
            }
            _ => Ok(Some(reply)),
        }
    }
}

/// Garble an answer: a successful read gets wrong data (first payload byte flipped, so a sector
/// chunk fails its CRC); anything else comes back with the wrong function id.
fn corrupt(reply: &mut [u8], kind: Kind) {
    let is_error = reply[2] == 0xFF || reply[2] == HIDPP10_ERROR;
    if kind == Kind::Read && !is_error {
        reply[4] ^= 0xA5;
    } else {
        let fn_byte = if is_error { 4 } else { 3 };
        reply[fn_byte] ^= 0x10;
    }
}

impl SimHardware for SimLogitechMouse {
    fn core(&self) -> &SimCore {
        &self.core
    }

    /// Writable flash sectors `0..sector_count`, concatenated (ROM excluded: read-only).
    fn flash(&self) -> Option<SimFlash> {
        let st = lock(&self.state);
        Some(SimFlash {
            original: st.original.clone(),
            current: st.flash.clone(),
        })
    }
}

/// One open HID handle on a simulated mouse; it receives the answers to its own requests.
struct SimHid {
    dev: Arc<SimLogitechMouse>,
    generation: u64,
    rx: Mutex<VecDeque<Vec<u8>>>,
}

impl HidIo for SimHid {
    fn write(&self, data: &[u8]) -> Result<usize, hidapi::HidError> {
        if let Some(reply) = self.dev.transact(self.generation, data)? {
            lock(&self.rx).push_back(reply);
        }
        Ok(data.len())
    }

    fn read_timeout(&self, buf: &mut [u8], _timeout_ms: i32) -> Result<usize, hidapi::HidError> {
        {
            let mut st = lock(&self.dev.state);
            self.dev.check_link(&mut st, self.generation)?;
        }
        let Some(report) = lock(&self.rx).pop_front() else {
            return Ok(0);
        };
        let n = report.len().min(buf.len());
        buf[..n].copy_from_slice(&report[..n]);
        Ok(n)
    }
}

/// [`LogitechDriver`] over simulated corded mice: same name, flags and device ids. Every
/// `discover()` opens new handles and new device objects on the same simulated mice, and skips
/// the unplugged ones.
pub struct SimLogitechDriver {
    mice: Vec<Arc<SimLogitechMouse>>,
}

impl SimLogitechDriver {
    pub fn new(mice: Vec<Arc<SimLogitechMouse>>) -> Self {
        Self { mice }
    }

    /// Same steps as the real HID probe for a corded mouse: drain, ping on index 0xFF,
    /// enumerate the feature table.
    fn open_transport(mouse: &Arc<SimLogitechMouse>) -> Option<HidppTransport> {
        if !mouse.core.is_connected() {
            return None;
        }
        let spec = mouse.spec();
        let mut t = HidppTransport::from_io(mouse.open_hid(), WIRED_INDEX, true);
        t.vid = LOGITECH_VID;
        t.pid = spec.pid;
        t.product_string = spec.name.clone();
        t.path = format!("sim://logitech/{:04X}/{}", spec.pid, spec.name);
        t.proto_major = 0;
        t.proto_minor = 0;
        t.drain();
        let (major, minor) = t.ping_protocol_version_timeout(90).ok()?;
        t.proto_major = major;
        t.proto_minor = minor;
        t.drain();
        let _ = t.enumerate_features();
        Some(t)
    }
}

impl Driver for SimLogitechDriver {
    fn name(&self) -> &'static str {
        LogitechDriver.name()
    }

    fn usb_vendor_ids(&self) -> &'static [u16] {
        LogitechDriver.usb_vendor_ids()
    }

    fn experimental(&self) -> bool {
        LogitechDriver.experimental()
    }

    fn discover(&self) -> Vec<Box<dyn Device>> {
        let transports = self
            .mice
            .iter()
            .filter_map(Self::open_transport)
            .map(|t| (0xFF00, t))
            .collect();
        LogitechDriver::init_devices(transports)
    }
}

/// One simulated corded mouse and the driver that finds it.
pub fn sim_mouse_bench(spec: SimMouseSpec) -> (Box<dyn Driver>, SimWorld) {
    let mouse = SimLogitechMouse::new(spec);
    let world: SimWorld = vec![mouse.clone() as Arc<dyn SimHardware>];
    (Box::new(SimLogitechDriver::new(vec![mouse])), world)
}

#[cfg(test)]
mod tests;
