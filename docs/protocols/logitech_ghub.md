# Logitech HID++ 2.0 & Centurion Protocol Notes (G HUB 43.8.4)

Notes on the HID++ 2.0 and Centurion features implemented in `crates/opengear-logitech/`, with
the origin of every fact in the [Provenance](#provenance) section. Where a public Logitech
specification exists it is the reference and wins over any other source; this file and
[logitech.md](logitech.md) must agree.

Public Logitech specifications used:

- Logitech's published "HID++ 2.0" folder:
  https://drive.google.com/drive/folders/0BxbRzx7vEV7eWmgwazJ3NUFfQ28 (`x0000_root_v2`,
  `x1982_backlight_v2`/`v3`, `x2121_hires_wheel_v1`, `x8310_audioeq_v2`, …).
- Partial mirror of older revisions: https://lekensteyn.nl/files/logitech/ (`x0000_root`,
  `x2121_hires_wheel` v0, `x2130_ratchetwheel`, `x2205_pointermotionscaling`).

Feature discovery: an ID is only used when the device lists it in its feature table (root
`0x0000` getFeature locates `0x0001` FeatureSet, which enumerates `index → ID`; an absent
feature resolves to index 0 = "not found" per the public root spec). A feature the device does
not list is never addressed and its setting is hidden.

## Mouse Features (HID++ 2.0)

| Feature ID | Name | Functions | Notes |
|---|---|---|---|
| `0x2005` | `BUTTON_SWAP_CANCEL` | `fn 0` get, `fn 1` set (`[0/1]`) | Hardware primary left/right button swap |
| `0x2121` | `HIRES_WHEEL` | `fn 0` getWheelCapability, `fn 1` getWheelMode, `fn 2` setWheelMode (`[mode]`), `fn 3` getRatchetSwitchState | Mode byte: **`bit 0 = target`** (1 = wheel diverted to HID++ notifications, no native scrolling), `bit 1 = hi-res`, `bit 2 = invert` (native HID reports only), `bit 3 = analytics` (v1). Capabilities byte 1: `bit 2 = hasInvert`, `bit 3 = hasSwitch`. OpenGear reads `fn 1` and rewrites the byte with only the resolution or invert bit changed; invert is offered only when `hasInvert` is set. |
| `0x2130` | `RATCHET_WHEEL` (standard / low-res wheel) | `fn 0` GetWheelMode, `fn 1` SetWheelMode | `bit 0 = divert` (0 = HID, 1 = HID++ notifications). Not a ratchet / free-spin switch (that is `0x2110` SmartShift). Not used by OpenGear. |
| `0x2205` | `POINTER_MOTION_SCALING` | `fn 0` get (`u16 BE`), `fn 1` set (`[hi, lo]`) | 8.8 fixed point (`0x0100` = 100 %) |
| `0x2400` | `HYBRID_TRACKING` | `fn 0` get, `fn 1` set (`[0/1]`) | BHOT hybrid optical-mechanical switch power saving |
| `0x8103` | `GLOBAL_DEVICE_SETTINGS` | `fn 2` read tag, `fn 5` write tag | `0x0001` = PowerSavingTimeout (min), `0x0002` = PowerOffTimeout (min) |

## Keyboard Features (HID++ 2.0)

| Feature ID | Name | Functions | Notes |
|---|---|---|---|
| `0x1982` | `BACKLIGHT` | `fn 0` getBacklightConfig, `fn 1` setBacklightConfig (persistent, NVM), `fn 2` getBacklightInfo, `fn 3` setBacklightEffect (RAM) | Layout in [logitech.md § 4.1](logitech.md). OpenGear reads the configuration first and writes it back with only `bcklEn` (and, on v3 with permanent manual mode, mode + level) changed; it refuses to write if the read is short or invalid. |
| `0x1983` | `KEYBOARD_BACKLIGHT` | `fn 0` get, `fn 1` set (`[enabled, 0, level 0..7]`) | Unconfirmed: no public spec. Fallback when `0x8040` and `0x1982` are absent. |
| `0x1B08` | `ANALOG_KEYS` | Capability detection | Rapid Trigger & Key Priority capable analog keyboards (e.g. PRO X TKL RAPID) |
| `0x4540` | `KB_LAYOUT` | `fn 0` get (`r[0]`) | Physical layout (`1=ANSI, 2=ISO, 3=ABNT, 4=JIS`) |

## Headset & Audio Features (Centurion `0x01xx` / `0x03xx` / `0x06xx` / `0x09xx`)

None of the Centurion features has a public Logitech specification. All rows below are
unconfirmed on real hardware.

| Feature ID | Name | Functions | Notes |
|---|---|---|---|
| `0x0110` | `CENTURION_LED_BRIGHTNESS` | `fn 0` get, `fn 1` set (`[0..=100]`) | Headset LED brightness % |
| `0x030A` | `CENTURION_BT_GAMING_MODE` | `fn 0` get, `fn 1` set (`[0/1]`) | Bluetooth low-latency gaming mode |
| `0x0605` | `CENTURION_ANC` | `fn 0` get, `fn 1` set (`[0..=2]`) | `0=Off, 1=ANC, 2=Transparency`. An earlier note gave `fn 0` info / `fn 1` get / `fn 2` set; neither layout can be confirmed. OpenGear only writes `fn 1` (harmless under both readings) and reports the mode as applied only when `fn 0` reads it back; `fn 2` is never sent. |
| `0x060B` | `CENTURION_HEADSET_TONES` | `fn 0` get, `fn 1` set (`[0/1]`) | Voice prompts / audio tones |
| `0x060E` | `CENTURION_AI_NOISE_REDUCTION` | `fn 0` get, `fn 1` set (`[0/1]`) | Hardware AI mic noise reduction |
| `0x0611` | `HEADSET_MIC_GAIN` | `fn 1` get, **`fn 2`** set (`[0..=100]`) | Hardware microphone gain (`fn 0` is info) |
| `0x0618` | `CENTURION_BATTERY_SAVER` | `fn 0` get, `fn 1` set (`[0/1]`) | Eco / battery saver mode |
| `0x0636` | `CENTURION_ONBOARD_EQ` | `fn 0` info (`[count, (freq BE16, min i8, max i8) × count]`), `fn 1` get `[slot]`, `fn 2` set `[slot, gains…]` | Fallback hardware EQ when `0x8310` is absent. Bands and bounds are read from `fn 0`; when the table is incomplete (a 16-byte report holds only 3 band descriptors) or implausible, OpenGear falls back to 5 bands `[80, 240, 750, 2200, 6600]` / 10 bands `[32 … 16000]` Hz and ±12 dB. |
| `0x0639` | `CENTURION_FOOTSTEP_DETECTION` | `fn 0` get, `fn 1` set (`[0/1]`) | FPS footstep audio boost |
| `0x0900` | `CENTURION_LOGIVOICE` | `fn 0` get, `fn 1` set (`[0/1]`) | Blue VO!CE / LogiVoice hardware DSP toggle |

## Provenance

Reconstructed from the repository history (`git log -p --follow` on
`crates/opengear-logitech/src/*.rs`, `docs/protocols/logitech.md`, this file) and the source
comments those commits added. "Binary analysis" means static analysis of Logitech's own
G HUB / Blue VO!CE binaries installed on the maintainer's machine, for interoperability; no
Logitech code was copied. The history names the tool only for the APO DLL (Ghidra 12.2); for
`lghub_agent.exe` the maintainers state Ghidra was also used, but no commit records it.

| Source | Facts | Evidence in history |
|---|---|---|
| Public Logitech spec | `0x0000` root getFeature ("not found" = index 0); `0x1982` Backlight full layout; `0x2121` HiRes Wheel bits and capabilities; `0x2130` divert-only semantics; `0x2205` 8.8 scaling; `0x8310` EQ functions, `persistence` / `location` values | Re-checked against the URLs above while fixing the audit (December 2026). Before that, the `0x2121` bit order, the `0x2130` "free-spin" meaning and the `0x1982` one-byte write in this repo contradicted these specs. |
| Binary analysis of `lghub_agent.exe` (G HUB 43.8.4) | Centurion IDs `0x0110`, `0x030A`, `0x060E`, `0x0639`, `0x0900`; `0x1B08`, `0x2005`, `0x2006`, `0x2400`, `0x4540`, `0x8088`; the function layouts in the tables of this file, incl. `0x0611` set = `fn 2` and the former `0x2121` / `0x2130` descriptions | Commit `6b2c4a8` (2026-11-28): comments "verified from G HUB 43.8.4 lghub_agent.exe", "verified in G HUB 43.8.4", and this file's former header "verified from `lghub_agent.exe` (`43.8.4`)". |
| Binary analysis of `lghub_agent.exe` (version not recorded) | Centurion IDs `0x0108`, `0x0600`, `0x0601`, `0x0605`, `0x060B`, `0x0618`, `0x0636`; `0x1982`/`0x1983`/`0x1990`, `0x2130`, `0x40A2`/`0x40A3`, `0x4523`, `0x8010`, `0x8080`/`0x8081`, `0x8305` IDs; `0x8103` tags (`Feature8103GlobalDeviceSettings`); `0x4521` mask (`Feature4521DisableKeys::fn2`); `0x8061` mask at response byte 1 | Commit `9754761` (2026-11-25): comment "verified from G HUB lghub_agent.exe & hardware traces" and the class names quoted in comments. |
| G HUB data files | Battery power model / rated autonomy (`powermodel`, `pro_x_wireless_mouse/battery/battery.xml`); EQ presets named "(Pro G HUB)" | Commits `c75beee` (2026-11-24) and `9754761`. |
| Binary analysis (Ghidra 12.2) of `logi_audio_dts_studio_capture_apo.dll` | Blue VO!CE APO CLSID, PropertySet FMTID and property IDs (`crates/opengear-logitech/src/bluevoice.rs`) | Commit `6b2c4a8`, module doc comment "verified via REA Ghidra 12.2". |
| Third-party open-source projects | Base HID++ 2.0 feature ID list ("verified from libratbag & Solaar"); `0x8100` macro bytecode (libratbag `hidpp20.h`); `0x8310` write prefix `0x02` (Solaar); G PRO X `046D:0AAA` raw sidetone report `[0x05, 0x1A, level]` (HeadsetControl) | Commit `c75beee` source comments. These facts went straight into code instead of first being written up here, as the clean-room process (AGENTS.md, `docs/protocols/README.md`) requires. The ones a public spec covers have been re-checked against it (the `0x8310` prefix was wrong, see below). The macro bytecode and the G PRO X sidetone report now have fact sheets, [logitech_onboard_macros.md](logitech_onboard_macros.md) and [logitech_gpro_sidetone.md](logitech_gpro_sidetone.md), marked unconfirmed until re-derived from captures; the code comments point to them. |
| USB / hardware captures | Unknown | `9754761` mentions "hardware traces" but no capture is in the repository and no fact is attributed to one. Which facts, if any, came from captures cannot be established. |
| Unknown | `0x2230` angle snapping layout; `0x8300` mute functions; `0x8040`/`0x8070`/`0x8071` details in `logitech.md` (public specs exist for `0x8040`, `0x8070`, `0x8071` but were not re-checked); the Centurion `0x0604` sidetone layout | Present since `c75beee` / `9754761` without a recorded source. |

`0x8310` gain write: OpenGear used `persistence = 2`, which the public spec defines as
"non-volatile only" (EEPROM), so the active EQ did not change until a power cycle. It now sends
`1` ("volatile and non-volatile", RAM + EEPROM) per `x8310_audioeq_v2`. Still to check on a
real headset that the EQ changes immediately.
