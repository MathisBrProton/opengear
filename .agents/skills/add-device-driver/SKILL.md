---
name: add-device-driver
description: >-
  Use when adding a new hardware vendor crate, device driver, RAM RGB backend,
  SMBus bus implementation, or device capability in OpenGear.
---

# Adding a Device or Vendor Driver in OpenGear

## Clean-Room & Protocol Rules
- Never copy code from third-party projects. Work strictly from clean-room specs in `docs/protocols/`.
- Generate device tables from the protocol spec rather than hand-coding them (e.g. `python -I tools/protocol-lab/gen_razer_tables.py` -> `opengear-razer/src/tables.rs`).

## Step-by-Step Checklist

1. **Create or update the vendor crate (`crates/opengear-<vendor>`)**:
   - Add the crate to workspace `Cargo.toml` AND add its marker to `VENDOR_MARKERS` in `crates/opengear-app/tests/architecture.rs`.
   - Implement the protocol plus `impl Driver` and `impl Device` from `opengear_core::driver`.
   - Never depend on another vendor crate. Put generic Windows helpers in `opengear-platform` and generic motherboard bus/controller logic in `opengear-mainboard`.

2. **Describe settings as data (`Device::settings()`)**:
   - Use `Setting::toggle/slider/choice/color` with `.expert()`, `.stored_in_device()`, and `.help()`.
   - Shared settings use `setting_ids` (polling, brightness, Windows key lock, hardware SOCD, etc.).
   - Vendor-specific settings use a prefixed id (e.g. `"razer.hyperpolling"`).
   - `apply_setting` only receives pre-validated values.

3. **Wire into `opengear-app` (one line only)**:
   - Register in `device_drivers()` inside `crates/opengear-app/src/drivers.rs`.
   - If the driver has not been tested on real hardware, return `experimental() = true` (opt-in via Système -> Préférences -> Pilotes expérimentaux).
   - **Never add per-vendor IPC commands or per-vendor UI screens** — generic `device_set` and core capability traits (`Lighting`, `Cooling`, `CurveCooling`, `PointerDevice`, `Equalizer`, `OnboardMemory`) drive the UI automatically.

4. **RAM RGB or SMBus backends**:
   - RAM RGB transport: `impl RamRgbBackend` (`opengear_mainboard::ram`) + one line in `ram_rgb()`.
   - Vendor SMBus bus: `impl SmbusBus`, reusing the ENE protocol as-is.

5. **Verification**:
   - Run `cargo test -p opengear-<vendor>` and `cargo test -p opengear-app --test architecture` during iteration.
   - Before finishing, run the full workspace `fmt`, `clippy`, and `test` commands from `AGENTS.md`, and explicitly note any untested-on-hardware paths (`#[ignore]` + summary note).
