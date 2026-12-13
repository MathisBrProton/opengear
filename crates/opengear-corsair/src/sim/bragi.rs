//! Bragi v2 cooling hub firmware (Commander CORE / CORE XT / DUO, iCUE LINK System Hub).
//!
//! Wire format (`corsair_bragi.md`): output report `[0x00, 0x08 | sub, cmd, args…]`, reply
//! `[magic, cmd, error, data…]` (`0x00` OK, `0x01` invalid value, `0x03` failed / buffer already
//! open, `0x05` not supported, `0x06` resource not supported). Buffers: `OpenFile 0x0D [buf,
//! id_lo, id_hi]`, `DescribeBuffer 0x09` (size LE at 5..9), `ReadBuffer 0x08`, `WriteBufferBegin
//! 0x06 [buf, len u32, data]`, `WriteBuffer 0x07 [buf, data]`, `UnbindBuffers 0x05 [0x01, buf]`,
//! `ApplySubsystemSettings 0x15`, `Ping 0x12`. Cooling files: `0x16` connection types, `0x17`
//! RPMs, `0x18` fixed duties (`u16` LE %), `0x21` temperatures, `0x30` modes (`0x00` fixed %,
//! `0x01` hardware curve); every table is `[header (2), count, entries…]`.
//!
//! Assumptions:
//! - assumption: `0x18` / `0x30` are staged: writing them changes what they read back, but the
//!   channels only follow them on `ApplySubsystemSettings 0x15` (the doc's "après écriture des
//!   consignes, 0x15"). A host that skips `0x15` leaves the hub on the previous configuration.
//! - assumption: table headers are type codes that differ from the file ids (`0x16`: `09 00`,
//!   `0x17`: `06 00`, `0x18`: `04 00`, `0x21`: `10 00`, `0x30`: `03 00`).
//! - assumption: with `index_byte`, `0x18` entries are `[index, pct_lo, pct_hi]` and `0x30`
//!   entries `[index, mode]`; without it `[pct_lo, pct_hi]` / `[mode]`.
//! - assumption: a write of `0x18` / `0x30` whose length, header, count or index bytes do not
//!   match the hub's layout is acknowledged (`0x00`) and silently discarded.
//! - assumption: writes to read-only files (`0x16`, `0x17`, `0x21`) are acknowledged and ignored.
//! - assumption: `0x18` powers on with 0 % in every entry; modes power on as hardware curve.
//! - assumption: mode `0x01` = hardware curve, any other mode byte = fixed % (duty as stored in
//!   `0x18`, applied unclamped, values above 255 read as 255).
//! - assumption: buffers `0..=2` exist; a file is snapshotted when it is opened (`ReadBuffer`
//!   reads 61-byte chunks of that snapshot); closing a buffer that is not open answers `0x03`.
//! - assumption: frames for another sub-device (magic != `0x08`) get no reply.
//! - assumption: missing keep-alives (`Ping`) never make the hub revert by itself.
//! - Connection types: `0x07` fan (30 %), `0x08` pump (45 %), `0x00` / `0x01` empty (not
//!   reported), anything else unknown (lab floor 45 %).

use super::{Chan, Firmware, SIM_PUMP_FLOOR_PCT, SimPort, lock};
use crate::bragi_cooling::{CorsairHubCoolingDevice, hub_cooling_id};
use crate::device::device_uniq;
use crate::proto::*;
use crate::transport::BragiTransport;
use opengear_core::driver::Device;
use opengear_core::sim::{FanRole, SimChannel, SimCore, SimHardware};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const ERR_OK: u8 = 0x00;
const ERR_FAILED: u8 = 0x03;
const ERR_UNSUPPORTED: u8 = 0x05;
const ERR_RESOURCE: u8 = 0x06;

const BUFFERS: usize = 3;
const REPLY_LEN: usize = 64;
const READ_CHUNK: usize = REPLY_LEN - 3;
const MODE_HW_CURVE: u8 = 0x01;

const HDR_TYPES: [u8; 2] = [0x09, 0x00];
const HDR_RPMS: [u8; 2] = [0x06, 0x00];
const HDR_DUTIES: [u8; 2] = [0x04, 0x00];
const HDR_TEMPS: [u8; 2] = [0x10, 0x00];
const HDR_MODES: [u8; 2] = [0x03, 0x00];

#[derive(Default)]
struct Buffer {
    file: u16,
    data: Vec<u8>,
    read_pos: usize,
    /// Write in progress: announced total length and bytes received so far.
    write: Option<(usize, Vec<u8>)>,
}

struct State {
    buffers: [Option<Buffer>; BUFFERS],
    /// Staged duty of every slot (file `0x18`).
    duties: Vec<u16>,
    /// Staged mode of every slot (file `0x30`).
    modes: Vec<u8>,
    /// Live channel of every slot (empty slots included, not reported).
    chans: Vec<Chan>,
    props: HashMap<u16, u32>,
}

/// Simulated Bragi cooling hub.
pub struct BragiHubSim {
    core: SimCore,
    pid: u16,
    serial: String,
    connections: Vec<u8>,
    index_byte: bool,
    state: Mutex<State>,
}

fn product_name(pid: u16) -> &'static str {
    match pid {
        PID_COMMANDER_CORE_XT => "Commander CORE XT",
        PID_ICUE_LINK_HUB => "iCUE LINK System Hub",
        PID_COMMANDER_DUO => "Commander DUO",
        _ => "Commander CORE",
    }
}

fn is_empty_slot(t: u8) -> bool {
    t == 0x00 || t == 0x01
}

fn sim_path(pid: u16, serial: &str) -> String {
    // `mock://` keeps BragiTransport from re-enumerating real HID devices after an I/O error.
    format!("mock://sim/{pid:04X}/{serial}")
}

impl BragiHubSim {
    pub fn new(pid: u16, serial: &str, connections: &[u8], index_byte: bool) -> Self {
        assert!(
            is_bragi_cooling_hub_pid(pid),
            "PID hub Bragi inconnu {pid:04X}"
        );
        let uniq = device_uniq(serial, &sim_path(pid, serial));
        let chans = connections
            .iter()
            .enumerate()
            .map(|(i, &t)| match t {
                0x08 => Chan::pump(format!("pump_{i}")),
                0x07 => Chan::fan(format!("fan_{i}")),
                _ if is_empty_slot(t) => Chan::fan(format!("empty_{i}")),
                _ => Chan::new(format!("unknown_{i}"), FanRole::Unknown, SIM_PUMP_FLOOR_PCT),
            })
            .collect();
        let n = connections.len();
        Self {
            core: SimCore::new(hub_cooling_id(pid, &uniq)),
            pid,
            serial: serial.to_string(),
            connections: connections.to_vec(),
            index_byte,
            state: Mutex::new(State {
                buffers: Default::default(),
                duties: vec![0; n],
                modes: vec![MODE_HW_CURVE; n],
                chans,
                props: HashMap::from([(u16::from(PROP_APP_VER), 0x0002_0A02)]),
            }),
        }
    }

    /// Same steps as `CorsairHubCoolingDevice::open` on a real candidate.
    pub(crate) fn open_device(self: &Arc<Self>) -> Option<Box<dyn Device>> {
        let mut t = BragiTransport::from_io(SimPort::boxed(self), 0, 65, 65);
        t.vid = CORSAIR_VID;
        t.pid = self.pid;
        t.serial = self.serial.clone();
        t.path = sim_path(self.pid, &self.serial);
        t.product_name = product_name(self.pid).to_string();
        let firmware = match t.get_property(PROP_APP_VER) {
            Err(BragiError::Hid(_) | BragiError::Timeout) => return None,
            other => other.ok().map(format_fw_version),
        };
        let id = hub_cooling_id(self.pid, &device_uniq(&t.serial, &t.path));
        let name = t.product_name.clone();
        Some(Box::new(CorsairHubCoolingDevice::from_transport(
            id, name, firmware, t, self.pid,
        )))
    }

    /// Staged content of a cooling file, as `ReadBuffer` returns it.
    fn file(&self, st: &State, id: u16) -> Option<Vec<u8>> {
        let n = self.connections.len() as u8;
        let ix = |i: usize| self.index_byte.then_some(i as u8);
        let mut out = Vec::new();
        match id {
            FILE_COOLERS_CONNECTION_TYPES => {
                out.extend(HDR_TYPES);
                out.push(n);
                out.extend(&self.connections);
            }
            FILE_COOLERS_ACTUAL_RPMS => {
                out.extend(HDR_RPMS);
                out.push(n);
                for (c, &t) in st.chans.iter().zip(&self.connections) {
                    let rpm = if is_empty_slot(t) {
                        0
                    } else {
                        c.rpm(1100, 2400)
                    };
                    out.extend(rpm.to_le_bytes());
                }
            }
            FILE_COOLERS_TARGET_ROTATION => {
                out.extend(HDR_DUTIES);
                out.push(n);
                for (i, d) in st.duties.iter().enumerate() {
                    out.extend(ix(i));
                    out.extend(d.to_le_bytes());
                }
            }
            FILE_COOLERS_TARGET_MODE => {
                out.extend(HDR_MODES);
                out.push(n);
                for (i, m) in st.modes.iter().enumerate() {
                    out.extend(ix(i));
                    out.push(*m);
                }
            }
            FILE_TEMPERATURE_MEASUREMENTS => {
                out.extend(HDR_TEMPS);
                out.push(2);
                out.push(0x00);
                out.extend(315i16.to_le_bytes());
                out.push(0x01); // second probe not connected
                out.extend(0i16.to_le_bytes());
            }
            _ => return None,
        }
        Some(out)
    }

    /// Store a fully received `0x18` / `0x30` write if it matches the hub's own layout.
    fn commit(&self, st: &mut State, file: u16, data: &[u8]) {
        let ix = usize::from(self.index_byte);
        let entry_len = match file {
            FILE_COOLERS_TARGET_ROTATION => 2 + ix,
            FILE_COOLERS_TARGET_MODE => 1 + ix,
            _ => return, // read-only file
        };
        let Some(current) = self.file(st, file) else {
            return;
        };
        let n = self.connections.len();
        let layout_ok = data.len() == current.len()
            && data[..3] == current[..3]
            && (ix == 0 || (0..n).all(|i| data[3 + i * entry_len] == i as u8));
        if !layout_ok {
            return;
        }
        let entries = &data[3..];
        if file == FILE_COOLERS_TARGET_ROTATION {
            st.duties = entries
                .chunks(entry_len)
                .map(|e| u16::from_le_bytes([e[ix], e[ix + 1]]))
                .collect();
        } else {
            st.modes = entries.chunks(entry_len).map(|e| e[ix]).collect();
        }
    }

    /// `ApplySubsystemSettings`: channels follow the staged tables.
    fn apply(&self, st: &mut State) {
        let State {
            chans,
            duties,
            modes,
            ..
        } = st;
        for ((c, &d), &m) in chans.iter_mut().zip(duties.iter()).zip(modes.iter()) {
            if m == MODE_HW_CURVE {
                c.auto(&self.core);
            } else {
                c.manual(&self.core, d.min(255) as u8);
            }
        }
    }

    fn buffer_file(st: &State, buf: u8) -> Option<u16> {
        st.buffers
            .get(usize::from(buf))
            .and_then(Option::as_ref)
            .map(|b| b.file)
    }
}

impl SimHardware for BragiHubSim {
    fn core(&self) -> &SimCore {
        &self.core
    }

    fn channels(&self) -> Vec<SimChannel> {
        lock(&self.state)
            .chans
            .iter()
            .zip(&self.connections)
            .filter(|(_, t)| !is_empty_slot(**t))
            .map(|(c, _)| c.view())
            .collect()
    }
}

impl Firmware for BragiHubSim {
    fn op(&self, frame: &[u8]) -> (String, bool) {
        let b = |i: usize| frame.get(i).copied().unwrap_or(0);
        let prop = u16::from_le_bytes([b(2), b(3)]);
        let st = lock(&self.state);
        let on_buf = |verb: &str, buf: u8| match Self::buffer_file(&st, buf) {
            Some(f) => format!("bragi.{verb}.0x{f:02X}"),
            None => format!("bragi.{verb}.buf{buf}"),
        };
        match b(1) {
            CMD_GET => (format!("bragi.get.0x{prop:02X}"), false),
            CMD_SET => (format!("bragi.set.0x{prop:02X}"), true),
            CMD_OPEN_HANDLE => (
                format!(
                    "bragi.open.0x{prop:02X}",
                    prop = u16::from_le_bytes([b(3), b(4)])
                ),
                false,
            ),
            CMD_CLOSE_HANDLE => (on_buf("close", b(3)), false),
            CMD_PROBE_HANDLE => (on_buf("describe", b(2)), false),
            CMD_READ_DATA => (on_buf("read", b(2)), false),
            CMD_WRITE_DATA | CMD_CONTINUE_WRITE => (on_buf("write", b(2)), true),
            CMD_KEEPALIVE => ("bragi.ping".into(), false),
            CMD_APPLY_SUBSYSTEM_SETTINGS => ("bragi.apply".into(), true),
            other => (format!("bragi.cmd.0x{other:02X}"), false),
        }
    }

    fn handle(&self, frame: &[u8]) -> Option<Vec<u8>> {
        if frame.first() != Some(&BRAGI_MAGIC) {
            return None;
        }
        let b = |i: usize| frame.get(i).copied().unwrap_or(0);
        let cmd = b(1);
        let mut r = vec![0u8; REPLY_LEN];
        r[0] = BRAGI_MAGIC;
        r[1] = cmd;
        let mut st = lock(&self.state);
        let buf = |i: usize| usize::from(b(i)).min(BUFFERS);
        r[2] = match cmd {
            CMD_GET => match st.props.get(&u16::from_le_bytes([b(2), b(3)])) {
                Some(v) => {
                    r[3..7].copy_from_slice(&v.to_le_bytes());
                    ERR_OK
                }
                None => ERR_UNSUPPORTED,
            },
            CMD_SET => {
                let v = u32::from_le_bytes([b(4), b(5), b(6), b(7)]);
                st.props.insert(u16::from_le_bytes([b(2), b(3)]), v);
                ERR_OK
            }
            CMD_OPEN_HANDLE => {
                let file = u16::from_le_bytes([b(3), b(4)]);
                let content = self.file(&st, file);
                match (st.buffers.get_mut(buf(2)), content) {
                    (None, _) | (_, None) => ERR_RESOURCE,
                    (Some(Some(_)), _) => ERR_FAILED,
                    (Some(slot), Some(data)) => {
                        *slot = Some(Buffer {
                            file,
                            data,
                            ..Default::default()
                        });
                        ERR_OK
                    }
                }
            }
            CMD_CLOSE_HANDLE => match st.buffers.get_mut(buf(3)) {
                Some(slot @ Some(_)) => {
                    *slot = None;
                    ERR_OK
                }
                _ => ERR_FAILED,
            },
            CMD_PROBE_HANDLE => match st.buffers.get(buf(2)) {
                Some(Some(bf)) => {
                    r[5..9].copy_from_slice(&(bf.data.len() as u32).to_le_bytes());
                    ERR_OK
                }
                _ => ERR_FAILED,
            },
            CMD_READ_DATA => match st.buffers.get_mut(buf(2)) {
                Some(Some(bf)) => {
                    let end = (bf.read_pos + READ_CHUNK).min(bf.data.len());
                    let chunk = &bf.data[bf.read_pos..end];
                    r[3..3 + chunk.len()].copy_from_slice(chunk);
                    bf.read_pos = end;
                    ERR_OK
                }
                _ => ERR_FAILED,
            },
            CMD_WRITE_DATA | CMD_CONTINUE_WRITE => {
                let begin = cmd == CMD_WRITE_DATA;
                let done = match st.buffers.get_mut(buf(2)) {
                    Some(Some(bf)) => {
                        if begin {
                            let len = u32::from_le_bytes([b(3), b(4), b(5), b(6)]) as usize;
                            bf.write = Some((len, Vec::with_capacity(len)));
                        }
                        let skip = if begin { 7 } else { 3 };
                        match bf.write.as_mut() {
                            Some((len, data)) => {
                                let take =
                                    (*len - data.len()).min(frame.len().saturating_sub(skip));
                                data.extend_from_slice(&frame[skip..skip + take]);
                                let complete = data.len() >= *len;
                                Ok(complete.then(|| (bf.file, std::mem::take(data))))
                            }
                            None => Err(()),
                        }
                    }
                    _ => Err(()),
                };
                match done {
                    Ok(Some((file, data))) => {
                        self.commit(&mut st, file, &data);
                        if let Some(Some(bf)) = st.buffers.get_mut(buf(2)) {
                            bf.write = None;
                        }
                        ERR_OK
                    }
                    Ok(None) => ERR_OK,
                    Err(()) => ERR_FAILED,
                }
            }
            CMD_APPLY_SUBSYSTEM_SETTINGS => {
                self.apply(&mut st);
                ERR_OK
            }
            CMD_KEEPALIVE | CMD_COOLER_AUTODETECTION => ERR_OK,
            _ => ERR_UNSUPPORTED,
        };
        Some(r)
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_util::{channel, check_fault_kinds, roundtrip};
    use super::*;

    fn sim(index_byte: bool) -> Arc<BragiHubSim> {
        Arc::new(BragiHubSim::new(
            PID_COMMANDER_CORE,
            "H1",
            &[0x08, 0x07, 0x00, 0x05],
            index_byte,
        ))
    }

    fn pkt(args: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 65];
        p[1] = BRAGI_MAGIC;
        p[2..2 + args.len()].copy_from_slice(args);
        p
    }

    fn send(s: &Arc<BragiHubSim>, args: &[u8]) -> Vec<u8> {
        roundtrip(s, &pkt(args)).expect("reply")
    }

    fn read_file(s: &Arc<BragiHubSim>, file: u16) -> Vec<u8> {
        let f = file.to_le_bytes();
        assert_eq!(send(s, &[CMD_OPEN_HANDLE, 1, f[0], f[1]])[2], ERR_OK);
        let d = send(s, &[CMD_PROBE_HANDLE, 1]);
        let size = u32::from_le_bytes([d[5], d[6], d[7], d[8]]) as usize;
        let r = send(s, &[CMD_READ_DATA, 1]);
        assert_eq!(send(s, &[CMD_CLOSE_HANDLE, 1, 1])[2], ERR_OK);
        r[3..3 + size].to_vec()
    }

    fn write_file(s: &Arc<BragiHubSim>, file: u16, data: &[u8]) {
        let f = file.to_le_bytes();
        assert_eq!(send(s, &[CMD_OPEN_HANDLE, 1, f[0], f[1]])[2], ERR_OK);
        let mut args = vec![CMD_WRITE_DATA, 1];
        args.extend((data.len() as u32).to_le_bytes());
        args.extend(data);
        assert_eq!(send(s, &args)[2], ERR_OK);
        send(s, &[CMD_CLOSE_HANDLE, 1, 1]);
    }

    #[test]
    fn tables_follow_the_documented_layout() {
        let s = sim(true);
        assert_eq!(s.core().id(), "corsair_cooling_bragi_0C1C_H1");
        assert_eq!(
            read_file(&s, FILE_COOLERS_CONNECTION_TYPES),
            [0x09, 0, 4, 8, 7, 0, 5]
        );
        assert_eq!(
            read_file(&s, FILE_COOLERS_TARGET_ROTATION),
            [0x04, 0, 4, 0, 0, 0, 1, 0, 0, 2, 0, 0, 3, 0, 0]
        );
        assert_eq!(
            read_file(&s, FILE_COOLERS_TARGET_MODE),
            [0x03, 0, 4, 0, 1, 1, 1, 2, 1, 3, 1]
        );
        assert_eq!(
            read_file(&sim(false), FILE_COOLERS_TARGET_MODE),
            [0x03, 0, 4, 1, 1, 1, 1]
        );
        let ch = s.channels();
        assert_eq!(ch.len(), 3, "empty slot not reported");
        assert_eq!(channel(&*s, "unknown_3").role, FanRole::Unknown);
        assert_eq!(channel(&*s, "unknown_3").floor_pct, 45);
        assert_eq!(channel(&*s, "pump_0").floor_pct, 45);
        assert_eq!(channel(&*s, "fan_1").floor_pct, 30);
    }

    #[test]
    fn staged_tables_apply_only_on_apply_subsystem_settings() {
        let s = sim(true);
        write_file(
            &s,
            FILE_COOLERS_TARGET_ROTATION,
            &[4, 0, 4, 0, 10, 0, 1, 44, 1, 2, 0, 0, 3, 50, 0],
        );
        write_file(
            &s,
            FILE_COOLERS_TARGET_MODE,
            &[3, 0, 4, 0, 0, 1, 0, 2, 1, 3, 1],
        );
        assert!(
            s.channels().iter().all(|c| c.firmware_control),
            "not applied yet"
        );
        assert_eq!(read_file(&s, FILE_COOLERS_TARGET_MODE)[3..5], [0, 0]);
        send(&s, &[CMD_APPLY_SUBSYSTEM_SETTINGS]);
        assert_eq!(channel(&*s, "pump_0").duty_pct, Some(10));
        assert_eq!(
            channel(&*s, "fan_1").duty_pct,
            Some(255),
            "300 % read as 255"
        );
        assert!(channel(&*s, "unknown_3").firmware_control);
        write_file(
            &s,
            FILE_COOLERS_TARGET_MODE,
            &[3, 0, 4, 0, 1, 1, 1, 2, 1, 3, 1],
        );
        send(&s, &[CMD_APPLY_SUBSYSTEM_SETTINGS]);
        assert!(s.channels().iter().all(|c| c.firmware_control));
    }

    #[test]
    fn malformed_tables_are_acknowledged_and_discarded() {
        let s = sim(true);
        // Wrong header (the file id instead of the hub's type code).
        write_file(
            &s,
            FILE_COOLERS_TARGET_MODE,
            &[0x30, 0, 4, 0, 0, 1, 0, 2, 0, 3, 0],
        );
        // Index bytes missing.
        write_file(
            &s,
            FILE_COOLERS_TARGET_MODE,
            &[3, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        // Short.
        write_file(&s, FILE_COOLERS_TARGET_MODE, &[3, 0, 4, 0, 0]);
        send(&s, &[CMD_APPLY_SUBSYSTEM_SETTINGS]);
        assert!(s.channels().iter().all(|c| c.firmware_control));
    }

    #[test]
    fn buffers_properties_and_foreign_frames() {
        let s = sim(false);
        assert_eq!(
            send(&s, &[CMD_GET, PROP_APP_VER, 0])[3..7],
            0x0002_0A02u32.to_le_bytes()
        );
        assert_eq!(send(&s, &[CMD_GET, 0x42, 0])[2], ERR_UNSUPPORTED);
        assert_eq!(send(&s, &[CMD_OPEN_HANDLE, 0, 0x18, 0])[2], ERR_OK);
        assert_eq!(send(&s, &[CMD_OPEN_HANDLE, 0, 0x30, 0])[2], ERR_FAILED);
        assert_eq!(send(&s, &[CMD_OPEN_HANDLE, 7, 0x30, 0])[2], ERR_RESOURCE);
        assert_eq!(send(&s, &[CMD_OPEN_HANDLE, 1, 0x99, 0])[2], ERR_RESOURCE);
        assert_eq!(send(&s, &[CMD_CLOSE_HANDLE, 1, 2])[2], ERR_FAILED);
        assert_eq!(send(&s, &[CMD_READ_DATA, 2])[2], ERR_FAILED);
        assert_eq!(
            send(&s, &[CMD_KEEPALIVE])[..3],
            [BRAGI_MAGIC, CMD_KEEPALIVE, ERR_OK]
        );
        let mut foreign = pkt(&[CMD_KEEPALIVE]);
        foreign[1] = 0x09;
        assert_eq!(roundtrip(&s, &foreign), None);
    }

    #[test]
    fn every_fault_kind() {
        let s = sim(false);
        // Stage a manual pump, then fault the apply.
        write_file(
            &s,
            FILE_COOLERS_TARGET_ROTATION,
            &[4, 0, 4, 60, 0, 0, 0, 0, 0, 0, 0],
        );
        write_file(&s, FILE_COOLERS_TARGET_MODE, &[3, 0, 4, 0, 1, 1, 1]);
        check_fault_kinds(
            &s,
            "bragi.apply",
            &pkt(&[CMD_APPLY_SUBSYSTEM_SETTINGS]),
            |s| channel(s, "pump_0").duty_pct == Some(60),
            |s| lock(&s.state).chans[0].auto(s.core()),
        );
    }
}
