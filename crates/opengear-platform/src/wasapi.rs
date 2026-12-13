//! Brand-free WASAPI helpers shared by the microphone monitor, the calibration wizard
//! ([`crate::mic_monitor`]) and the app's audio-reactive lighting (output loopback): shared-mode
//! capture opening, packet draining, mono decoding and event handles.

use anyhow::{Result, bail};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    AUDCLNT_STREAMFLAGS_LOOPBACK, IAudioCaptureClient, IAudioClient, IMMDevice, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoTaskMemFree};
use windows::core::GUID;

/// Auto-reset Win32 event (WASAPI event-driven streams), closed on drop.
pub(crate) struct Event(windows_sys::Win32::Foundation::HANDLE);

impl Event {
    pub fn new() -> Result<Self> {
        let h = unsafe {
            windows_sys::Win32::System::Threading::CreateEventW(
                std::ptr::null(),
                0,
                0,
                std::ptr::null(),
            )
        };
        if h.is_null() {
            bail!("Création d'un événement audio Windows impossible");
        }
        Ok(Self(h))
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.0)
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Block until one of `events` is signalled or `timeout_ms` elapses.
pub(crate) fn wait_any(events: &[&Event], timeout_ms: u32) {
    let handles: Vec<_> = events.iter().map(|e| e.0).collect();
    if handles.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(u64::from(timeout_ms)));
        return;
    }
    unsafe {
        windows_sys::Win32::System::Threading::WaitForMultipleObjects(
            handles.len() as u32,
            handles.as_ptr(),
            0,
            timeout_ms,
        );
    }
}

const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// 32-bit IEEE float samples (plain or `WAVE_FORMAT_EXTENSIBLE`): a 32-bit integer mix
/// format must not be read as floats.
fn is_float32(fmt: &[u8]) -> bool {
    let f = unsafe { std::ptr::read_unaligned(fmt.as_ptr().cast::<WAVEFORMATEX>()) };
    if f.wBitsPerSample != 32 {
        return false;
    }
    match f.wFormatTag {
        WAVE_FORMAT_IEEE_FLOAT => true,
        WAVE_FORMAT_EXTENSIBLE if fmt.len() >= std::mem::size_of::<WAVEFORMATEXTENSIBLE>() => {
            let ext =
                unsafe { std::ptr::read_unaligned(fmt.as_ptr().cast::<WAVEFORMATEXTENSIBLE>()) };
            let sub = ext.SubFormat;
            sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        }
        _ => false,
    }
}

/// An initialized (not started) shared-mode capture stream in the device mix format.
pub struct CaptureStream {
    pub client: IAudioClient,
    pub capture: IAudioCaptureClient,
    /// The mix format bytes (`WAVEFORMATEX` + extension), e.g. to open a matching render stream.
    format: Vec<u8>,
    pub channels: usize,
    pub sample_rate: u32,
    pub block_align: usize,
    pub float32: bool,
    pub bits: u16,
    /// Signalled by the engine every period when opened event-driven.
    pub(crate) event: Option<Event>,
}

impl CaptureStream {
    /// Feed `f` one mono sample (channel average, -1..1) per frame of a packet from
    /// [`Self::drain`]: zeros for a silent packet, nothing for an unsupported sample format.
    pub fn for_each_mono(&self, data: Option<&[u8]>, frames: u32, mut f: impl FnMut(f32)) {
        match data {
            None => (0..frames).for_each(|_| f(0.0)),
            Some(d) => decode_mono(d, self.channels, self.bits, self.float32, f),
        }
    }

    pub fn format_ptr(&self) -> *const WAVEFORMATEX {
        self.format.as_ptr().cast()
    }

    /// Hand every queued packet to `f(data, frames)` and release it; `data` is `None` for a
    /// packet flagged silent.
    pub fn drain(&self, mut f: impl FnMut(Option<&[u8]>, u32)) {
        loop {
            let pkt = unsafe { self.capture.GetNextPacketSize().unwrap_or(0) };
            if pkt == 0 {
                break;
            }
            let mut ptr = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            if unsafe {
                self.capture
                    .GetBuffer(&mut ptr, &mut frames, &mut flags, None, None)
            }
            .is_err()
            {
                break;
            }
            let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || ptr.is_null();
            let data = (!silent).then(|| unsafe {
                std::slice::from_raw_parts(ptr as *const u8, frames as usize * self.block_align)
            });
            f(data, frames);
            let _ = unsafe { self.capture.ReleaseBuffer(frames) };
        }
    }
}

/// Open `dev` for shared-mode capture in its mix format with a `buffer_hns` (100 ns units)
/// buffer. With `event_driven`, the engine signals [`CaptureStream::event`] each period instead
/// of the stream being polled.
pub(crate) fn open_capture(
    dev: &IMMDevice,
    buffer_hns: i64,
    event_driven: bool,
) -> Result<CaptureStream> {
    open_stream(dev, buffer_hns, event_driven, false)
}

/// Open the render endpoint `dev` in loopback (what the speakers play), polled.
pub fn open_loopback(dev: &IMMDevice, buffer_hns: i64) -> Result<CaptureStream> {
    open_stream(dev, buffer_hns, false, true)
}

fn open_stream(
    dev: &IMMDevice,
    buffer_hns: i64,
    event_driven: bool,
    loopback: bool,
) -> Result<CaptureStream> {
    let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None)? };
    let fmt_ptr = unsafe { client.GetMixFormat()? };
    let format = unsafe {
        let len = std::mem::size_of::<WAVEFORMATEX>() + usize::from((*fmt_ptr).cbSize);
        std::slice::from_raw_parts(fmt_ptr as *const u8, len).to_vec()
    };
    let mut flags = 0;
    if event_driven {
        flags |= AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    }
    if loopback {
        flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }
    let init = unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            buffer_hns,
            0,
            fmt_ptr,
            None,
        )
    };
    unsafe {
        CoTaskMemFree(Some(fmt_ptr as *const _));
    }
    init?;
    let event = if event_driven {
        let ev = Event::new()?;
        unsafe { client.SetEventHandle(ev.handle())? };
        Some(ev)
    } else {
        None
    };
    let capture: IAudioCaptureClient = unsafe { client.GetService()? };
    let head = unsafe { std::ptr::read_unaligned(format.as_ptr().cast::<WAVEFORMATEX>()) };
    Ok(CaptureStream {
        client,
        capture,
        channels: usize::from(head.nChannels).max(1),
        sample_rate: head.nSamplesPerSec,
        block_align: usize::from(head.nBlockAlign).max(1),
        float32: is_float32(&format),
        bits: head.wBitsPerSample,
        format,
        event,
    })
}

/// Mono samples (channel average, clamped to -1..1) of interleaved 32-bit float or 16-bit PCM
/// little-endian frames; any other format yields nothing.
fn decode_mono(data: &[u8], channels: usize, bits: u16, float32: bool, mut f: impl FnMut(f32)) {
    let channels = channels.max(1);
    let to_mono = |sum: f32| (sum / channels as f32).clamp(-1.0, 1.0);
    match (float32, bits) {
        (true, 32) => {
            for frame in data.chunks_exact(4 * channels) {
                f(to_mono(f32_samples(frame).sum()));
            }
        }
        (false, 16) => {
            for frame in data.chunks_exact(2 * channels) {
                let sum = frame
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| f32::from(i16::from_le_bytes(*c)) / 32768.0)
                    .sum();
                f(to_mono(sum));
            }
        }
        _ => {}
    }
}

/// Little-endian `f32` samples of a capture packet (no alignment requirement).
pub(crate) fn f32_samples(data: &[u8]) -> impl Iterator<Item = f32> + '_ {
    data.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_mono_averages_channels_for_float_and_pcm16() {
        let mut out = Vec::new();
        let stereo_f32: Vec<u8> = [0.5f32, -0.1, 2.0, 2.0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        decode_mono(&stereo_f32, 2, 32, true, |s| out.push(s));
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.2).abs() < 1e-6);
        assert_eq!(out[1], 1.0, "clamped");

        out.clear();
        let stereo_i16: Vec<u8> = [16384i16, 16384, -32768, 0]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        decode_mono(&stereo_i16, 2, 16, false, |s| out.push(s));
        assert_eq!(out, vec![0.5, -0.5]);

        out.clear();
        decode_mono(&[0u8; 12], 1, 24, false, |s| out.push(s));
        assert!(out.is_empty(), "unsupported format yields nothing");
    }

    fn wfx(tag: u16, bits: u16, cb_size: u16) -> Vec<u8> {
        let f = WAVEFORMATEX {
            wFormatTag: tag,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 0,
            nBlockAlign: 8,
            wBitsPerSample: bits,
            cbSize: cb_size,
        };
        let mut v = vec![0u8; std::mem::size_of::<WAVEFORMATEX>() + usize::from(cb_size)];
        unsafe { std::ptr::write_unaligned(v.as_mut_ptr().cast::<WAVEFORMATEX>(), f) };
        v
    }

    #[test]
    fn only_32_bit_float_formats_are_float32() {
        assert!(is_float32(&wfx(WAVE_FORMAT_IEEE_FLOAT, 32, 0)));
        assert!(!is_float32(&wfx(1, 32, 0)), "32-bit PCM is not float");
        assert!(!is_float32(&wfx(WAVE_FORMAT_IEEE_FLOAT, 64, 0)));
        let mut ext = wfx(WAVE_FORMAT_EXTENSIBLE, 32, 22);
        let mut e =
            unsafe { std::ptr::read_unaligned(ext.as_ptr().cast::<WAVEFORMATEXTENSIBLE>()) };
        e.SubFormat = KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        unsafe { std::ptr::write_unaligned(ext.as_mut_ptr().cast::<WAVEFORMATEXTENSIBLE>(), e) };
        assert!(is_float32(&ext));
        // Truncated extensible header: not trusted.
        assert!(!is_float32(&wfx(WAVE_FORMAT_EXTENSIBLE, 32, 0)));
    }

    #[test]
    fn f32_samples_decode_unaligned_bytes() {
        let mut bytes = vec![0u8];
        bytes.extend(0.5f32.to_le_bytes());
        bytes.extend((-1.0f32).to_le_bytes());
        let v: Vec<f32> = f32_samples(&bytes[1..]).collect();
        assert_eq!(v, [0.5, -1.0]);
    }
}
