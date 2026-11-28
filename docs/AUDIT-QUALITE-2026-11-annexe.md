# Annexe : rapports d'origine de l'audit qualité (novembre 2026)

Ce fichier reproduit tels quels les quatre rapports produits par les agents d'exploration, sans réécriture. Ils sont en anglais, comme ils ont été rendus. Le résumé en français, avec l'état d'avancement et l'ordre de travail, est dans `docs/AUDIT-QUALITE-2026-11.md`.

Rappel de méthode : constats vérifiés par lecture du code uniquement, rien compilé, rien mesuré sur matériel. Les coûts sont des estimations.

---

## Annexe A : rapport réutilisation (15 constats)

I found 15 reuse findings, ranked by payoff. Every location below was confirmed by reading the code. Paths are relative to `C:\Users\brevet\Documents\GitHub\opengear\crates\`.

The layering fix is the same in every case: generic pieces go to `opengear-core` (it already depends on `hidapi`, see `opengear-core/src/scanner.rs:56`) or to `opengear-platform`.

**1. The same `write` / `read_timeout` HID trait is copied 4 times, with 8 wrapper types**
- **Duplicates:**
  - corsair: the trait `HidIo` at `opengear-corsair/src/transport.rs:13`, plus `HidApiIo` at `transport.rs:18`. Each of these has its own copy of the `HidApiRaw` wrapper: `asetek.rs:103`, `commander.rs:102`, `legacy_headset.rs:99`, `platinum.rs:173`, `psu.rs:98`.
  - logitech: `opengear-logitech/src/hidpp.rs:170` and `:175`.
  - nzxt: `NzxtHidIo` and `RealNzxtHid` at `opengear-nzxt/src/device.rs:16` and `:25`.
  - asus: `AuraIo` at `opengear-asus/src/aura.rs:182`. This one already implements the trait directly for `HidDevice`, which is the simplest form.
  - hyperx and steelseries define the same three-method trait under two names: `HxIo` at `opengear-hyperx/src/proto.rs:10` and `SsIo` at `opengear-steelseries/src/proto.rs:7` (both `write_output`, `send_feature`, `read_input`).
- **Existing helper:** none. Add a `opengear_core::hid` module with one `HidIo` trait implemented for `HidDevice`.
- **Cost:** about 150 lines, and each crate's test mocks implement its own copy of the trait.

**2. The "enumerate, dedup, open" discovery loop is copied 6 times**
- **Duplicates:** `opengear-corsair/src/asetek.rs:134-157`, `commander.rs:142-165`, `legacy_headset.rs:131-158`, `platinum.rs:206-229`, `psu.rs:124-147`, and `opengear-nzxt/src/device.rs:62-85`.
- They are identical down to the details:
  - the pointless `CString::new(info.path().to_bytes())`;
  - the dedup on `seen: Vec<String>`;
  - the `product_string` fallback and `serial_number().unwrap_or("0")`;
  - the `"{prefix}_{pid:04X}_{serial}"` id.
- **Existing helper:** none. Add something like `opengear_core::scanner::open_matching(vid, filter)` returning `(DeviceInfo, HidDevice)` pairs.
- **Cost:** about 120 lines. They already diverge: `legacy_headset` adds a usage-page filter, and razer/steelseries/hyperx open with `info.open_device(&api)` instead.

**3. Percent ↔ raw duty/brightness scaling is written inline about 20 times, with different rounding**
- **Duplicates:**
  - mainboard: `opengear-mainboard/src/superio.rs:609, 1251, 1302, 1369, 1440, 1548, 1562, 1599, 1605, 1752` (rounded).
  - hyperx: `opengear-hyperx/src/ops.rs:1344` rounds, but `proto_ngenuity.rs:257, 548, 913, 932` truncate. Same vendor, same quantity, different results.
  - corsair: `opengear-corsair/src/platinum.rs:328, 339` (truncated).
  - logitech: `opengear-logitech/src/keyboard.rs:160, 380` (variable max).
  - steelseries: `opengear-steelseries/src/model.rs:612` (max 16).
  - razer: `opengear-razer/src/model.rs:543, 551` (f64, max 100 or 255).
- **Existing helper:** none. Add `pct_to_raw(pct, max)` and `raw_to_pct(raw, max)` in core.
- **Cost:** about 20 one-line formulas. The divergence is real, not theoretical: 50 % gives 127 or 128 depending on the copy.

**4. Setting-value parsing boilerplate: about 80 call sites**
- **Duplicates:** `value.as_f64().context("nombre attendu")` appears 35 times and `as_bool().context("booléen attendu")` 45 times, across 9 files (corsair, hp, hyperx, logitech/bluevoice, logitech/model, platform laptop_display and voice_apo, razer).
- **Existing helper:** corsair already has private `number`, `flag` and `parsed` at `opengear-corsair/src/model.rs:215-229`. They belong as methods on `Value` in `opengear-core/src/driver.rs:168`.
- **Divergence:**
  - Truncation (`as u8`) versus `.round()`.
  - `opengear-hyperx/src/model.rs:192` and `opengear-steelseries/src/model.rs:186` silently fall back to 100 on a bad value instead of returning an error.

**5. The stable device-id path hash is copied 3 times and the copies produce different hashes**
- **Duplicates:** `opengear-corsair/src/device.rs:520-526` is real FNV-1a (xor, then multiply). `opengear-hyperx/src/model.rs:143-145` and `opengear-steelseries/src/model.rs:141-143` multiply first, then xor (FNV-1), while using the same constants.
- The id hex case is also inconsistent: lowercase in hyperx/steelseries, uppercase in `opengear-logitech/src/model.rs:172` and `opengear-razer/src/model.rs:518`. Ids are parsed again in `opengear-app/src/ui/state.rs:30` and `opengear-logitech/src/hidpp.rs:797`, the latter matching the literal `"046D"`.
- **Existing helper:** none. Add a core `device_id(driver, vid, pid, uniq)` plus `path_slug`.
- **Caution:** if profiles are keyed by device id, unifying the hash changes persisted ids, so it needs a migration.

**6. The Corsair request/reply function is copied 3 times, plus one variant**
- **Duplicates:** `opengear-corsair/src/asetek.rs:200-220`, `platinum.rs:285-308` and `psu.rs:~185-204` are identical. Each does write, then `read_timeout(250)`, bails if nothing comes back, strips a leading `0x00` report id and copies into `[u8; 64]`. `commander.rs:219-240` is a variant.
- **Existing helper:** none. One function in `transport.rs` would cover all four.
- **Cost:** about 60 lines. The report-id stripping rules already differ (`n == 65` in three copies, `n > 16` in commander).

**7. HyperX re-implements the core hex colour helpers and lost their safety guard**
- **Duplicates:** `opengear-hyperx/src/ops.rs:328-342` (`rgb_to_hex`, `parse_hex_rgb`).
- **Existing helper:** `Rgb::to_hex` and `Rgb::from_hex` at `opengear-core/src/color.rs:36-50`.
- **Divergence:** the core version rejects non-ASCII input before slicing by byte index; the HyperX copy does not, so it can panic.
- `opengear-logitech/src/model.rs:1308` (`parse_hex4`) slices the same way and has the same hazard.

**8. `Rgb::scale` is re-implemented twice**
- **Duplicates:** `opengear-corsair/src/bragi_cooling.rs:246-250` is exactly `*c = c.scale(s)`. `opengear-hyperx/src/model.rs:382-392` truncates `/100` where core rounds.
- **Existing helper:** `Rgb::scale` at `opengear-core/src/color.rs:52`.

**9. The `"fan_{i}"` id convention and the `Cooling` boilerplate are copied around**
- **Duplicates:** format/parse at `opengear-corsair/src/asetek.rs:312/350`, `platinum.rs:412/443`, `commander.rs:371/520`, `bragi_cooling.rs:302`, `opengear-nzxt/src/device.rs:171`, `opengear-platform/src/gpu_cooling.rs:382/406`, `opengear-hp/src/omen.rs:1159`.
- `asetek.rs:300-360` and `platinum.rs:400-455` (`fans()` and the `set_fan` selection loop) are near-identical.
- **Existing helper:** `opengear-mainboard/src/superio.rs:2163` already has a private `parse_fan_index`; it should move to `opengear_core::fans`.
- `opengear-hp/src/omen.rs:1180-1183` clamps the target inline instead of calling `clamp_target` (`opengear-core/src/fans.rs:66`).

**10. The null-DACL security attributes are built 3 times**
- **Duplicates:** `opengear-platform/src/voice_apo.rs:340-352` and `opengear-app/src/tray_icon.rs:837-850`. The app copy also redoes `CreateMutexW` for the single-instance lock.
- **Existing helper:** `opengear-platform/src/named_mutex.rs:39-64` does this privately. Expose it, for example as `platform::null_dacl_sa()`.
- **Cost:** about 40 lines of `unsafe` code in three places.

**11. `to_wide` is defined 7 times and inlined about 20 times**
- **Private copies:** `opengear-platform/src/named_mutex.rs:26`, `pawnio.rs:85`, `audio_fx.rs:69`, `voice_apo.rs:124`, `opengear-app/src/system_events.rs:155`, `tray_icon.rs:369`, `tray_icon.rs:1267`.
- **Inline `encode_wide().chain(Some(0))`:** for example `opengear-platform/src/elevation.rs:48-49, 84-86`, `pawnio.rs:460-467`, `opengear-corsair/src/transport.rs:76`.
- **Fix:** one public function in platform.

**12. System identity WMI queries are repeated**
- **Duplicates:** `opengear-hp/src/omen.rs:325-349` (Win32_ComputerSystem and Win32_BaseBoard) and `opengear-mainboard/src/superio.rs:892-903` (`query_baseboard_product`).
- **Existing code:** `opengear-platform/src/telemetry.rs:483-512` (`query_static_info`) already reads manufacturer, model and motherboard.
- **Fix:** expose a cached `platform::system_identity()`, or a `WmiConn::query_first_str(wql, field)` helper. That helper would also shorten about 14 "first row, get field, `as_str`, trim" chains.

**13. HP OMEN setters repeat the same boilerplate (within the crate)**
- **Duplicates:** `opengear-hp/src/omen.rs:695-810` and `:855-875`. About 7 functions each repeat: elevation check, connect to `root\wmi`, `exec_hpq_bios_int`, `check_omen_wmi_rc`, and a `cfg(not(windows))` bail.
- **Fix:** one `omen_exec(method, cmd, type, payload, action)` helper.
- **Cost:** about 80 lines.

**14. HID interface/usage selector matching is written 3–4 times**
- **Duplicates:** `opengear-razer/src/model.rs:607` (`selector_matches` on `HidSelector`), `opengear-steelseries/src/model.rs:61-75` (the same check inline), `opengear-hyperx/src/tables.rs:1718` (`match_score`, a scored superset), and the usage-page filter at `opengear-corsair/src/legacy_headset.rs:146`.
- **Fix:** a core `HidSelector::matches(&DeviceInfo)`. Lower payoff because hyperx needs scoring.

**15. PawnIO re-does UAC elevation (low payoff)**
- **Duplicate:** `opengear-platform/src/pawnio.rs:460-480` builds its own `ShellExecuteW("runas")` call.
- **Existing helper:** `run_elevated_command` at `opengear-platform/src/elevation.rs:73`.
- This is probably partly intentional: PawnIO does not wait and shows a window, while the helper waits for completion and hides the window. A "no wait" option on the helper would cover both.

**Ruled out (not duplicates):**
- The CRCs: `crc16_asetek`, `crc8_platinum`, logitech `crc16_ccitt` and the razer XOR are different algorithms.
- `clamp_target` and `polling_rate_options` are used consistently, except for the HP case in finding 9.
- ASUS RAM over WMI already reuses `mainboard::ene` and `SmbusBus` correctly.
- `Zone::linear` / `Zone::single` are used consistently.

No vendor crate depends on another vendor crate.

---

## Annexe B : rapport altitude (15 constats)

## OpenGear altitude audit: fixes and features placed at the wrong depth

**Scope:** I read AGENTS.md, ARCHITECTURE.md and DEBT.md first, then checked each finding below against the code. These are design-placement issues, not bugs, except where I call out a side effect. Ranked by payoff (benefit ÷ cost).

### 1. App works out which driver owns a device by matching the id prefix, and 6 drivers break the id format (highest payoff)
- **Where the app does it:**
  - `crates/opengear-app/src/ui/devices.rs:51-67` (`rediscover_for_vendors`)
  - `crates/opengear-app/src/ui/backend.rs:1744-1762` (`reconnect_vendors` cache purge)
  - `crates/opengear-app/src/fan_watchdog.rs:67-74` (`driver_owns_id`, a workaround accepting a "legacy `<driver>_` prefix")
- **The broken contract:** `DeviceInfo.id` is documented as `<driver>:...` (`opengear-core/src/driver.rs:49`). These drivers return `corsair_...` / `nzxt_...` instead:
  - `opengear-corsair/src/commander.rs:174`, `asetek.rs:166`, `platinum.rs:238`, `psu.rs:156`, `legacy_headset.rs:167`
  - `opengear-nzxt/src/device.rs:94`
- **Side effect (from reading the code, not tested):** when a Corsair/NZXT USB device is plugged or unplugged, those devices are not removed before rediscovery, so they likely appear twice. Their frame caches are never purged either. The watchdog got a local workaround; hotplug did not.
- **Deeper fix:** the app records which driver returned each device at `discover()` time (e.g. a `Vec<(driver_name, Box<dyn Device>)>`), so ids are never parsed. Optionally, a core `DeviceId { driver, local }` type enforces the format.
- **Cost:** S–M. Keeping the current ids avoids migrating saved profiles (`device_lighting`, `fan_rules`, `fan_calibrations` are keyed by id). Normalising the ids instead needs a one-time key migration.

### 2. Fan/pump safety floors copied in 8 crates
- **Where:** pump 45 % / fan 30 % constants are redefined in:
  - `corsair/src/asetek.rs:23`, `bragi_cooling.rs:23`, `commander.rs:22`, `platinum.rs:20`, `psu.rs:23`
  - `hp/src/omen.rs:46`, `nzxt/src/proto.rs:56`, `mainboard/src/superio.rs:279,288`, `platform/src/gpu_cooling.rs:14`
- **Why:** `FanInfo` (`core/src/fans.rs:14`) has no role (pump/fan/PSU), so every driver clamps on its own.
- **Deeper fix:** add `FanInfo.role` and core floor constants per role. `clamp_target` already exists in core, so drivers only declare the role.
- **Cost:** S–M (touches every cooling driver plus their tests; needs the hardware-safety review skill).

### 3. Crash marker keeps a separate restore list per backend
- **Where:** `opengear-app/src/fan_watchdog.rs:15,20-34,185`. `wmi_restore` (ASUS curve shape) and `superio_restore` sit next to the generic `cooling_devices`, and the app imports `opengear_mainboard::restore_superio_saved_states` directly.
- **Deeper fix:** `Cooling` returns a serialisable restore token (e.g. a JSON value), and a driver method restores from it. The marker becomes `Vec<(driver, device_id, token)>`.
- **Cost:** M. DEBT.md accepts this as debt, but it is the reason the watchdog has three code paths.

### 4. Legacy vendor fields in core, migrated by id prefix in the app
- **Where:**
  - `opengear-app/src/ui/backend.rs:2180-2214`: `id.starts_with("corsair:"|"asus_aura:"|"hp_omen:")` seeds `device_lighting` from `enable_rgb`, `sync_asus_aura`, `silent_loop3_*`, `asus_argb_led_counts`, `omen_sync_rgb`. It runs on every discovery, not once.
  - `core/src/profile.rs:142-145,255-258`: `omen_zone_colors` is no longer read anywhere in the app.
  - `core/src/cooling.rs:463`: `silent_loop3_preset`, a curve named after one specific AIO product, used by `device_pump_preset` (`commands.rs:1497`).
- **Deeper fix:** one-shot migration at `AppConfig::load` (set a flag, then drop the fields), or a `Device::legacy_lighting_seed(&Profile)` hook in the driver crates. Rename the pump presets to generic names.
- **Cost:** S.

### 5. HID scanner in core: vendor table, `hidapi`, and status text the app parses
- **Where:**
  - `core/src/scanner.rs:5-52`: hard-coded K70 / B650-A / LIGHTSPEED / AlienFX / DualSense entries and protocol names ("Bragi v2", "HID++").
  - `core/Cargo.toml`: depends on `hidapi`, i.e. hardware access in core.
  - `core/src/device.rs:5-35`: `DeviceVendor` enum.
  - `app/src/ui/state.rs:265-276`: hard-coded Logitech/ASUS VID+usage checks, plus `driver_status.starts_with("Supporté")` to decide whether a device is supported.
- **Deeper fix:** add `Driver::claims(vid, pid, usage_page) -> bool` (next to the existing `usb_vendor_ids()`). "Supported" then means a registered driver claims the interface. Move the scanner to platform and drop the text matching.
- **Cost:** S–M.

### 6. Seven parallel HID I/O layers, 13 separate USB enumerations, and test sentinels in production code
- **Where:**
  - I/O traits: `AuraIo`, Corsair `HidIo`, `HxIo`, Logitech `HidIo`, `NzxtHidIo`, `RazerIo`, `SsIo`.
  - `HidApi::new()` is called once per driver (corsair ×7, logitech ×2, and the rest), so a hotplug enumerates USB about 13 times.
  - `"mock://"` path checks in production: `corsair/src/transport.rs:291,336,387`, `corsair/src/device.rs:737`, `logitech/src/headset.rs:196`.
  - `#[cfg(not(test))]` sleeps in `mainboard/src/ene.rs:184,204,239`.
- **Deeper fix:** one `HidIo` trait in platform that includes `reopen()` and `sleep()` (the mock implements them; Razer already has `sleep`), plus one shared enumeration snapshot passed to `discover`. The reopen-on-HID-error retry (`transport.rs:334-394`) lives there once.
- **Cost:** M–L (all HID crates; can be done crate by crate).

### 7. App parses ASUS's `"shutdown:"` effect-id prefix
- **Where:** `app/src/ui/commands.rs:1148,1168` decides whether an effect becomes `last_hardware` by checking `request.effect.starts_with("shutdown:")`, a naming convention from `asus/src/aura.rs:746,806`.
- **Deeper fix:** add a flag on `HardwareEffect` (e.g. `persist_as_last: bool`, or a power-off target) in `core/src/lighting.rs:115`.
- **Cost:** S.

### 8. UI hard-codes device ids and vendor setting ids
- **Where:**
  - `ui/js/views/performance.js:184-188,381`: hides `asus_wmi_cooling:mainboard` when `superio:mainboard` is present.
  - `ui/js/modals.js:139`: the "force fan speed" confirmation only appears for `superio:mainboard`; Commander, NZXT, GPU and HP direct writes get none.
  - `ui/js/views/profiles.js:12` (`"corsair.hw_profile"`), `ui/js/views/input.js:439` (`"logitech.onboard_mode"`, also used in `main.rs:788`).
  - `ui/js/state.js:260-265` (regex on vendor/model `logitech|corsair|k70` to pick images), `views/system.js:126` (vendor sort order).
- **Deeper fix:** backend metadata. A `Setting.role` ("hw_profile", "onboard_mode"); on `Cooling`/`FanInfo`, `requires_confirmation`/`direct_write` and `superseded_by`; the image comes from the device or asset catalog.
- **Cost:** M.

### 9. Per-vendor CLI subcommands in the app
- **Where:** `app/src/main.rs:409-853`: `cmd_hp_probe`, `cmd_corsair` (plus `drivers::dump_corsair_hwp`, `drivers.rs:44`), `cmd_asus`, `cmd_logitech`, and `cmd_cooling` hard-wired to `"asus_wmi_cooling"`. This contradicts "no per-vendor path".
- **Deeper fix:** generic `device list | info <id> | set <id> <setting> <value> | lighting <id> ... | eq <id>` built on the same traits as `device_set`.
- **Cost:** M. Removes about 400 lines.

### 10. Diagnostics and firmware list assume ASUS and specific vendors
- **Where:**
  - `app/src/ui/commands.rs:571-590`: the check id is `"asus_wmi"` for any curve controller.
  - `commands.rs:618-631`: a check that warns when no `asus_aura:` id is found, on every desktop.
  - `app/src/ui/state.rs:298`: the desktop BIOS link is always `rog.asus.com`.
  - `state.rs:303-308`: support URLs matched on vendor name.
- **Deeper fix:** `Driver::diagnostics()` or `DeviceInfo.support_url`; the motherboard maker comes from telemetry.
- **Cost:** S.

### 11. Stacked SMBus retries instead of a structured bus error
- **Where:**
  - `mainboard/src/ene.rs:176-254`: retries at three levels (`read_reg` ×4, fingerprint ×3 per byte, then `is_writable_ene` ×3 with 20 ms sleeps).
  - `mainboard/src/ram.rs:765-776`: rescans only `if modules.len() == 1`.
  - `lock_smbus()` is taken by hand at 6 call sites (`ram.rs:734,806,840`, `smbus.rs:240`, `asus/src/ram_wmi.rs:92,122,143`).
  - Module routing by string tag: `ram.rs:916` `handles(&str)`, and `ene.rs:31` defaults to `"asus_wmi"`.
- **Root cause:** `SmbusBus::read_byte_data -> Option<u8>` cannot tell "busy" from "no device".
- **Deeper fix:** `Result<u8, SmbusError::{Busy, Nack, Timeout}>`, with retry-on-Busy inside the bus implementation and a lock-guard type required to obtain a bus. Use an enum or backend index instead of the string tag.
- **Cost:** M (needs the hardware-safety review).

### 12. Voice calibration bypasses `Device`
- **Where:**
  - `app/src/ui/commands.rs:1809-1868` (`voice_calibrate_step`): calls `opengear_platform::voice_apo` and `mic_monitor` directly, then finds `"platform:voice-apo"` and sends the magic setting `"voice.apo.reload_persisted"` to resync its cache.
  - `ui/js/views/voice.js` is a dedicated screen tied to `VOICE_DEV_ID`, repeating about 25 setting ids.
- **Deeper fix:** make calibration an action or setting of `VoiceMicDevice`. Range/unit metadata on `Control` lets a generic renderer cover most of the screen.
- **Cost:** S (backend), M (UI).

### 13. GPU vendor code in `opengear-platform`
- **Where:**
  - `platform/src/gpu_cooling.rs` (2174 lines): NVIDIA NVML, AMD ADL2 and ADLX.
  - `platform/src/telemetry.rs:244-260`: a second NVML loader.
- **Why it matters:** violates "nothing brand-specific in platform"; `VENDOR_MARKERS` has no entry for these.
- **Deeper fix:** an `opengear-gpu` (or `-nvidia`/`-amd`) crate registered in `drivers.rs` and `VENDOR_MARKERS`, with one shared NVML loader.
- **Cost:** S–M (mostly moving code).

### 14. App calls WASAPI/COM directly
- **Where:** `app/src/audio_ext.rs:124-185,358` uses `IMMDeviceEnumerator`, `IAudioEndpointVolume`, `CoCreateInstance`, while platform already owns audio capture (`mic_monitor.rs`). This is a Windows service in the app layer, and the `APP_FORBIDDEN` list does not catch it.
- **Deeper fix:** move it to platform and add `CoCreateInstance` / `IMMDevice` to `APP_FORBIDDEN`.
- **Cost:** S.

### 15. Device type and capabilities inferred from product-name text inside driver crates (low)
- **Where:**
  - `corsair/src/device.rs:470-498` (`contains("k70"|"hs80"|"capellix"...)`)
  - `razer/src/model.rs:137,316,522,861`
  - `hyperx/src/tables.rs:192,337-355`
- **Why it's low:** the code is in the right crate, but the capability belongs as a flag in the generated device tables.
- **Deeper fix:** add those flags to the tables.
- **Cost:** S per crate.

### Bandaids I looked at and consider acceptable
- `fan_watchdog.rs:138` rename retry and `:325` 500 ms sleep: harmless.
- Installer `taskkill` (`tray_icon.rs:1464`): covered by the watchdog marker.
- SuperIO EC handshake retries (`superio.rs:1493`): a real chip protocol.
- HID++ busy retry on error 0x08 (`logitech/src/hidpp.rs:569`): a structured error, the right depth.

### Quickest wins
#7, #10 and #14 are about a day each. #1 and #2 give the most safety and correctness per line changed.

---

## Annexe C : rapport simplification (13 constats)

I found 13 simplification opportunities, ranked by payoff below. I read the code for every one. Nothing was changed, and none of these are bug reports.

**1. SuperIO: two restore paths that do the same thing** (high payoff)
- Where: `crates/opengear-mainboard/src/superio.rs` — `restore_fan_auto` at 1808-1912 and `restore_saved_states` at 1914-2055.
- Both functions repeat the same 4-arm `match chip.family` restore logic. The first uses `?`, the second chains `.and_then`, nested up to 9 levels deep.
- Simpler form: write one `restore_channel(&sess, chip, &SuperIoSavedState) -> Result<()>` and call it from both. `restore_fan_auto` then just builds a `SuperIoSavedState` from the saved slot and clears the slot on `Ok`. That removes about 110 lines.
- Drift has already started: `restore_fan_auto` skips the `index >= chip.fan_count` guard that `restore_saved_states` applies for the NuvotonBank and ITE families.

**2. SuperIO: `set_fan_pwm` is one 290-line function** (high)
- Where: `superio.rs:1515-1806`.
- Each of the 4 family arms repeats the same skeleton: bounds check, read current, save to `saved_states` (the same `if let Ok(mut guard)… is_none()` block 4 times), write, release lock / sleep 25 ms / re-acquire, read back, roll back, format the message.
- Simpler form:
  - a small per-family `ChannelOps { read_state, apply(state), readback_ok(target) }` (an enum method or 4 small functions);
  - one generic driver function for the verify/rollback skeleton;
  - shared helpers `pct_to_raw` / `raw_to_pct` (that arithmetic appears 10 times);
  - `ite_ctrl_regs(spec)` (the `alt_regs` selection appears 4 times);
  - `relock()` (`NamedMutexGuard::acquire(ISA_MUTEX…)` appears 7 times).
- Estimated saving: about 150 lines. The rollback and safety logic would live in one place, which also makes `hardware-safety-review` easier.

**3. Full profile clone on every backend loop tick** (high: simplicity and hot-path cost)
- Where: `crates/opengear-core/src/profile.rs:456` has only `active_profile_mut(&mut self)`; there is no `&self` accessor.
- This forces `let prof = self.config.active_profile_mut().clone()` at 11 sites, including:
  - `backend.rs:1437` (`lighting_activity_flags`) and `:1491` (`has_pending_live_frame`), both called on every `run_loop` iteration, which can be as often as every 12 ms;
  - `:1523` (`push_live_rgb_frame`, every 35 ms);
  - also `backend.rs` 350, 461, 485, 1880, 1942, `state.rs:243`, `commands.rs:1871`.
- Each clone copies the whole `KeyboardProfile` (bindings, layers, `device_lighting`, per-key colours).
- Simpler form: add `fn active_profile(&self) -> &KeyboardProfile` and borrow fields separately (`let prof = self.config.active_profile(); for d in &mut self.driver_devices {…}`). Read-only helpers such as `profile_needs_input_engine` can then take `&self`.

**4. `handle_cmd_inner` is a single 1,260-line match** (high)
- Where: `crates/opengear-app/src/ui/commands.rs:788-2050`, about 92 arms.
- Simpler form: split by domain into `cmd_input_*`, `cmd_lighting_*`, `cmd_cooling_*` and `cmd_profile_*` methods in separate files (the match stays as a thin router).
- Fold the 8 nearly identical binding arms at 1533-1650 (`input_{set,remove}_{,mouse_}{,layer_}binding`) into 2 arms. They pick the target map from `p["button"]` vs `p["key"]` and `p["layer"]`. That saves about 90 lines.
- The `sync_input_rules(); persist_config(); [sync_tray_state();] Ok(self.full_state_json())` tail appears 32 times; a `commit_and_state()` helper would cover it.
- Side issue: the 8 arms already disagree. The two layer `set` arms auto-start the input engine and skip `sync_tray_state`; the plain-key set arm does not start the engine.

**5. `BackendEngine::new` and `new_headless` duplicate a 45-field struct literal** (medium-high)
- Where: `crates/opengear-app/src/ui/backend.rs` — `new` at 297-344, `new_headless` at 376-423.
- Simpler form: `new` calls `new_headless(path, config, devices)`, then overrides the ~10 fields that differ (drivers, telemetry, plans, laptop, wake window, `headless = false`), or the defaults move into a `Default`-style constructor.
- Saves about 45 lines and stops every new field from having to be added twice.
- Also, `new` at 350-359 re-implements a weaker copy of `profile_needs_input_engine()` (`backend.rs:1848`). It misses layers and reactive effects. Call the method instead.

**6. `run_loop` is 365 lines; the hotplug JS emit is copy-pasted 12 times** (medium)
- Where: `backend.rs:911-1276`. The string `"window.__ogHotplug && window.__ogHotplug({st});"` appears at 832, 847, 996, 1067, 1154, 1181, 1299, 1309, 1319, 1329, 1406 and 2043.
- Simpler form:
  - a `fn emit_state(&mut self, proxy)` helper;
  - move the inline blocks out as methods: foreground and auto-profile switching (1001-1072), smart-fan tick (1094-1142), and laptop poll;
  - put the 11 `last_*: Instant` locals in one `Timers` struct with `due(&mut self.x, interval)`.

**7. Input hook: the "suppress on down, swallow the matching up" block is repeated about 11 times** (medium)
- Where: `crates/opengear-input/src/engine.rs` — `keyboard_hook_inner` at 1284-1370 (about 5 copies) and `mouse_hook_inner` at 1522-1650 (6 copies, each with an extra `if let Some(s) = slot … else { return 1 }` level).
- Simpler form: `fn swallow_key(vk, is_down) -> bool` and `fn swallow_mouse(slot: Option<usize>, is_down) -> bool`. Each arm becomes `do_side_effect(); if swallow(..) { return 1; }`.
- Removes about 70 lines and 2-3 nesting levels from the two biggest functions in the crate (320 and 235 lines).

**8. GPU cooling: a private trait that copies `Cooling`, plus a pure forwarding wrapper** (medium)
- Where: `crates/opengear-platform/src/gpu_cooling.rs` — the `GpuCoolingBackend` trait at 135-146, and `GpuCoolingDevice` at 1875-1923 whose `Cooling` impl only forwards 5 methods to `Box<dyn GpuCoolingBackend>`.
- Simpler form: `trait GpuCoolingBackend: Cooling + Send { fn meta(&self) -> GpuMeta; }`, or have each of the 3 backends implement `Device + Cooling` directly. That drops the 5 forwarding methods and 15 one-line getter impls (`id`, `vendor`, `model`, `firmware`, `backend_label` × 3).
- The 2,174-line file could also split by vendor: `gpu_cooling/{nvml,adl,adlx}.rs`.

**9. Driver discovery: the same "filter active drivers, then parallel discover" code three times** (medium)
- Where: `crates/opengear-app/src/ui/devices.rs` — `rediscover_for_vendors` at 45-96, `discover_all` at 100-121, `discover_dormant_wireless` at 125-165.
- Each one re-implements "filter by `experimental` + opt-in, if `len <= 1` run serially, else `thread::scope` spawn/join". `rediscover_for_vendors` also evaluates the same filter twice (51-58 and 70-76).
- Simpler form: `fn active(drivers, enabled) -> impl Iterator` plus `fn par_map<F>(drivers, f) -> Vec<Box<dyn Device>>`. Saves about 50 lines.

**10. Legacy profile fields kept forever, with brand-prefix logic in the app** (medium; listed in DEBT.md)
- Where: `crates/opengear-core/src/profile.rs:140-151, 255` (`sync_asus_aura`, `asus_argb_led_counts`, `silent_loop3_*`, `omen_sync_rgb`) and `crates/opengear-app/src/ui/backend.rs:2176-2222` (`seed_and_resize_device_lighting`).
- These fields are read only once, when seeding `device_lighting`. They are still re-serialized on every save.
- The seeding also matches on `"corsair:"`, `"asus_aura:"` and `"hp_omen:"` id prefixes inside `opengear-app`, which is against the spirit of AGENTS.md.
- Simpler form: make the fields deserialize-only (`skip_serializing`), grouped in one `#[serde(flatten)] legacy: LegacyLighting`. Once a profile has seeded `device_lighting`, clear `legacy`. Later, drop the fields and the prefix branches (the default becomes `enabled = prof.enable_rgb` / `false`).
- Same function, 2210-2222: `counts_map` deep-clones every zone count only to get around the borrow. With `active_profile(&self)` from finding 3, it can iterate directly.

**11. `tray_icon.rs` is 1,730 lines covering about 5 unrelated jobs** (low-medium)
- Where: `crates/opengear-app/src/tray_icon.rs`. Tray and icon code is 1-810; single-instance mutex, scheduled task, autostart, shortcuts, install and uninstall are 817-1650.
- Simpler form: move 817-1650 into `install.rs` (only 5 call sites in `main.rs` reference those functions). This is a pure move with no logic change.

**12. Undo snapshot taken by serializing the config to JSON twice** (low-medium)
- Where: `commands.rs:324-333`. Every undoable command clones `AppConfig`, serializes it to JSON before and after, and compares the strings. The stack is a `Vec` trimmed with `remove(0)`.
- Simpler form: derive `PartialEq` on `AppConfig` (most nested types already derive it, see `profile.rs:12-74`), compare `before != self.config`, and use a `VecDeque` with `pop_front`.
- Smaller fix in the same function: the duplicated `ui["can_undo"]` / `ui["undo_label"]` writes at 334-340 can share one `if let Some(ui) = res.get_mut("ui").or(...)`.

**13. Dead code and test-only shims** (low; easy removals)
- `superio.rs:488-499` `identify_nuvoton` and `superio.rs:565-569` `identify_ite`: tuple wrappers marked `#[cfg_attr(not(test), allow(dead_code))]`, used only by the tests. Make the tests assert on `identify_nuvoton_bank` / `identify_ite_spec` fields and delete the wrappers.
- `crates/opengear-platform/src/wmi.rs:54` `WmiVal::as_i64`: `#[allow(dead_code)]` with no reason given (AGENTS.md §4 asks for one), and no callers.
- `crates/opengear-app/src/system_events.rs:21` `SysEvent::id`: test-only; drop it or use `Debug`.
- Unused re-exports in `crates/opengear-mainboard/src/lib.rs:22-27`: `set_superio_fan_pwm`, `safe_superio_duty` (test-only), `restore_all_superio_fans_auto`, `restore_superio_fan_auto` and `set_superio_fan_pwm_with_floor` have no callers outside the crate. Make them `pub(crate)`, and delete `set_superio_fan_pwm` (`superio.rs:2079`), which only adds the default floor.
- `crates/opengear-hp/src/omen.rs:1323-1334` `trait HpqBiosInt`: an extension trait with a single implementor (`WmiConn`). A free function `exec_hpq_bios_int(&WmiConn, …)` is simpler.

I did not flag `crates/opengear-razer/src/tables.rs` (8.9k lines), `crates/opengear-hyperx/src/tables.rs` or `crates/opengear-steelseries/src/tables.rs`, because the docs say these tables are generated by `tools/protocol-lab/`. I also left the per-crate `HidIo`, `HxIo` and `SsIo` traits alone: they are mock seams, and the architecture rule forbids sharing them between vendor crates.

---

## Annexe D : rapport efficacité (15 constats + points secondaires)

## OpenGear efficiency audit (wasted work only, not bugs)

I read AGENTS.md and docs/ARCHITECTURE.md first, then checked every item below in the code. Costs are estimates from reading the code; none were measured on real hardware. Findings are ranked by impact.

### 1. `full_state_json` launches `schtasks.exe` on every state rebuild (HIGH)
- **Where:**
  - `crates/opengear-app/src/ui/state.rs:362` sets `"autostart": is_autostart_enabled()`.
  - That calls `task_enabled_state` in `crates/opengear-app/src/tray_icon.rs:1038-1049`, which runs `Command::new("schtasks").args(["/Query","/TN",..,"/XML"]).output()`.
- **How often:** `full_state_json` is the return value of 58 commands in `commands.rs`. It is also sent on hotplug, tray actions, fan-calibration steps and profile auto-switch.
- **Cost:** about 50–150 ms per call (a new process plus a Task Scheduler query), blocking the backend thread. It also allocates the XML output.
- **Cheaper:** cache the autostart state in the engine. Update it only in `set_autostart_enabled` and once at startup.

### 2. Logitech wireless re-probe blocks the backend thread every 5 s while the UI is open, and on every `get_state` (HIGH)
- **Where:**
  - Timer: `backend.rs:1169-1185`. `get_state` also calls it synchronously at `commands.rs:797`.
  - Spawning: `devices.rs:125-152` spawns one thread per active driver, but only Logitech overrides `discover_dormant_wireless`; the default in `opengear-core/src/driver.rs:464` returns an empty Vec.
  - Probe: `hidpp.rs:302` (`HidApi::new`, a full HID enumeration), plus another `HidApi::new()` per candidate at `hidpp.rs:390`. It then pings slots 0xFF and 1..6 (`hidpp.rs:421-438`). `request_once` doubles each timeout (`hidpp.rs:592`, deadline = timeout × 2).
- **Cost:** when a receiver's paired device is asleep, about 100 + 240 + 5×100 ms, i.e. up to ~0.8 s blocked every 5 s. It also does N+1 full HID enumerations and about 14 thread spawns per tick. RGB and RPC replies stall during that time.
- **Cheaper:**
  - Run the probe on a worker thread and post the result back as a `BackendMsg`.
  - Only spawn threads for drivers that override the hook.
  - Pass one shared device list instead of re-enumerating.
  - Back off exponentially on receivers that keep not answering.
  - Use `HidApi::new_without_enumerate()` to open by path.

### 3. Corsair live RGB: per-frame blocking waits and sleeps on the backend thread (HIGH)
- **Where:**
  - `crates/opengear-corsair/src/transport.rs:404-421`. The first chunk waits up to `SHORT_TIMEOUT_MS` (15 ms) for an ACK, plus `sleep(2ms)` if none arrives. Every continuation chunk does `sleep(1ms)`.
  - Called from `write_handle_data` at `transport.rs:426-461`.
  - `push_live_rgb_frame` (`backend.rs:1599-1703`) calls `set_frame` on every device one after another, on the backend thread.
- **Cost:** a per-key keyboard frame (about 400–600 bytes, ~10 chunks) takes roughly 10–25 ms. At 30 fps that is 30–75 % of the backend thread's time, and every other device and RPC waits behind it.
- **Cheaper:**
  - Drop the per-chunk sleep, or only throttle when a write returns would-block.
  - Don't wait for the ACK on every frame (for example, check it every N frames).
  - Move each device's `set_frame` to its own streaming worker thread that keeps only the latest frame.

### 4. RAM RGB: PawnIO SMBus session reloaded every frame, plus full re-fingerprint (HIGH, safety-sensitive)
- **Where:**
  - `ram.rs:818` calls `PawnIoSmbus::open`, which calls `PawnIoSession::load_file` (`smbus.rs:107`): a disk read, a driver open and a module-load IOCTL, every frame.
  - `ene::apply_direct` (`ene.rs:530`) re-runs `is_writable_ene` each frame: 16 fingerprint reads, 6 vendor reads (12 transfers), and up to 3 × 20 ms retry sleeps (`ene.rs:241`).
- **Cost:** at `max_fps` 2, roughly 50–300 ms of backend blocking per frame with 2–4 DIMMs, of which about 28 bus transfers per DIMM per frame are checks rather than colour writes.
- **Cheaper:**
  - Cache the session per controller, the way `cpu_temp.rs:15` already does.
  - Cache "verified" per session and re-verify only after an error, resume or hotplug.
  - The second point touches the "no write without verified fingerprint" rule, so it needs the `hardware-safety-review` skill.

### 5. SuperIO writes re-detect the chip on every call (MEDIUM-HIGH)
- **Where:** `superio.rs:1522` (`set_fan_pwm`), `1820` (restore one fan), `1924` (restore saved states). Each calls `detect_and_prepare` (`superio.rs:944`), which:
  - reads `LpcIO.bin` from disk and loads it into the driver,
  - probes ports 0x2E/0x4E,
  - runs a WMI `Win32_BaseBoard` query on EC boards (`superio.rs:960`, `891-903`).
- `SuperIoCoolingDevice::set_fan(None, …)` (`superio.rs:2216+`) loops over channels, so this runs once per channel. Each channel also sleeps ≥25 ms, then a full `refresh()` follows.
- **Cost:** with 7 channels, 7 module loads, possibly 7 WMI connections, and more than 175 ms of sleeps.
- **Cheaper:** reuse the cached `SNAPSHOT_SESSION` (`superio.rs:1079`) for writes, under the same ISA mutex. Do the bulk write in one session.

### 6. `run_loop` deep-clones the active profile three times per wake (MEDIUM)
- **Where:**
  - `backend.rs:1437` (`lighting_activity_flags`), `1491` (`has_pending_live_frame`), `1523` (`push_live_rgb_frame`).
  - Also `1597` (`device_placements.clone()`) and `1604` (per-device `cfg.clone()`).
  - `KeyboardProfile` holds BTreeMaps of bindings and macros, layers, per-key RGB and `device_lighting`.
- **How often:** the loop wakes every 12 ms while animated RGB is on (`backend.rs:955-960`).
- **Cost:** about 83 wakes/s × 3 deep clones, i.e. thousands of heap allocations per second, even when no frame is due (`rgb_interval` is 35 ms).
- **Cheaper:** borrow instead of cloning. Resolve the active profile index once and split borrows between `config` and `driver_devices`, or keep it as `Arc<KeyboardProfile>`. Compute the three flags in one pass and only when the config changes, using a generation counter.

### 7. `Lighting::zones()` is rebuilt for every device on every frame (MEDIUM)
- **Where:**
  - `backend.rs:1630`.
  - Corsair's implementation (`opengear-corsair/src/model.rs:905-925`) calls `active_keymap()`, which allocates a `Vec<KeyDef>`, then does a linear `raw_keys.find` for each key and allocates 2 Strings per LED.
- **Cost:** roughly 14k comparisons and about 250 allocations per keyboard per frame at 30 fps.
- **Cheaper:** cache the `Vec<Zone>` per device, invalidated on `resize_zone`, layout change or reconnect. Keep `frame_len` cached too.

### 8. The same HID enumeration is done several times per discovery or hotplug (MEDIUM)
- **Corsair:** `CorsairDriver::discover` (`opengear-corsair/src/model.rs:120-141`) runs 6 sub-discoveries in sequence, and each calls `HidApi::new()` (`asetek.rs:135`, `commander.rs:143`, `platinum.rs:207`, `psu.rs:125`, `legacy_headset.rs:132`, `transport.rs:169`). `open_candidate` calls `HidApi::new()` again just to open a path (`transport.rs:199`), once per subdevice.
- **Backend:**
  - `reconnect_all` scans twice in a row: `backend.rs:1781` `scan_hid_devices` then `1782` `compute_hid_signature`.
  - `check_hotplug` scans at `1707`, then `reconnect_vendors` scans again at `1764`.
- **Cost:** each windows-native `HidApi::new` takes about 20–100 ms. Corsair alone puts 7 or more of them in sequence on the startup and hotplug critical path.
- **Cheaper:**
  - Enumerate once per pass and pass the device list down.
  - Use `HidApi::new_without_enumerate()` plus `open_path`.
  - Derive the signature from `scanned_devices` with `signature_from_detected`.

### 9. Startup: `TelemetryCollector::new()` runs serially before parallel discovery (MEDIUM)
- **Where:** `backend.rs:224` runs before the `thread::scope` at `226`. It does a WMI connection and 5 queries (`telemetry.rs:477-547`) and initialises NVML/ADL2 (`telemetry.rs:378-386`).
- **Cost:** about 100–500 ms added to time-to-first-device. NVML init is known to be slow.
- **Cheaper:** build it inside the scope in a spawned thread. Both readers are already `unsafe impl Send` (`telemetry.rs:122,252`), so it can be built there and moved back. Also reuse `static_info.motherboard` instead of SuperIO's own `Win32_BaseBoard` query.

### 10. `telemetry_json` re-creates the WASAPI enumerator every second (MEDIUM-LOW)
- **Where:** `state.rs:191` calls `read_audio_state()` (`audio_ext.rs:199-229`). Each call does a COM init, two `CoCreateInstance(MMDeviceEnumerator)`, and four `Activate` calls. It runs every 1 s while the UI is open.
- **Cost:** about 1–5 ms of backend time per second, plus COM churn.
- **Cheaper:** cache the enumerator, endpoints and `IAudioEndpointVolume` / `IAudioMeterInformation`, the way `RENDER_METER_CACHE` does, or register `IAudioEndpointVolumeCallback` and `IMMNotificationClient`.

### 11. Undo detection clones the whole config and serialises it twice per command (MEDIUM-LOW)
- **Where:** `commands.rs:324-328` does `self.config.clone()` plus two `serde_json::to_string`.
- **Cost:** scales with profile count, macros and per-key maps; several ms and hundreds of KB allocated per RPC. That adds up on frequent sliders other than `set_rgb_config`.
- **Cheaper:** a config generation counter or dirty flag set by mutators, then clone only when it changed. Or compare with `PartialEq` and skip the JSON.

### 12. Input hook: clones and lookups inside the low-level hook callback (MEDIUM-LOW)
- **Where:**
  - `engine.rs:1183`: `resolve_vk(...).cloned()` deep-clones the `KeyAction` on every event of a bound key, including key-up and OS auto-repeat. For `Macro` that means a `Vec<MacroStep{key:String}>` copy each time.
  - `keys.rs:344`: `key_name_to_vk` does `to_ascii_uppercase()` (an allocation) plus a linear scan of 136 entries. It runs per remap press (`engine.rs:1294`), twice per TapHold (`1356`), and per macro step per loop in `play_macro_steps_once` (`engine.rs:853`), which repeats at up to 125 Hz.
  - `engine.rs:961-962`: `start_repeat_macro` spawns an OS thread from inside the hook (about 50–100 µs inside the hook's time budget).
- **Cheaper:** pre-resolve names to VK / mouse targets in `update_rules`, and store rules as `Arc<KeyAction>` or compiled enums. Use a persistent repeat-worker thread fed through a channel.

### 13. Audio: mic monitor polls, and the DSP computes transcendentals per sample (LOW-MEDIUM, long-running)
- `mic_monitor.rs:221` sleeps 2 ms in a loop, so about 500 wakeups per second for the whole monitoring session. Cheaper: event-driven WASAPI (`AUDCLNT_STREAMFLAGS_EVENTCALLBACK` + `WaitForSingleObject`).
- `voice_dsp.rs:591,599,611,621,658,677` call `lin_to_db` / `db_to_lin` (log10 / powf) 4–6 times per frame at 48 kHz, inside audiodg. That is about 250k transcendental calls per second, roughly 0.5–1 % of a core. Cheaper: compare envelopes against thresholds pre-converted to linear, or compute gains every 16–32 samples and interpolate.
- Minor: `audio_ext.rs:73` recomputes 512 Hann `cos()` values per FFT (make it a const table), and `audio_ext.rs:497` allocates a 2 KB Vec per frame.

### 14. Duplicate sensor pollers and missing negative caching (LOW-MEDIUM)
- SuperIO is read twice every 3 s: by the sensors thread (`ui/mod.rs:320` → `sensors.rs:46`) and by `SuperIoCoolingDevice::refresh` through `poll_cooling` (`superio.rs:2212`, `backend.rs:577`). Each read takes the ISA mutex.
- `sensors.rs:78-90` reconnects WMI to both LibreHardwareMonitor and OpenHardwareMonitor namespaces every 3 s whenever motherboard temperature or fans are missing, even when neither tool is installed.
- `cpu_temp.rs:79-90` reloads `AMDFamily17.bin` and `IntelMSR.bin` from disk into the driver every tick when neither works for this CPU.
- NVML/ADL2 are initialised and polled separately by `telemetry.rs` and `gpu_cooling.rs`.
- **Cheaper:** one shared snapshot owner; remember failures (re-probe every few minutes); share a single GPU reader.

### 15. `Device::info()` returns an owned value and is used as an ID lookup in loops (LOW, everywhere)
- **Where:** `DeviceInfo` holds 3–4 Strings, and some implementations build one with `format!` on every call (e.g. `superio.rs:2183`). Hot uses:
  - `device_mut` (`devices.rs:171`) does a linear `find(|d| d.info().id == id)`.
  - `poll_cooling` runs every 1 s even with the UI hidden (`backend.rs:571-597`), followed by an allocating `overridden_cooling_ids`.
  - About 4N calls per RGB wake in finding 6.
- **Cheaper:** add `fn id(&self) -> &str` to `Device`, or keep a parallel `Vec<String>` of IDs. Skip `poll_cooling` when no device has a keep-alive or is overridden, and the UI is closed.

### Smaller items checked, not ranked
- `keyboard_view` is rebuilt every 2 s during the reactive-typing effect (`backend.rs:1415-1429`; it calls `ToUnicodeEx` for every key). It could key on keyboard-layout (HKL) changes instead.
- The 30 s fallback hotplug poll (`backend.rs:1149`) duplicates the already debounced `WM_DEVICECHANGE` handling (`system_events.rs:189-200`).
- The foreground-app poll every 750 ms could use `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`.

### Notes
- Findings 4 and 5 change how SMBus and SuperIO write paths reuse or verify state. AGENTS.md §3 requires the `hardware-safety-review` skill for those.
- Sleeps such as the ASUS 12 ms Direct-mode settle (`aura.rs:613,793`) only run once per mode change, so I excluded them.
