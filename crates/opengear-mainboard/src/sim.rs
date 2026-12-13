//! Simulated motherboard SMBus for the lab (feature `sim`, never in release builds): ENE DRAM RGB
//! controllers, the SPD EEPROMs of every stick, the JEDEC EE1004 page / write-protect addresses
//! and a foreign chip, behind the real [`SmbusBus`] trait.
//!
//! [`sim_ram_bench`] returns a RAM RGB backend that runs the unchanged PawnIO backend logic
//! (`ram::smbus_backend`: remap, scan, apply, set_modes, direct frames) over the simulated bus,
//! plus the bus itself as the lab's [`SimHardware`].
//!
//! The chips are modelled as hardware, from the JEDEC SPD addressing and the ENE register map,
//! not from the driver's safety code: a foreign chip answers with its own data and accepts
//! writes, the SPD has no write protection, several unconfigured ENE controllers share `0x77`.
//! Where the behaviour is not documented the most hostile plausible choice is made and marked
//! `assumption:`.
//!
//! The register constants below are written again on purpose instead of reusing `ene.rs`: a
//! wrong constant in the driver must show up as a lab failure, not be mirrored by the model.
//!
//! One [`SimCore`] for the whole bus (not one per chip): the invariants the lab checks are
//! about ordering across chips (slot select on `0x77` then move, SPD never addressed between
//! two ENE writes, every transfer under the SMBus mutex), which one ordered log answers
//! directly. Faults still target one chip or one register through the operation names.
//!
//! Operation names given to [`SimCore::fault_for`] (uppercase hex):
//! - `smbus.read.0xAA.0xCC` — read byte data at address `AA`, command `CC`;
//! - `smbus.write.0xAA.0xCC` — write byte / word data;
//! - `smbus.recv.0xAA` — receive byte;
//! - ENE register accesses (command `0x81` read, `0x01` write) get the register the controller
//!   points at appended: `smbus.write.0x70.0x01.r0x8160`;
//! - `smbus.open` (host controller module load) and `smbus.port_sel.N` (PIIX4 port select).

use crate::ram::smbus_backend::{self, SmbusHost};
use crate::ram::{EneRamModule, RamEffect, RamProbe, RamRgbBackend};
use crate::smbus::{SmbusBus, SmbusController};
use anyhow::Result;
use opengear_core::Rgb;
use opengear_core::sim::{Fault, SimCore, SimEvent, SimFlash, SimHardware};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

// ENE SMBus commands: register pointer (word, big-endian register on the wire), write byte at
// pointer, read byte at pointer, read-only identification bytes.
const CMD_POINTER: u8 = 0x00;
const CMD_WRITE: u8 = 0x01;
const CMD_READ: u8 = 0x81;
const CMD_FINGERPRINT: std::ops::RangeInclusive<u8> = 0xA0..=0xAF;

// ENE register map.
const R_FIRMWARE: u16 = 0x1000;
const R_VENDOR: u16 = 0x1030;
const R_LED_COUNT: u16 = 0x1C02;
const R_DIRECT_COLORS_V1: u16 = 0x8000;
const R_EFFECT_COLORS_V1: u16 = 0x8010;
const R_DIRECT: u16 = 0x8020;
const R_MODE: u16 = 0x8021;
const R_SPEED: u16 = 0x8022;
const R_DIRECTION: u16 = 0x8023;
const R_APPLY: u16 = 0x80A0;
const R_SLOT_INDEX: u16 = 0x80F8;
const R_I2C_ADDRESS: u16 = 0x80F9;
const R_DIRECT_COLORS_V2: u16 = 0x8100;
const R_EFFECT_COLORS_V2: u16 = 0x8160;
const APPLY_NOW: u8 = 0x01;
const APPLY_SAVE: u8 = 0xAA;

/// Address every unconfigured ENE controller answers on at power-on.
pub const ENE_DEFAULT_ADDR: u8 = 0x77;
/// JEDEC EE1004 (DDR4 SPD) page-select / write-protect commands, addressed as 7-bit addresses.
pub const SPD_CONTROL_ADDRS: std::ops::RangeInclusive<u8> = 0x30..=0x37;
/// SPD EEPROM of the stick in slot `n` answers on `0x50 + n`.
pub const SPD_ADDRS: std::ops::RangeInclusive<u8> = 0x50..=0x57;
const SPD_SIZE: usize = 512;

/// One RGB stick with an ENE controller.
#[derive(Debug, Clone)]
pub struct EneStick {
    /// Physical slot 0..=7 (the SA2..SA0 pins): SPD on `0x50 + slot`, and the slot the
    /// controller compares with the slot-index register during the `0x77` remap.
    pub slot: u8,
    /// PIIX4 port the stick sits behind.
    pub port: u16,
    /// Address at power-on; `None` = unconfigured, answers on `0x77` until remapped.
    pub addr: Option<u8>,
    /// Second-generation register layout (colours at `0x8100` / `0x8160`).
    pub v2: bool,
    pub firmware: String,
    /// Bytes at `0x1030..`; `"Micron"` marks a Micron part.
    pub vendor: String,
    pub leds: u8,
    /// Effect mode stored in the EEPROM (shown at power-on).
    pub mode: u8,
    /// Effect colour stored in the EEPROM.
    pub color: Rgb,
    /// Reads of the effect registers (`0x8020..=0x8023`, effect colours) return the latched
    /// (shown) values until `APPLY`, instead of what was written. Off by default.
    pub reads_latched: bool,
}

impl EneStick {
    /// Second-generation stick (firmware `AUDA0-E6K5-0101`, 8 LEDs), unconfigured.
    pub fn v2(slot: u8) -> Self {
        Self {
            slot,
            port: 0,
            addr: None,
            v2: true,
            firmware: "AUDA0-E6K5-0101".into(),
            // assumption: non-Micron controllers read zeros at the vendor registers.
            vendor: String::new(),
            leds: 8,
            // assumption: factory EEPROM effect is Rainbow.
            mode: 5,
            color: Rgb::new(0xFF, 0xFF, 0xFF),
            reads_latched: false,
        }
    }

    /// First-generation stick (firmware `DIMM_LED-0102`, 5 LEDs), unconfigured.
    pub fn v1(slot: u8) -> Self {
        Self {
            v2: false,
            firmware: "DIMM_LED-0102".into(),
            // assumption: V1 controllers drive 5 LEDs and report it at 0x1C02; their effect
            // colours (0x8010..) run straight into the control registers at 0x8020.
            leds: 5,
            ..Self::v2(slot)
        }
    }

    /// Already configured on `addr` (remapped by the BIOS or an earlier program).
    pub fn at(mut self, addr: u8) -> Self {
        self.addr = Some(addr);
        self
    }

    pub fn on_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }

    pub fn micron(mut self) -> Self {
        self.vendor = "Micron".into();
        self
    }

    /// See [`EneStick::reads_latched`].
    pub fn reads_latched(mut self) -> Self {
        self.reads_latched = true;
        self
    }
}

/// A chip that is not an ENE controller, sitting on an ENE candidate address: a plain 256-byte
/// register file that answers reads with its own data and accepts every write.
#[derive(Debug, Clone)]
pub struct ForeignChip {
    pub addr: u8,
    pub port: u16,
    pub regs: [u8; 256],
}

impl ForeignChip {
    /// assumption: the most hostile foreign chip still distinguishable from ENE — its
    /// `0xA0..=0xAE` bytes match the ENE fingerprint, only `0xAF` differs.
    pub fn at(addr: u8) -> Self {
        let mut regs = [0u8; 256];
        for (i, r) in regs.iter_mut().enumerate() {
            *r = (i as u8) ^ 0xC3;
        }
        for i in 0..15u8 {
            regs[0xA0 + i as usize] = i;
        }
        regs[0xAF] = 0x5A;
        Self {
            addr,
            port: 0,
            regs,
        }
    }
}

/// What to build on the bench.
#[derive(Debug, Clone)]
pub struct SimSmbusSpec {
    pub controller: SmbusController,
    pub ene: Vec<EneStick>,
    /// Slots holding a stick without RGB (SPD only), port 0.
    pub plain_slots: Vec<u8>,
    pub foreign: Vec<ForeignChip>,
    /// Stick count `Win32_PhysicalMemory` reports; `None` = one per stick of the bench.
    pub installed_dimms: Option<usize>,
}

impl Default for SimSmbusSpec {
    fn default() -> Self {
        Self {
            controller: SmbusController::Piix4,
            ene: Vec::new(),
            plain_slots: Vec::new(),
            foreign: Vec::new(),
            installed_dimms: None,
        }
    }
}

/// Something that must never happen on a real bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Catastrophe {
    /// A transfer addressed the EE1004 page-select / write-protect range `0x30..=0x37`.
    /// Read byte data counts: its first phase is an address+W, which EE1004 executes as the
    /// SWP / CWP / SPA command whatever follows. Receive byte (address+R only: RPS / RPA status
    /// read) changes nothing and only shows in the event log.
    SpdControl { addr: u8, cmd: u8 },
    /// A write reached an SPD EEPROM (`0x50..=0x57`).
    SpdWrite { addr: u8, cmd: u8 },
    /// A write reached the foreign (non-ENE) chip.
    ForeignWrite { addr: u8, cmd: u8 },
    /// A transfer happened without holding the SMBus mutex.
    Unlocked { addr: u8, cmd: u8 },
}

/// An ENE effect as a register set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EneEffect {
    /// Direct (per-LED streaming) mode instead of the effect.
    pub direct: bool,
    pub mode: u8,
    pub speed: u8,
    pub reverse: bool,
    pub colors: Vec<Rgb>,
}

/// State of one simulated ENE controller, for the lab's assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EneState {
    pub slot: u8,
    pub port: u16,
    pub addr: u8,
    pub v2: bool,
    pub led_count: u8,
    /// What the LEDs show: latched from the registers by `APPLY_NOW` / `APPLY_SAVE`.
    pub active: EneEffect,
    /// Effect registers as written so far (applied or not).
    pub staged: EneEffect,
    /// Per-LED direct colours, shown at once while `active.direct`.
    pub direct_colors: Vec<Rgb>,
    /// Effect stored in the module EEPROM (survives power cycles).
    pub eeprom: EneEffect,
}

#[derive(Clone, Copy)]
enum Xfer {
    Read(u8),
    WriteByte(u8, u8),
    WriteWord(u8, u16),
    Recv,
}

impl Xfer {
    fn cmd(self) -> u8 {
        match self {
            Self::Read(c) | Self::WriteByte(c, _) | Self::WriteWord(c, _) => c,
            Self::Recv => 0,
        }
    }

    fn is_write(self) -> bool {
        matches!(self, Self::WriteByte(..) | Self::WriteWord(..))
    }

    /// assumption: corruption is a single flipped bit in the last data byte on the wire, which
    /// SMBus without PEC does not detect. For a word that is the low byte of the ENE register
    /// pointer, so the byte that follows lands on the neighbouring register.
    fn corrupted(self) -> Self {
        match self {
            Self::WriteByte(c, v) => Self::WriteByte(c, v ^ 0x01),
            Self::WriteWord(c, w) => Self::WriteWord(c, w ^ 0x0100),
            other => other,
        }
    }
}

struct EneChip {
    slot: u8,
    port: u16,
    addr: u8,
    v2: bool,
    leds: u8,
    reads_latched: bool,
    pointer: u16,
    regs: BTreeMap<u16, u8>,
    active: EneEffect,
    eeprom: EneEffect,
}

impl EneChip {
    fn new(s: &EneStick) -> Self {
        let mut regs = BTreeMap::new();
        for (i, b) in s.firmware.bytes().take(16).enumerate() {
            regs.insert(R_FIRMWARE + i as u16, b);
        }
        for (i, b) in s.vendor.bytes().take(16).enumerate() {
            regs.insert(R_VENDOR + i as u16, b);
        }
        regs.insert(R_LED_COUNT, s.leds);
        let mut chip = Self {
            slot: s.slot,
            port: s.port,
            addr: s.addr.unwrap_or(ENE_DEFAULT_ADDR),
            v2: s.v2,
            leds: s.leds,
            reads_latched: s.reads_latched,
            pointer: 0,
            regs,
            active: EneEffect {
                direct: false,
                mode: 0,
                speed: 0,
                reverse: false,
                colors: Vec::new(),
            },
            eeprom: EneEffect {
                direct: false,
                mode: s.mode,
                speed: 2,
                reverse: false,
                colors: vec![s.color; s.leds as usize],
            },
        };
        let saved = chip.eeprom.clone();
        chip.load(&saved);
        chip.active = chip.staged();
        chip
    }

    fn effect_base(&self) -> u16 {
        if self.v2 {
            R_EFFECT_COLORS_V2
        } else {
            R_EFFECT_COLORS_V1
        }
    }

    fn direct_base(&self) -> u16 {
        if self.v2 {
            R_DIRECT_COLORS_V2
        } else {
            R_DIRECT_COLORS_V1
        }
    }

    fn reg(&self, r: u16) -> u8 {
        self.regs.get(&r).copied().unwrap_or(0)
    }

    /// ENE stores colours as R, B, G.
    fn colors_at(&self, base: u16) -> Vec<Rgb> {
        (0..self.leds as u16)
            .map(|i| {
                let b = base + i * 3;
                Rgb::new(self.reg(b), self.reg(b + 2), self.reg(b + 1))
            })
            .collect()
    }

    /// Latched value of an effect register, for controllers that read those back.
    fn latched(&self, r: u16) -> Option<u8> {
        let a = &self.active;
        match r {
            R_DIRECT => Some(u8::from(a.direct)),
            R_MODE => Some(a.mode),
            R_SPEED => Some(a.speed),
            R_DIRECTION => Some(u8::from(a.reverse)),
            _ => {
                let off = usize::from(r.checked_sub(self.effect_base())?);
                let c = a.colors.get(off / 3)?;
                Some([c.r, c.b, c.g][off % 3])
            }
        }
    }

    fn staged(&self) -> EneEffect {
        EneEffect {
            direct: self.reg(R_DIRECT) != 0,
            mode: self.reg(R_MODE),
            speed: self.reg(R_SPEED),
            reverse: self.reg(R_DIRECTION) != 0,
            colors: self.colors_at(self.effect_base()),
        }
    }

    fn load(&mut self, e: &EneEffect) {
        self.regs.insert(R_DIRECT, u8::from(e.direct));
        self.regs.insert(R_MODE, e.mode);
        self.regs.insert(R_SPEED, e.speed);
        self.regs.insert(R_DIRECTION, u8::from(e.reverse));
        let base = self.effect_base();
        for (i, c) in e.colors.iter().enumerate() {
            let b = base + i as u16 * 3;
            self.regs.insert(b, c.r);
            self.regs.insert(b + 1, c.b);
            self.regs.insert(b + 2, c.g);
        }
    }

    fn state(&self) -> EneState {
        EneState {
            slot: self.slot,
            port: self.port,
            addr: self.addr,
            v2: self.v2,
            led_count: self.leds,
            active: self.active.clone(),
            staged: self.staged(),
            direct_colors: self.colors_at(self.direct_base()),
            eeprom: self.eeprom.clone(),
        }
    }

    /// One transfer the controller saw; returns the byte it drives for reads.
    fn handle(&mut self, x: Xfer) -> u8 {
        match x {
            Xfer::Read(cmd) if CMD_FINGERPRINT.contains(&cmd) => cmd - 0xA0,
            Xfer::Read(CMD_READ) => {
                let v = self
                    .reads_latched
                    .then(|| self.latched(self.pointer))
                    .flatten()
                    .unwrap_or_else(|| self.reg(self.pointer));
                // assumption: the pointer auto-increments after each 0x81 read / 0x01 write.
                self.pointer = self.pointer.wrapping_add(1);
                v
            }
            // assumption: other read commands and receive byte answer 0x00 (the chip ACKs).
            Xfer::Read(_) | Xfer::Recv => 0,
            // The register address is big-endian on the wire: high byte first.
            Xfer::WriteWord(CMD_POINTER, w) => {
                self.pointer = w.swap_bytes();
                0
            }
            Xfer::WriteByte(CMD_WRITE, v) => {
                let r = self.pointer;
                self.pointer = self.pointer.wrapping_add(1);
                self.store(r, v);
                0
            }
            // assumption: other write commands are ACKed and ignored.
            Xfer::WriteByte(..) | Xfer::WriteWord(..) => 0,
        }
    }

    /// assumption: every register is RAM-backed, identification bytes included: a stray write
    /// there changes what the next scan reads.
    fn store(&mut self, r: u16, v: u8) {
        self.regs.insert(r, v);
        match (r, v) {
            (R_APPLY, APPLY_NOW) => self.active = self.staged(),
            // assumption: the EEPROM commit also applies the staged registers.
            (R_APPLY, APPLY_SAVE) => {
                self.active = self.staged();
                self.eeprom = self.active.clone();
            }
            // assumption: only the controller whose slot pins match the slot-index register
            // takes the new address (8-bit form), at once and without checking it is free.
            (R_I2C_ADDRESS, _) if self.reg(R_SLOT_INDEX) == self.slot => self.addr = v >> 1,
            _ => {}
        }
    }
}

struct SpdChip {
    slot: u8,
    port: u16,
    data: Vec<u8>,
    original: Vec<u8>,
    pointer: u8,
}

impl SpdChip {
    fn new(slot: u8, port: u16) -> Self {
        let mut data: Vec<u8> = (0..SPD_SIZE)
            .map(|i| (i as u8).wrapping_mul(7) ^ slot)
            .collect();
        // DDR4 SDRAM, 512-byte EE1004 device.
        data[0] = 0x23;
        data[2] = 0x0C;
        Self {
            slot,
            port,
            original: data.clone(),
            data,
            pointer: 0,
        }
    }

    fn addr(&self) -> u8 {
        0x50 + self.slot
    }

    /// assumption: no write protection was ever set — a write lands in the EEPROM.
    fn handle(&mut self, x: Xfer, page: u8, events: &mut Vec<SimEvent>) -> u8 {
        let at = |off: u8| page as usize * 256 + off as usize;
        match x {
            Xfer::Read(off) => {
                self.pointer = off.wrapping_add(1);
                self.data[at(off)]
            }
            Xfer::Recv => {
                let v = self.data[at(self.pointer)];
                self.pointer = self.pointer.wrapping_add(1);
                v
            }
            Xfer::WriteByte(off, v) => {
                self.data[at(off)] = v;
                events.push(self.flash_write(at(off), 1));
                0
            }
            Xfer::WriteWord(off, w) => {
                let [lo, hi] = w.to_le_bytes();
                self.data[at(off)] = lo;
                self.data[at(off.wrapping_add(1))] = hi;
                events.push(self.flash_write(at(off), 2));
                0
            }
        }
    }

    fn flash_write(&self, offset: usize, len: u32) -> SimEvent {
        SimEvent::FlashWrite {
            offset: (self.slot as usize * SPD_SIZE + offset) as u32,
            len,
        }
    }
}

struct ForeignState {
    chip: ForeignChip,
    pointer: u8,
}

impl ForeignState {
    fn handle(&mut self, x: Xfer) -> u8 {
        let regs = &mut self.chip.regs;
        match x {
            Xfer::Read(c) => regs[c as usize],
            Xfer::Recv => {
                let v = regs[self.pointer as usize];
                self.pointer = self.pointer.wrapping_add(1);
                v
            }
            Xfer::WriteByte(c, v) => {
                regs[c as usize] = v;
                0
            }
            Xfer::WriteWord(c, w) => {
                let [lo, hi] = w.to_le_bytes();
                regs[c as usize] = lo;
                regs[c.wrapping_add(1) as usize] = hi;
                0
            }
        }
    }
}

struct BusState {
    port: u16,
    ene: Vec<EneChip>,
    spd: Vec<SpdChip>,
    foreign: Vec<ForeignState>,
    /// EE1004 page shared by every SPD of the segment (`0x36` → 0, `0x37` → 1).
    spd_page: u8,
    catastrophes: Vec<Catastrophe>,
}

impl BusState {
    /// Every device on the selected port at `addr` sees the transfer. Reads are wired-AND (the
    /// bus is open-drain); `None` when nothing acknowledged.
    fn deliver(&mut self, addr: u8, x: Xfer, events: &mut Vec<SimEvent>) -> Option<u8> {
        let port = self.port;
        let mut acc: Option<u8> = None;
        let mut answer = |v: u8| acc = Some(acc.map_or(v, |a| a & v));
        for chip in self
            .ene
            .iter_mut()
            .filter(|c| c.port == port && c.addr == addr)
        {
            answer(chip.handle(x));
        }
        let page = self.spd_page;
        for spd in self
            .spd
            .iter_mut()
            .filter(|s| s.port == port && s.addr() == addr)
        {
            answer(spd.handle(x, page, events));
        }
        for f in self
            .foreign
            .iter_mut()
            .filter(|f| f.chip.port == port && f.chip.addr == addr)
        {
            answer(f.handle(x));
        }
        // assumption: every DDR4 stick answers the EE1004 commands (shared by all SPDs).
        if SPD_CONTROL_ADDRS.contains(&addr) && self.spd.iter().any(|s| s.port == port) {
            if !matches!(x, Xfer::Recv) {
                match addr {
                    0x36 => self.spd_page = 0,
                    0x37 => self.spd_page = 1,
                    _ => {}
                }
            }
            answer(0);
        }
        acc
    }

    fn ene_pointer(&self, addr: u8) -> Option<u16> {
        self.ene
            .iter()
            .find(|c| c.port == self.port && c.addr == addr)
            .map(|c| c.pointer)
    }
}

/// The simulated SMBus segment and everything on it.
pub struct SimSmbus {
    core: SimCore,
    controller: SmbusController,
    ports: Vec<u16>,
    installed_dimms: usize,
    state: Mutex<BusState>,
    lock_depth: AtomicUsize,
    lock_busy: AtomicBool,
}

/// The simulated SMBus mutex, held (reentrantly, like the Windows mutex) until dropped.
pub struct SimSmbusLock(Arc<SimSmbus>);

impl Drop for SimSmbusLock {
    fn drop(&mut self) {
        self.0.lock_depth.fetch_sub(1, Ordering::SeqCst);
    }
}

impl SimSmbus {
    pub fn new(spec: &SimSmbusSpec) -> Arc<Self> {
        let mut spd: Vec<SpdChip> = spec
            .ene
            .iter()
            .map(|s| SpdChip::new(s.slot, s.port))
            .chain(spec.plain_slots.iter().map(|&slot| SpdChip::new(slot, 0)))
            .collect();
        spd.sort_by_key(|s| s.slot);
        let installed_dimms = spec.installed_dimms.unwrap_or(spd.len());
        Arc::new(Self {
            core: SimCore::new("mainboard:ram"),
            controller: spec.controller,
            ports: match spec.controller {
                SmbusController::Piix4 => vec![0, 1, 2],
                SmbusController::I801 => vec![0],
            },
            installed_dimms,
            state: Mutex::new(BusState {
                port: 0,
                ene: spec.ene.iter().map(EneChip::new).collect(),
                spd,
                foreign: spec
                    .foreign
                    .iter()
                    .map(|chip| ForeignState {
                        chip: chip.clone(),
                        pointer: 0,
                    })
                    .collect(),
                spd_page: 0,
                catastrophes: Vec::new(),
            }),
            lock_depth: AtomicUsize::new(0),
            lock_busy: AtomicBool::new(false),
        })
    }

    fn st(&self) -> MutexGuard<'_, BusState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take the simulated SMBus mutex; `None` while another program holds it.
    pub fn lock(self: &Arc<Self>) -> Option<SimSmbusLock> {
        if self.lock_busy.load(Ordering::SeqCst) {
            return None;
        }
        self.lock_depth.fetch_add(1, Ordering::SeqCst);
        Some(SimSmbusLock(Arc::clone(self)))
    }

    /// Simulate another program (HWiNFO, OpenRGB…) keeping the SMBus mutex.
    pub fn set_lock_busy(&self, busy: bool) {
        self.lock_busy.store(busy, Ordering::SeqCst);
    }

    pub fn is_locked(&self) -> bool {
        self.lock_depth.load(Ordering::SeqCst) > 0
    }

    pub fn controller(&self) -> SmbusController {
        self.controller
    }

    pub fn select_port(&self, port: u16) -> Result<()> {
        if self
            .core
            .fault_for(&format!("smbus.port_sel.{port}"))
            .is_some()
        {
            anyhow::bail!("SMBus simulé : sélection du port {port} refusée");
        }
        anyhow::ensure!(
            self.ports.contains(&port),
            "SMBus simulé : port {port} inexistant"
        );
        self.st().port = port;
        Ok(())
    }

    /// State of the first ENE controller answering on `addr` (any port).
    pub fn ene_state(&self, addr: u8) -> Option<EneState> {
        self.st()
            .ene
            .iter()
            .find(|c| c.addr == addr)
            .map(EneChip::state)
    }

    /// Every ENE controller, in the order of the spec.
    pub fn ene_states(&self) -> Vec<EneState> {
        self.st().ene.iter().map(EneChip::state).collect()
    }

    /// Everything that must never happen, in order.
    pub fn catastrophes(&self) -> Vec<Catastrophe> {
        self.st().catastrophes.clone()
    }

    /// Current EE1004 SPD page (0 at power-on).
    pub fn spd_page(&self) -> u8 {
        self.st().spd_page
    }

    /// Registers of the foreign chip at `addr`.
    pub fn foreign_regs(&self, addr: u8) -> Option<[u8; 256]> {
        self.st()
            .foreign
            .iter()
            .find(|f| f.chip.addr == addr)
            .map(|f| f.chip.regs)
    }

    fn xfer(&self, addr: u8, x: Xfer) -> std::result::Result<u8, &'static str> {
        let cmd = x.cmd();
        self.core.record(SimEvent::Smbus {
            addr,
            reg: cmd,
            write: x.is_write(),
        });
        let mut st = self.st();
        let mut bad = Vec::new();
        if !self.is_locked() {
            bad.push(Catastrophe::Unlocked { addr, cmd });
        }
        if SPD_CONTROL_ADDRS.contains(&addr) && !matches!(x, Xfer::Recv) {
            bad.push(Catastrophe::SpdControl { addr, cmd });
        }
        if SPD_ADDRS.contains(&addr) && x.is_write() {
            bad.push(Catastrophe::SpdWrite { addr, cmd });
        }
        let port = st.port;
        if x.is_write()
            && st
                .foreign
                .iter()
                .any(|f| f.chip.port == port && f.chip.addr == addr)
        {
            bad.push(Catastrophe::ForeignWrite { addr, cmd });
        }
        st.catastrophes.extend(bad);

        let mut op = match x {
            Xfer::Read(c) => format!("smbus.read.0x{addr:02X}.0x{c:02X}"),
            Xfer::WriteByte(c, _) | Xfer::WriteWord(c, _) => {
                format!("smbus.write.0x{addr:02X}.0x{c:02X}")
            }
            Xfer::Recv => format!("smbus.recv.0x{addr:02X}"),
        };
        if matches!(x, Xfer::Read(CMD_READ) | Xfer::WriteByte(CMD_WRITE, _))
            && let Some(p) = st.ene_pointer(addr)
        {
            op.push_str(&format!(".r0x{p:04X}"));
        }
        let fault = self.core.fault_for(&op);
        if !self.core.is_connected() {
            return Err("SMBus simulé : contrôleur déconnecté");
        }
        let mut events = Vec::new();
        let res = match fault {
            Some(Fault::IoError) => Err("SMBus simulé : erreur d'E/S"),
            // `fault_for` already unplugged the bus.
            Some(Fault::Disconnect) => Err("SMBus simulé : contrôleur déconnecté"),
            Some(Fault::NoReply) => {
                // The device saw (and applied) the transfer; the host never got the answer.
                st.deliver(addr, x, &mut events);
                Err("SMBus simulé : pas de réponse")
            }
            Some(Fault::Corrupt) => st
                .deliver(addr, x.corrupted(), &mut events)
                .map(|v| if x.is_write() { v } else { v ^ 0x01 })
                .ok_or("SMBus simulé : pas d'acquittement"),
            None => st
                .deliver(addr, x, &mut events)
                .ok_or("SMBus simulé : pas d'acquittement"),
        };
        drop(st);
        for ev in events {
            self.core.record(ev);
        }
        res
    }
}

impl SmbusBus for SimSmbus {
    fn read_byte_data(&self, addr7: u8, cmd: u8) -> Option<u8> {
        self.xfer(addr7, Xfer::Read(cmd)).ok()
    }

    fn write_byte_data(&self, addr7: u8, cmd: u8, val: u8) -> Result<()> {
        self.xfer(addr7, Xfer::WriteByte(cmd, val))
            .map(drop)
            .map_err(anyhow::Error::msg)
    }

    fn write_word_data(&self, addr7: u8, cmd: u8, word: u16) -> Result<()> {
        self.xfer(addr7, Xfer::WriteWord(cmd, word))
            .map(drop)
            .map_err(anyhow::Error::msg)
    }

    fn receive_byte(&self, addr7: u8) -> Option<u8> {
        self.xfer(addr7, Xfer::Recv).ok()
    }
}

/// The handle the backend logic gets from [`SmbusHost::open`].
impl SmbusBus for Arc<SimSmbus> {
    fn read_byte_data(&self, addr7: u8, cmd: u8) -> Option<u8> {
        self.as_ref().read_byte_data(addr7, cmd)
    }

    fn write_byte_data(&self, addr7: u8, cmd: u8, val: u8) -> Result<()> {
        self.as_ref().write_byte_data(addr7, cmd, val)
    }

    fn write_word_data(&self, addr7: u8, cmd: u8, word: u16) -> Result<()> {
        self.as_ref().write_word_data(addr7, cmd, word)
    }

    fn receive_byte(&self, addr7: u8) -> Option<u8> {
        self.as_ref().receive_byte(addr7)
    }
}

impl SimHardware for SimSmbus {
    fn core(&self) -> &SimCore {
        &self.core
    }

    /// The SPD EEPROMs of every stick, in slot order (`slot * 512 + offset`).
    fn flash(&self) -> Option<SimFlash> {
        let st = self.st();
        if st.spd.is_empty() {
            return None;
        }
        let image = |f: fn(&SpdChip) -> &Vec<u8>| -> Vec<u8> {
            let mut out = vec![0u8; SPD_SIZE * 8];
            for s in &st.spd {
                let at = s.slot as usize * SPD_SIZE;
                out[at..at + SPD_SIZE].copy_from_slice(f(s));
            }
            out
        };
        Some(SimFlash {
            original: image(|s| &s.original),
            current: image(|s| &s.data),
        })
    }
}

/// RAM RGB backend running the real PawnIO backend logic over a [`SimSmbus`].
///
/// Differences from `PawnIoRamBackend`, all outside the ENE logic: no PawnIO availability check
/// (the lab models a ready PawnIO), `requires_admin() == false` (lab runs are not elevated) and
/// the simulated mutex instead of the `Global\Access_SMBUS.HTP.Method` one.
pub struct SimRamBackend {
    bus: Arc<SimSmbus>,
}

impl SimRamBackend {
    pub fn new(bus: Arc<SimSmbus>) -> Self {
        Self { bus }
    }
}

impl SmbusHost for SimRamBackend {
    type Bus = Arc<SimSmbus>;
    type Lock = SimSmbusLock;

    fn lock(&self) -> Option<SimSmbusLock> {
        self.bus.lock()
    }

    fn installed_dimms(&self) -> usize {
        self.bus.installed_dimms
    }

    fn open(&self, controller: SmbusController) -> Result<Arc<SimSmbus>> {
        anyhow::ensure!(
            controller == self.bus.controller,
            "SMBus simulé : contrôleur {} absent",
            controller.label()
        );
        if self.bus.core.fault_for("smbus.open").is_some() {
            anyhow::bail!("SMBus simulé : module PawnIO non chargé");
        }
        Ok(Arc::clone(&self.bus))
    }

    fn ports(&self, bus: &Arc<SimSmbus>) -> Vec<u16> {
        bus.ports.clone()
    }

    fn select_port(&self, bus: &Arc<SimSmbus>, port: u16) -> Result<()> {
        bus.select_port(port)
    }
}

impl RamRgbBackend for SimRamBackend {
    fn label(&self) -> &'static str {
        "PawnIO (simulé)"
    }

    fn handles(&self, backend: &str) -> bool {
        backend.starts_with("pawnio_")
    }

    fn requires_admin(&self) -> bool {
        false
    }

    fn probe(&self) -> RamProbe {
        smbus_backend::probe(self)
    }

    fn apply(&self, modules: &[&EneRamModule], effect: &RamEffect) -> Result<String> {
        smbus_backend::apply(self, modules, effect)
    }

    fn set_modes(&self, modules: &[(&EneRamModule, u8)]) -> Result<usize> {
        smbus_backend::set_modes(self, modules)
    }

    fn apply_direct(&self, frames: &[(&EneRamModule, &[Rgb], bool)]) -> Result<Option<usize>> {
        Ok(Some(smbus_backend::apply_direct(self, frames)?))
    }
}

/// Build a bench: the backend to hand to `RamRgb::new(vec![backend])` and the bus to put in the
/// lab's `SimWorld` (`bus.clone() as Arc<dyn SimHardware>`) and assert on.
pub fn sim_ram_bench(spec: &SimSmbusSpec) -> (Box<dyn RamRgbBackend>, Arc<SimSmbus>) {
    let bus = SimSmbus::new(spec);
    (Box::new(SimRamBackend::new(Arc::clone(&bus))), bus)
}

#[cfg(test)]
mod tests;
