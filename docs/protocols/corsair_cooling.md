# Corsair Commander Pro / 1000D USB HID Cooling Protocol

Clean-room specification written from public Linux `corsair-cpro` documentation before implementation.

## USB IDs (`VID = 0x1B1C`)

| PID | Device | Fan Channels | Thermistors |
|---|---|---|---|
| `0x0C10` | Corsair Commander Pro | 6 | 4 |
| `0x1D00` | Corsair Obsidian 1000D Fan Hub | 6 | 4 |

## Framing

Unnumbered 63-byte HID output reports (64 bytes on Windows `hidapi` with leading `0x00` Report ID byte).
Input replies are 16 bytes (leading byte `status`: `0x00 = OK`, `0x01 = unsupported`, `0x10 = invalid arg`, `0x11 = no sensor`, `0x12 = no manual PWM`).

## Commands

| Byte 0 | Name | Args | Reply |
|---|---|---|---|
| `0x02` | `CTL_GET_FW_VER` | — | `b[1..=3]` = `major.minor.patch` |
| `0x10` | `CTL_GET_TMP_CNCT` | — | `b[1..=4]` = `1` if thermistor connected |
| `0x11` | `CTL_GET_TMP` | `b[1] = ch (0..3)` | BE `i16` in `b[1..=2]` (centi-°C) |
| `0x20` | `CTL_GET_FAN_CNCT` | — | `b[1..=6]` = `0` none, `1` 3-pin DC, `2` 4-pin PWM |
| `0x21` | `CTL_GET_FAN_RPM` | `b[1] = ch (0..5)` | BE `u16` in `b[1..=2]` (RPM) |
| `0x22` | `CTL_GET_FAN_PWM` | `b[1] = ch (0..5)` | `b[1]` = manual PWM % (returns `0x12` in curve/RPM mode) |
| `0x23` | `CTL_SET_FAN_FPWM` | `b[1] = ch`, `b[2] = pct (0..=100)` | `b[0] = 0x00` |
| `0x25` | `CTL_SET_FAN_CURVE` | `b[1] = ch`, `b[2] = temp_ch`, `b[3..15]` 6x BE centi-°C, `b[15..27]` 6x BE RPM | Restores hardware curve mode |

## Safety Floors

- Manual fan duty clamped to `30..=100` % (`40..=100` % on HXi/RMi PSUs), pump duty clamped to `45..=100` %.
- `restore_firmware_control()` restores hardware curve / autonomous control and is invoked on `Drop` as well as via OpenGear's crash watchdog (`fan_watchdog.rs`).

## Extended Corsair Protocols Implemented in `opengear-corsair`

- **ProDevices RGB & Voltage Rails (`commander.rs`)**: `0x0C0B` (Lighting Node Pro), `0x0C1A` (Lighting Node CORE), `0x1D04` (Spec Omega), voltage rails (`0x12`), and RGB planar frames (`0x32` write, `0x33` commit, `0x34` begin, `0x37` reset, `0x38` port state).
- **Bragi v2 Cooling & iCUE LINK Hubs (`bragi_cooling.rs`)**: `0x0C1C`/`0x0C32` (Commander CORE), `0x0C2A` (Commander CORE XT), `0x0C56` (Commander DUO), `0x0C3F` (iCUE LINK System Hub). Uses Bragi `FileId`s `0x16`, `0x17`, `0x18`, `0x21`, `0x22`, `0x30`, `CMD_APPLY_SUBSYSTEM_SETTINGS (0x15)`, `CMD_KEEPALIVE (0x12)` every 25 s, and iCUE LINK current-limiting brightness reduction above 238 LEDs. Fan/pump control is a separate device of the experimental `corsair_cooling` driver (id `corsair_cooling_bragi_<PID>_<serial>`); the stable `corsair` driver keeps only the hub lighting. Target tables are read, patched in place (header and unknown bytes kept) and read back; table layout and channel classification in [corsair_bragi.md](corsair_bragi.md).
- **Platinum / Pro XT / Elite AIOs (`platinum.rs`)**: `0x0C17..0x0C41`, 65-byte reports with magic `0x3F`, sequence counter, CRC-8 (`0x07`), opcodes `0x00` (status), `0x80` (pump/fan), `0x81` (LEDs). No documented read-back of the `0x80` configuration: a manual configuration is only sent after a successful `0x00` status read.
- **Asetek Pro AIOs (`asetek.rs`)**: `0x0C12..0x0C16`, CRC-16 (`0x8408`), opcodes `0x30..0x32` (pump), `0x40..0x42` (fan), `0x80` (keepalive), `0xA9` (liquid temp), `0xAA` (firmware). Replies echo the opcode in byte 0; a manual speed is only sent after the channel answered a speed read (`0x31` / `0x41`), and an unechoed write is reported as failed.
- **HXi / RMi HID PSUs (`psu.rs`)**: `0x1C03..0x1C27`, HID-tunneled PMBus (`PAGE 0x00`, `FAN_COMMAND_1 0x3B`, `READ_VIN 0x88`, `READ_VOUT 0x8B`, `READ_IOUT 0x8C`, `READ_TEMP 0x8D/0x8E`, `READ_FAN_RPM 0x90`, `READ_POUT 0x96`, `MFR_12V_OCP_MODE 0xD8`, `TOTAL_POUT 0xEE`, `FAN_MODE 0xF0`), LINEAR11 decoding. Reply: `[op, register, data...]`. `PAGE` is written then read back; after the rail readings the PSU is returned to `PAGE 0` (one retry, then an error, and no fan/OCP write is sent while the page is unconfirmed). OCP: read, write, read back; on mismatch the previous value is written back and an error is returned. Manual fan: `FAN_MODE 0x01`, `FAN_COMMAND_1 <pct>`, then `FAN_COMMAND_1` read back (one byte, percent: assumed from the PMBus spec, to be confirmed on hardware); on any failure `FAN_MODE 0x00` is sent at once.
- **Legacy Headsets (`legacy_headset.rs`)**: `0x0A14..0x0A55` (VOID PRO/ELITE, HS70/PRO), Report IDs `0x64` (battery/charging), `0xC8..0xCB` (mode, data request, sidetone/surround/EQ/mic, direct RGB LED).
