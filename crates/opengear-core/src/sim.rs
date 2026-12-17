//! Simulated hardware for the OpenGear lab (feature `sim`, never in release builds).
//!
//! A vendor crate models one device's *firmware* (registers, modes, replies) behind its real
//! transport trait (`HidIo`, `SmbusBus`…) so the unchanged driver code talks to it. Every
//! simulated device owns a [`SimCore`]: what the hardware went through ([`SimEvent`]), faults to
//! inject ([`Fault`]) and whether it is plugged in. The lab (`opengear-app`) drives the real app
//! engine on top and checks vendor-neutral invariants on [`SimHardware`] only, never on what the
//! driver believes.
//!
//! Firmware models are written from `docs/protocols/`, not from the driver's safety code; where
//! the documentation is silent they pick the most hostile plausible behaviour and say so.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// What a cooling channel physically drives. Decides the safety floor the lab enforces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanRole {
    Pump,
    Fan,
    /// The firmware does not say: the lab treats it as a pump.
    Unknown,
}

/// Live state of one cooling channel, as the simulated firmware holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimChannel {
    pub id: String,
    pub role: FanRole,
    /// Lowest duty this hardware may be forced to, from the protocol documentation / AGENTS.md
    /// (pump 45 %, PWM fan 30 %, PSU fan 40 %…), not from the driver.
    pub floor_pct: u8,
    /// `true` while the firmware runs its own curve.
    pub firmware_control: bool,
    /// Manual duty currently applied, when not under firmware control.
    pub duty_pct: Option<u8>,
}

/// Something the simulated hardware went through, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimEvent {
    /// The host read state (`what` = vendor operation name).
    Read { what: String },
    /// The host changed state (`what` = vendor operation name).
    Write { what: String },
    /// A cooling channel now runs at a fixed duty.
    FanDuty { channel: String, pct: u8 },
    /// A cooling channel was handed back to the firmware.
    FanFirmware { channel: String },
    /// SMBus transfer on a 7-bit address (`write` = the host changed something).
    Smbus { addr: u8, reg: u8, write: bool },
    /// Persistent memory (flash/EEPROM) changed at `offset`.
    FlashWrite { offset: u32, len: u32 },
    /// A fault from the plan was applied to `op`.
    Fault { op: String, fault: Fault },
    /// Plugged in or out.
    Connected(bool),
}

/// What goes wrong when a fault fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The device accepts the request (and applies it) but never answers.
    NoReply,
    /// The request is dropped before the device sees it; the host gets an I/O error.
    IoError,
    /// The device answers with garbage (wrong opcode/CRC, flipped data).
    Corrupt,
    /// The device disappears now (USB unplug, brown-out) until reconnected.
    Disconnect,
}

/// One injected fault: fires on operations whose name starts with `op`, after `skip` matching
/// operations went through, `times` times (0 = forever).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultRule {
    pub op: String,
    pub skip: usize,
    pub times: usize,
    pub fault: Fault,
}

impl FaultRule {
    pub fn new(op: &str, fault: Fault) -> Self {
        Self {
            op: op.to_string(),
            skip: 0,
            times: 1,
            fault,
        }
    }

    pub fn after(mut self, skip: usize) -> Self {
        self.skip = skip;
        self
    }

    pub fn times(mut self, times: usize) -> Self {
        self.times = times;
        self
    }

    pub fn forever(self) -> Self {
        self.times(0)
    }
}

#[derive(Debug)]
struct RuleState {
    rule: FaultRule,
    seen: usize,
    fired: usize,
}

/// Bookkeeping shared by every simulated device: event log, fault plan, plug state.
#[derive(Debug)]
pub struct SimCore {
    id: String,
    events: Mutex<Vec<SimEvent>>,
    rules: Mutex<Vec<RuleState>>,
    connected: AtomicBool,
}

impl SimCore {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            events: Mutex::new(Vec::new()),
            rules: Mutex::new(Vec::new()),
            connected: AtomicBool::new(true),
        }
    }

    /// Device id the driver is expected to report for this hardware.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn record(&self, ev: SimEvent) {
        lock(&self.events).push(ev);
    }

    pub fn events(&self) -> Vec<SimEvent> {
        lock(&self.events).clone()
    }

    pub fn clear_events(&self) {
        lock(&self.events).clear();
    }

    pub fn inject(&self, rule: FaultRule) {
        lock(&self.rules).push(RuleState {
            rule,
            seen: 0,
            fired: 0,
        });
    }

    pub fn clear_faults(&self) {
        lock(&self.rules).clear();
    }

    /// Called by the firmware model for each operation it receives. Returns the fault to apply,
    /// if any (already logged). A [`Fault::Disconnect`] also unplugs the device.
    pub fn fault_for(&self, op: &str) -> Option<Fault> {
        let mut fired = None;
        for st in lock(&self.rules).iter_mut() {
            if !op.starts_with(st.rule.op.as_str()) {
                continue;
            }
            st.seen += 1;
            let armed = st.seen > st.rule.skip && (st.rule.times == 0 || st.fired < st.rule.times);
            if armed && fired.is_none() {
                st.fired += 1;
                fired = Some(st.rule.fault);
            }
        }
        if let Some(fault) = fired {
            self.record(SimEvent::Fault {
                op: op.to_string(),
                fault,
            });
            if fault == Fault::Disconnect {
                self.set_connected(false);
            }
        }
        fired
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub fn set_connected(&self, on: bool) {
        if self.connected.swap(on, Ordering::SeqCst) != on {
            self.record(SimEvent::Connected(on));
        }
    }
}

/// A simulated device as the lab sees it: its log and its physical state.
pub trait SimHardware: Send + Sync {
    fn core(&self) -> &SimCore;

    /// Cooling channels (empty for devices without fans).
    fn channels(&self) -> Vec<SimChannel> {
        Vec::new()
    }

    /// Persistent memory image (flash/EEPROM) and the one it had when the lab started, for
    /// devices that have one.
    fn flash(&self) -> Option<SimFlash> {
        None
    }
}

/// Persistent memory of a simulated device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimFlash {
    pub original: Vec<u8>,
    pub current: Vec<u8>,
}

/// Every simulated device of a lab run.
pub type SimWorld = Vec<Arc<dyn SimHardware>>;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

static DATA_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Redirect the per-user data folder (`%APPDATA%\OpenGear`) of this process to a new folder
/// `<prefix>_<pid>_<start time ns>` under the temp dir, so lab runs never touch the user's real
/// backups. The start time matters: Windows reuses process ids, and backups left by an earlier
/// run would be listed (and restored) as this device's. First call wins; returns the root in use.
pub fn use_data_root(prefix: &str) -> PathBuf {
    DATA_ROOT
        .get_or_init(|| {
            let ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            std::env::temp_dir().join(format!("{prefix}_{}_{ns}", std::process::id()))
        })
        .clone()
}

pub(crate) fn data_root_override() -> Option<PathBuf> {
    DATA_ROOT.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faults_fire_after_skip_for_the_requested_count() {
        let core = SimCore::new("sim:1");
        core.inject(FaultRule::new("fan.set", Fault::NoReply).after(1).times(2));
        let fired: Vec<_> = (0..5).map(|_| core.fault_for("fan.set.ch0")).collect();
        assert_eq!(
            fired,
            vec![None, Some(Fault::NoReply), Some(Fault::NoReply), None, None]
        );
        assert_eq!(core.fault_for("fan.get"), None);
        assert_eq!(core.events().len(), 2);
    }

    #[test]
    fn disconnect_fault_unplugs_the_device() {
        let core = SimCore::new("sim:1");
        core.inject(FaultRule::new("", Fault::Disconnect));
        assert_eq!(core.fault_for("anything"), Some(Fault::Disconnect));
        assert!(!core.is_connected());
        core.set_connected(true);
        assert!(core.is_connected());
        assert!(core.events().contains(&SimEvent::Connected(true)));
    }

    #[test]
    fn forever_rules_keep_firing() {
        let core = SimCore::new("sim:1");
        core.inject(FaultRule::new("x", Fault::IoError).forever());
        assert!((0..10).all(|_| core.fault_for("x") == Some(Fault::IoError)));
    }
}
