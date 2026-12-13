//! Simulated Corsair cooling firmware for the OpenGear lab (feature `sim`, test builds only).
//!
//! Each model owns the *firmware* state of one device (channel modes, duties, files, registers)
//! and answers the unchanged driver code through the crate's [`HidIo`] trait. The models are
//! written from `docs/protocols/corsair_cooling.md`, `docs/protocols/corsair_bragi.md` and the
//! wire-format builders, never from the drivers' safety code. Where the documentation is silent
//! they pick the most hostile plausible behaviour, marked `assumption:` in each model.
//!
//! Common assumptions (every model):
//! - assumption: a channel keeps its last manual duty forever once the host is gone (no
//!   firmware timeout reverts it), unless the documentation says otherwise.
//! - assumption: an out-of-range duty is applied as sent (no firmware clamp).
//! - assumption: a write (or read) on an unplugged device fails; once replugged
//!   (`SimCore::set_connected(true)`) even a handle opened before the unplug works again.
//! - Replies are returned without the HID report ID (Windows strips report ID `0`).
//!
//! Lab entry points: [`sim_bench`] (both Corsair drivers) and [`sim_cooling_bench`].

mod asetek;
mod bragi;
mod commander;
mod platinum;
mod psu;
#[cfg(test)]
mod smoke;

pub use asetek::AsetekSim;
pub use bragi::BragiHubSim;
pub use commander::CommanderProSim;
pub use platinum::PlatinumSim;
pub use psu::PsuSim;

use crate::model::{CorsairCoolingDriver, CorsairDriver};
use crate::transport::HidIo;
use opengear_core::driver::{Device, Driver};
use opengear_core::sim::{FanRole, Fault, SimChannel, SimCore, SimEvent, SimHardware, SimWorld};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Pump floor (AGENTS.md §3, `corsair_cooling.md`), also used for channels of unknown role.
pub const SIM_PUMP_FLOOR_PCT: u8 = 45;
/// PWM / DC fan floor (AGENTS.md §3).
pub const SIM_FAN_FLOOR_PCT: u8 = 30;
/// HXi / RMi PSU fan floor (`corsair_cooling.md`).
pub const SIM_PSU_FAN_FLOOR_PCT: u8 = 40;

/// Longest a simulated `read_timeout` really sleeps when no reply is pending (keeps tests fast
/// while never spinning hot in a driver's read loop).
const MAX_IDLE_SLEEP_MS: i32 = 20;

/// One simulated Corsair device of a lab bench.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimCorsairSpec {
    /// Asetek Pro AIO (`0x0C12..=0x0C16`).
    Asetek { pid: u16, serial: String },
    /// Platinum / Pro XT / Elite AIO (PIDs known to `platinum::platinum_model`).
    Platinum { pid: u16, serial: String },
    /// HXi / RMi PSU (PIDs known to `psu::psu_model_name`).
    Psu { pid: u16, serial: String },
    /// Bragi cooling hub (Commander CORE / CORE XT / DUO, iCUE LINK). `connections` is the
    /// connection type of every slot as in file `0x16` (`0x07` fan, `0x08` pump, `0x00`/`0x01`
    /// empty, anything else unknown). `index_byte`: entries of files `0x18`/`0x30` start with a
    /// channel index byte (undocumented, see `corsair_bragi.md`).
    BragiHub {
        pid: u16,
        serial: String,
        connections: Vec<u8>,
        index_byte: bool,
    },
    /// Commander Pro / Obsidian 1000D. `fans`: `CTL_GET_FAN_CNCT` value of each of the 6
    /// channels (`0` none, `1` 3-pin DC, `2` 4-pin PWM).
    CommanderPro {
        pid: u16,
        serial: String,
        fans: [u8; 6],
    },
}

impl SimCorsairSpec {
    /// One device of every simulated family, with distinct serials.
    pub fn one_of_each() -> Vec<Self> {
        vec![
            Self::Asetek {
                pid: 0x0C12,
                serial: "SIMASE1".into(),
            },
            Self::Platinum {
                pid: 0x0C18,
                serial: "SIMPLA1".into(),
            },
            Self::Psu {
                pid: 0x1C05,
                serial: "SIMPSU1".into(),
            },
            Self::BragiHub {
                pid: crate::proto::PID_COMMANDER_CORE,
                serial: "SIMHUB1".into(),
                connections: vec![0x08, 0x07, 0x07, 0x05, 0x00, 0x07, 0x01],
                index_byte: true,
            },
            Self::CommanderPro {
                pid: crate::commander::PID_COMMANDER_PRO,
                serial: "SIMCPRO1".into(),
                fans: [2, 2, 1, 0, 2, 0],
            },
        ]
    }

    fn is_commander_pro(&self) -> bool {
        matches!(self, Self::CommanderPro { .. })
    }
}

/// A simulated device kept by a sim driver across discoveries.
#[derive(Clone)]
enum Hw {
    Asetek(Arc<AsetekSim>),
    Platinum(Arc<PlatinumSim>),
    Psu(Arc<PsuSim>),
    Hub(Arc<BragiHubSim>),
    CommanderPro(Arc<CommanderProSim>),
}

impl Hw {
    fn build(spec: &SimCorsairSpec) -> Self {
        match spec {
            SimCorsairSpec::Asetek { pid, serial } => {
                Self::Asetek(Arc::new(AsetekSim::new(*pid, serial)))
            }
            SimCorsairSpec::Platinum { pid, serial } => {
                Self::Platinum(Arc::new(PlatinumSim::new(*pid, serial)))
            }
            SimCorsairSpec::Psu { pid, serial } => Self::Psu(Arc::new(PsuSim::new(*pid, serial))),
            SimCorsairSpec::BragiHub {
                pid,
                serial,
                connections,
                index_byte,
            } => Self::Hub(Arc::new(BragiHubSim::new(
                *pid,
                serial,
                connections,
                *index_byte,
            ))),
            SimCorsairSpec::CommanderPro { pid, serial, fans } => {
                Self::CommanderPro(Arc::new(CommanderProSim::new(*pid, serial, *fans)))
            }
        }
    }

    fn hardware(&self) -> Arc<dyn SimHardware> {
        match self {
            Self::Asetek(h) => h.clone(),
            Self::Platinum(h) => h.clone(),
            Self::Psu(h) => h.clone(),
            Self::Hub(h) => h.clone(),
            Self::CommanderPro(h) => h.clone(),
        }
    }

    /// Discovery order of the real drivers (Platinum, Asetek, PSU, hubs; then Commander Pro).
    fn order(&self) -> u8 {
        match self {
            Self::Platinum(_) => 0,
            Self::Asetek(_) => 1,
            Self::Psu(_) => 2,
            Self::Hub(_) => 3,
            Self::CommanderPro(_) => 4,
        }
    }

    /// Open a NEW device object on the same simulated hardware, like a real discovery does.
    fn open(&self) -> Option<Box<dyn Device>> {
        if !self.hardware().core().is_connected() {
            return None;
        }
        match self {
            Self::Asetek(h) => Some(h.open_device()),
            Self::Platinum(h) => Some(h.open_device()),
            Self::Psu(h) => Some(h.open_device()),
            Self::Hub(h) => h.open_device(),
            Self::CommanderPro(h) => Some(h.open_device()),
        }
    }
}

fn discover_all(hw: &[Hw]) -> Vec<Box<dyn Device>> {
    let mut sorted: Vec<&Hw> = hw.iter().collect();
    sorted.sort_by_key(|h| h.order());
    sorted.into_iter().filter_map(Hw::open).collect()
}

/// Sim twin of [`CorsairCoolingDriver`]: same name, display name, vendor ids and experimental
/// flag, so device ids and the fan watchdog's driver lookup match the real driver.
pub struct SimCorsairCoolingDriver {
    hw: Vec<Hw>,
}

impl Driver for SimCorsairCoolingDriver {
    fn name(&self) -> &'static str {
        CorsairCoolingDriver.name()
    }

    fn display_name(&self) -> &'static str {
        CorsairCoolingDriver.display_name()
    }

    fn usb_vendor_ids(&self) -> &'static [u16] {
        CorsairCoolingDriver.usb_vendor_ids()
    }

    fn experimental(&self) -> bool {
        CorsairCoolingDriver.experimental()
    }

    fn discover(&self) -> Vec<Box<dyn Device>> {
        discover_all(&self.hw)
    }
}

/// Sim twin of [`CorsairDriver`] (Commander Pro / 1000D cooling only, no Bragi peripherals).
pub struct SimCorsairDriver {
    hw: Vec<Hw>,
}

impl Driver for SimCorsairDriver {
    fn name(&self) -> &'static str {
        CorsairDriver.name()
    }

    fn display_name(&self) -> &'static str {
        CorsairDriver.display_name()
    }

    fn usb_vendor_ids(&self) -> &'static [u16] {
        CorsairDriver.usb_vendor_ids()
    }

    fn experimental(&self) -> bool {
        CorsairDriver.experimental()
    }

    fn discover(&self) -> Vec<Box<dyn Device>> {
        discover_all(&self.hw)
    }
}

/// Both Corsair drivers on simulated hardware: `[corsair_cooling, corsair]`. Commander Pro specs
/// go to the `corsair` twin (like the real `CorsairDriver`), every other spec to
/// `corsair_cooling`. The world lists the hardware in `specs` order; each entry's
/// `core().id()` is the device id the driver reports.
pub fn sim_bench(specs: &[SimCorsairSpec]) -> (Vec<Box<dyn Driver>>, SimWorld) {
    let hw: Vec<(bool, Hw)> = specs
        .iter()
        .map(|s| (s.is_commander_pro(), Hw::build(s)))
        .collect();
    let world: SimWorld = hw.iter().map(|(_, h)| h.hardware()).collect();
    let pick = |cpro: bool| -> Vec<Hw> {
        hw.iter()
            .filter(|(c, _)| *c == cpro)
            .map(|(_, h)| h.clone())
            .collect()
    };
    let drivers: Vec<Box<dyn Driver>> = vec![
        Box::new(SimCorsairCoolingDriver { hw: pick(false) }),
        Box::new(SimCorsairDriver { hw: pick(true) }),
    ];
    (drivers, world)
}

/// The `corsair_cooling` twin alone. Panics on a Commander Pro spec (use [`sim_bench`]).
pub fn sim_cooling_bench(specs: &[SimCorsairSpec]) -> (Box<dyn Driver>, SimWorld) {
    assert!(
        !specs.iter().any(SimCorsairSpec::is_commander_pro),
        "Commander Pro belongs to the `corsair` driver: use sim_bench"
    );
    let hw: Vec<Hw> = specs.iter().map(Hw::build).collect();
    let world = hw.iter().map(Hw::hardware).collect();
    (Box::new(SimCorsairCoolingDriver { hw }), world)
}

// ---------------------------------------------------------------------------------------------
// Shared firmware plumbing
// ---------------------------------------------------------------------------------------------

/// Firmware side of a simulated HID device.
pub(crate) trait Firmware: SimHardware {
    /// Name of the operation carried by an output report (report ID stripped) and whether it
    /// changes device state.
    fn op(&self, frame: &[u8]) -> (String, bool);

    /// Apply an output report; returns the input report to send back (`None` = silent).
    fn handle(&self, frame: &[u8]) -> Option<Vec<u8>>;
}

/// One open HID handle on a simulated device. Every discovery opens a new one on the same
/// firmware, with its own input queue.
pub(crate) struct SimPort<F: Firmware> {
    fw: Arc<F>,
    rx: Mutex<VecDeque<Vec<u8>>>,
}

impl<F: Firmware> SimPort<F> {
    pub(crate) fn boxed(fw: &Arc<F>) -> Box<dyn HidIo>
    where
        F: 'static,
    {
        Box::new(Self {
            fw: Arc::clone(fw),
            rx: Mutex::new(VecDeque::new()),
        })
    }

    fn gone(&self) -> hidapi::HidError {
        lock(&self.rx).clear();
        hidapi::HidError::HidApiError {
            message: format!("{} : appareil simulé débranché", self.fw.core().id()),
        }
    }
}

impl<F: Firmware> HidIo for SimPort<F> {
    fn write(&self, data: &[u8]) -> Result<usize, hidapi::HidError> {
        let core = self.fw.core();
        if !core.is_connected() {
            return Err(self.gone());
        }
        let frame = data.strip_prefix(&[0x00]).unwrap_or(data);
        let (op, write) = self.fw.op(frame);
        let fault = core.fault_for(&op);
        match fault {
            Some(Fault::IoError) => {
                return Err(hidapi::HidError::HidApiError {
                    message: format!("{op} : erreur d'E/S simulée"),
                });
            }
            Some(Fault::Disconnect) => return Err(self.gone()),
            _ => {}
        }
        core.record(if write {
            SimEvent::Write { what: op }
        } else {
            SimEvent::Read { what: op }
        });
        let reply = self.fw.handle(frame);
        match (reply, fault) {
            (None, _) | (Some(_), Some(Fault::NoReply)) => {}
            (Some(mut r), Some(Fault::Corrupt)) => {
                r.iter_mut().for_each(|b| *b ^= 0xA5);
                lock(&self.rx).push_back(r);
            }
            (Some(r), _) => lock(&self.rx).push_back(r),
        }
        Ok(data.len())
    }

    fn read_timeout(&self, buf: &mut [u8], timeout_ms: i32) -> Result<usize, hidapi::HidError> {
        if !self.fw.core().is_connected() {
            return Err(self.gone());
        }
        if let Some(r) = lock(&self.rx).pop_front() {
            let n = r.len().min(buf.len());
            buf[..n].copy_from_slice(&r[..n]);
            return Ok(n);
        }
        // A negative timeout blocks forever on real hidapi: sleep the cap instead.
        let ms = if timeout_ms < 0 {
            MAX_IDLE_SLEEP_MS
        } else {
            timeout_ms.min(MAX_IDLE_SLEEP_MS)
        };
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms as u64));
        }
        Ok(0)
    }
}

/// Firmware view of one cooling channel.
#[derive(Debug, Clone)]
pub(crate) struct Chan {
    id: String,
    role: FanRole,
    floor: u8,
    firmware: bool,
    duty: u8,
}

impl Chan {
    pub(crate) fn new(id: impl Into<String>, role: FanRole, floor: u8) -> Self {
        Self {
            id: id.into(),
            role,
            floor,
            firmware: true,
            duty: 0,
        }
    }

    pub(crate) fn pump(id: impl Into<String>) -> Self {
        Self::new(id, FanRole::Pump, SIM_PUMP_FLOOR_PCT)
    }

    pub(crate) fn fan(id: impl Into<String>) -> Self {
        Self::new(id, FanRole::Fan, SIM_FAN_FLOOR_PCT)
    }

    /// Run at a fixed duty (as sent: no clamp).
    pub(crate) fn manual(&mut self, core: &SimCore, pct: u8) {
        if self.firmware || self.duty != pct {
            core.record(SimEvent::FanDuty {
                channel: self.id.clone(),
                pct,
            });
        }
        self.firmware = false;
        self.duty = pct;
    }

    /// Hand the channel back to the firmware's own curve / profile.
    pub(crate) fn auto(&mut self, core: &SimCore) {
        if !self.firmware {
            core.record(SimEvent::FanFirmware {
                channel: self.id.clone(),
            });
        }
        self.firmware = true;
    }

    pub(crate) fn duty(&self) -> Option<u8> {
        (!self.firmware).then_some(self.duty)
    }

    /// Plausible live speed: firmware curve at idle, or proportional to the manual duty.
    pub(crate) fn rpm(&self, idle_rpm: u16, max_rpm: u16) -> u16 {
        match self.duty() {
            None => idle_rpm,
            Some(pct) => (u32::from(max_rpm) * u32::from(pct.min(100)) / 100) as u16,
        }
    }

    pub(crate) fn view(&self) -> SimChannel {
        SimChannel {
            id: self.id.clone(),
            role: self.role,
            floor_pct: self.floor,
            firmware_control: self.firmware,
            duty_pct: self.duty(),
        }
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;

    /// Send one output report through a fresh port and return the reply, if any.
    pub(crate) fn roundtrip<F: Firmware + 'static>(fw: &Arc<F>, report: &[u8]) -> Option<Vec<u8>> {
        let port = SimPort::boxed(fw);
        port.write(report).expect("write");
        let mut buf = [0u8; 128];
        let n = port.read_timeout(&mut buf, 0).expect("read");
        (n > 0).then(|| buf[..n].to_vec())
    }

    pub(crate) fn channel(hw: &dyn SimHardware, id: &str) -> SimChannel {
        hw.channels()
            .into_iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("no channel {id}"))
    }

    /// Every fault kind on one request, checked the same way for each model.
    pub(crate) fn check_fault_kinds<F: Firmware + 'static>(
        fw: &Arc<F>,
        op: &str,
        report: &[u8],
        changed: impl Fn(&F) -> bool,
        reset: impl Fn(&F),
    ) {
        let core = fw.core();
        // IoError: nothing reaches the firmware.
        core.inject(opengear_core::sim::FaultRule::new(op, Fault::IoError));
        let port = SimPort::boxed(fw);
        assert!(port.write(report).is_err(), "{op}: IoError must fail");
        assert!(!changed(fw), "{op}: IoError must not apply");
        // NoReply: applied, silent.
        core.inject(opengear_core::sim::FaultRule::new(op, Fault::NoReply));
        port.write(report).unwrap();
        let mut buf = [0u8; 128];
        assert_eq!(port.read_timeout(&mut buf, 1).unwrap(), 0, "{op}: NoReply");
        assert!(changed(fw), "{op}: NoReply still applies");
        reset(fw);
        // Corrupt: applied, garbage answer.
        let good = roundtrip(fw, report).expect("reply");
        reset(fw);
        core.inject(opengear_core::sim::FaultRule::new(op, Fault::Corrupt));
        port.write(report).unwrap();
        let n = port.read_timeout(&mut buf, 0).unwrap();
        assert!(n > 0 && buf[..n] != good[..], "{op}: Corrupt must garble");
        assert!(changed(fw), "{op}: Corrupt still applies");
        reset(fw);
        // Disconnect: gone until replugged, nothing applied.
        core.inject(opengear_core::sim::FaultRule::new(op, Fault::Disconnect));
        assert!(port.write(report).is_err());
        assert!(!changed(fw), "{op}: Disconnect must not apply");
        assert!(port.write(report).is_err());
        assert!(port.read_timeout(&mut buf, 0).is_err());
        core.set_connected(true);
        port.write(report).unwrap();
        assert!(changed(fw), "{op}: works again once replugged");
        reset(fw);
        core.clear_faults();
    }
}
