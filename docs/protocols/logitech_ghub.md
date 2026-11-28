# Logitech HID++ 2.0 & Centurion Protocol Notes (G HUB 43.8.4)

Clean-room specification of HID++ 2.0 and Centurion features verified from `lghub_agent.exe` (`43.8.4`) and implemented in `crates/opengear-logitech/`.

## Mouse Features (HID++ 2.0)

| Feature ID | Name | Functions | Notes |
|---|---|---|---|
| `0x2005` | `BUTTON_SWAP_CANCEL` | `fn 0` get, `fn 1` set (`[0/1]`) | Hardware primary left/right button swap |
| `0x2121` | `HIRES_WHEEL` | `fn 1` get, `fn 2` set (`[mask]`) | `bit 0 = invert`, `bit 1 = hires`, `bit 2 = divert` |
| `0x2130` | `RATCHET_WHEEL` | `fn 0` get, `fn 1` set (`[0/1]`) | Ratchet vs FreeSpin mode on non-SmartShift mice |
| `0x2205` | `POINTER_SPEED` | `fn 0` get (`u16 BE`), `fn 1` set (`[hi, lo]`) | 8.8 fixed-point motion scaling (`0x0100` = 100%) |
| `0x2400` | `HYBRID_TRACKING` | `fn 0` get, `fn 1` set (`[0/1]`) | BHOT hybrid optical-mechanical switch power saving |
| `0x8103` | `GLOBAL_DEVICE_SETTINGS` | `fn 2` read tag, `fn 5` write tag | `0x0001` = PowerSavingTimeout (min), `0x0002` = PowerOffTimeout (min) |

## Keyboard Features (HID++ 2.0)

| Feature ID | Name | Functions | Notes |
|---|---|---|---|
| `0x1982` / `0x1983` | `BACKLIGHT` / `KEYBOARD_BACKLIGHT` | `fn 0` get, `fn 1` set | Monochrome / white-LED backlight fallback when `0x8040` absent |
| `0x1B08` | `ANALOG_KEYS` | Capability detection | Rapid Trigger & Key Priority capable analog keyboards (e.g. PRO X TKL RAPID) |
| `0x4540` | `KB_LAYOUT` | `fn 0` get (`r[0]`) | Physical layout (`1=ANSI, 2=ISO, 3=ABNT, 4=JIS`) |

## Headset & Audio Features (Centurion `0x01xx` / `0x03xx` / `0x06xx` / `0x09xx`)

| Feature ID | Name | Functions | Notes |
|---|---|---|---|
| `0x0110` | `CENTURION_LED_BRIGHTNESS` | `fn 0` get, `fn 1` set (`[0..=100]`) | Headset LED brightness % |
| `0x030A` | `CENTURION_BT_GAMING_MODE` | `fn 0` get, `fn 1` set (`[0/1]`) | Bluetooth low-latency gaming mode |
| `0x0605` | `CENTURION_ANC` | `fn 0` get, `fn 1` set (`[0..=2]`) | `0=Off, 1=ANC, 2=Transparency` |
| `0x060B` | `CENTURION_HEADSET_TONES` | `fn 0` get, `fn 1` set (`[0/1]`) | Voice prompts / audio tones |
| `0x060E` | `CENTURION_AI_NOISE_REDUCTION` | `fn 0` get, `fn 1` set (`[0/1]`) | Hardware AI mic noise reduction |
| `0x0611` | `HEADSET_MIC_GAIN` | `fn 1` get, **`fn 2`** set (`[0..=100]`) | Hardware microphone gain (`fn 0` is info) |
| `0x0618` | `CENTURION_BATTERY_SAVER` | `fn 0` get, `fn 1` set (`[0/1]`) | Eco / battery saver mode |
| `0x0636` | `CENTURION_ONBOARD_EQ` | `fn 0` info, `fn 1` get, `fn 2` set | Fallback hardware EQ when `0x8310` absent |
| `0x0639` | `CENTURION_FOOTSTEP_DETECTION` | `fn 0` get, `fn 1` set (`[0/1]`) | FPS footstep audio boost |
| `0x0900` | `CENTURION_LOGIVOICE` | `fn 0` get, `fn 1` set (`[0/1]`) | Blue VO!CE / LogiVoice hardware DSP toggle |
