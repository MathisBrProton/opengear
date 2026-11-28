---
name: hardware-safety-review
description: >-
  Use before merging or finishing any OpenGear change that writes to device
  flash/onboard memory, SMBus, SuperIO registers, or fan/pump speed controls.
---

# OpenGear Hardware Safety Review

Verify every applicable invariant below before marking hardware-writing code complete. Never weaken these guards.

## 1. Flash / Onboard Memory Writes (Mouse, Keyboard)
- Backup existing flash contents before writing.
- Verify written bytes byte-for-byte after write.
- Automatic rollback on verification failure.
- Explicit user confirmation required in the UI.

## 2. Fans & Pump Control
- Enforce minimum speed floors:
  - Pump >= 45%
  - CPU fan >= 20%
  - Direct PWM >= 30%
- Fallback to high-temperature safe curve if sensor reading is missing or fails.
- Guaranteed restore to BIOS/firmware control on app exit **and** via the watchdog process (`fan_override.json`).

## 3. SMBus & SuperIO
- Never write to SMBus without a verified device fingerprint.
- Never probe SPD addresses.
- Acquire the shared inter-process mutex/lock before bus access.
- SuperIO manual PWM writes must capture initial registers for BIOS restore.

## 4. Mandatory Test & Diagnostic Path
- Read-before-write implemented.
- Unit tests cover the safety/clamp/rollback logic without requiring real hardware.
- Read-only `probe` diagnostic path exists.
- Any path not verified on physical hardware is marked `#[ignore]` and explicitly called out in the final report.
