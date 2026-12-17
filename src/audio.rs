//! Minimalist WASAPI loopback audio spectrum analyzer separated into Bass, Voice, and Others.

use crate::win32::*;
use std::f32::consts::PI;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default)]
pub struct AudioBands {
    /// 12 normalized bars in 0.0..=1.0: [0..4] Bass, [4..8] Voice, [8..12] Others.
    pub bars: [f32; 12],
    pub active: bool,
}

pub struct AudioWatcher {
    bands: Arc<Mutex<AudioBands>>,
    want_active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioWatcher {
    pub fn start() -> Self {
        let bands = Arc::new(Mutex::new(AudioBands::default()));
        let want_active = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));

        let b_arc = Arc::clone(&bands);
        let w_arc = Arc::clone(&want_active);
        let s_arc = Arc::clone(&stop);

        let thread = std::thread::spawn(move || {
            run_capture_loop(b_arc, w_arc, s_arc);
        });

        Self {
            bands,
            want_active,
            stop,
            thread: Some(thread),
        }
    }

    pub fn set_active(&self, active: bool) {
        let prev = self.want_active.swap(active, Ordering::AcqRel);
        if active && !prev {
            if let Some(ref h) = self.thread {
                h.thread().unpark();
            }
        }
    }

    pub fn snapshot(&self) -> AudioBands {
        self.bands.lock().map(|g| *g).unwrap_or_default()
    }
}

impl Drop for AudioWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.thread.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

const FFT_N: usize = 1024;

struct SpectrumAnalyzer {
    ring: [f32; FFT_N],
    ring_pos: usize,
    hann: [f32; FFT_N],
    smoothed: [f32; 12],
    auto_gain: f32,
}

impl SpectrumAnalyzer {
    fn new() -> Self {
        let mut hann = [0.0f32; FFT_N];
        for (i, v) in hann.iter_mut().enumerate() {
            *v = 0.5 * (1.0 - (2.0 * PI * (i as f32) / ((FFT_N - 1) as f32)).cos());
        }
        Self {
            ring: [0.0; FFT_N],
            ring_pos: 0,
            hann,
            smoothed: [0.0; 12],
            auto_gain: 0.04,
        }
    }

    fn push_sample(&mut self, mono: f32) {
        self.ring[self.ring_pos] = mono.clamp(-1.0, 1.0);
        self.ring_pos = (self.ring_pos + 1) & (FFT_N - 1);
    }

    fn decay_to_zero(&mut self) -> AudioBands {
        let mut any = false;
        for v in &mut self.smoothed {
            *v *= 0.72;
            if *v < 0.01 {
                *v = 0.0;
            } else {
                any = true;
            }
        }
        self.build_bands(any)
    }

    fn compute(&mut self, sample_rate: u32, silent: bool) -> AudioBands {
        if silent {
            return self.decay_to_zero();
        }

        let mut raw = [0.0f32; 12];
        let max_mag = analyze_ring_spectrum(&self.ring, self.ring_pos, &self.hann, sample_rate, &mut raw);
        if max_mag < 0.0003 {
            return self.decay_to_zero();
        }

        // Adaptive sliding peak normalization so quiet acoustic and loud electronic tracks look crisp.
        self.auto_gain = (self.auto_gain * 0.992).max(0.008);
        if max_mag > self.auto_gain {
            self.auto_gain = self.auto_gain * 0.55 + max_mag * 0.45;
        }
        let inv_gain = 1.0 / self.auto_gain.max(0.008);

        let mut any = false;
        for (i, dst) in self.smoothed.iter_mut().enumerate() {
            let scaled = (raw[i] * inv_gain).clamp(0.0, 1.35).powf(0.72).clamp(0.0, 1.0);
            let alpha = if scaled > *dst { 0.56 } else { 0.18 };
            *dst = *dst + (scaled - *dst) * alpha;
            if *dst < 0.008 {
                *dst = 0.0;
            } else {
                any = true;
            }
        }
        self.build_bands(any)
    }

    fn build_bands(&self, active: bool) -> AudioBands {
        AudioBands {
            bars: self.smoothed,
            active,
        }
    }
}

/// 12 musical bands cleanly separated into:
/// - Bass:   [20-65, 65-115, 115-175, 175-250] Hz
/// - Voice:  [250-550, 550-1100, 1100-2000, 2000-3500] Hz
/// - Others: [3500-5800, 5800-8500, 8500-12000, 12000-16500] Hz
const BAND_RANGES_HZ: [(f32, f32, f32); 12] = [
    // (lo_hz, hi_hz, perceptual_tilt_weight)
    (20.0, 65.0, 0.78),
    (65.0, 115.0, 0.85),
    (115.0, 175.0, 0.92),
    (175.0, 250.0, 1.00),
    (250.0, 550.0, 1.25),
    (550.0, 1100.0, 1.55),
    (1100.0, 2000.0, 1.85),
    (2000.0, 3500.0, 2.20),
    (3500.0, 5800.0, 2.65),
    (5800.0, 8500.0, 3.10),
    (8500.0, 12000.0, 3.55),
    (12000.0, 16500.0, 4.00),
];

/// Pure-Rust in-place radix-2 Cooley-Tukey FFT on `FFT_N` real samples with pink-noise tilt compensation.
pub fn analyze_ring_spectrum(
    ring: &[f32; FFT_N],
    ring_pos: usize,
    hann: &[f32; FFT_N],
    sample_rate: u32,
    out_raw: &mut [f32; 12],
) -> f32 {
    let mut re = [0.0f32; FFT_N];
    let mut im = [0.0f32; FFT_N];
    for i in 0..FFT_N {
        let src = (ring_pos + i) & (FFT_N - 1);
        re[i] = ring[src] * hann[i];
    }

    fft_1024(&mut re, &mut im);

    let sr = sample_rate.max(8000) as f32;
    let bin_hz = sr / (FFT_N as f32);
    let nyquist_bins = FFT_N / 2;
    let inv_n = 2.0 / (FFT_N as f32);

    let mut max_val = 0.0f32;
    for (b_idx, &(lo, hi, tilt)) in BAND_RANGES_HZ.iter().enumerate() {
        let b0 = ((lo / bin_hz).floor() as usize).clamp(1, nyquist_bins - 1);
        let b1 = ((hi / bin_hz).ceil() as usize).clamp(b0 + 1, nyquist_bins);
        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        let count = (b1 - b0) as f32;
        for k in b0..b1 {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() * inv_n;
            sum_sq += mag * mag;
            if mag > peak {
                peak = mag;
            }
        }
        let rms = (sum_sq / count.max(1.0)).sqrt();
        let val = (rms * 0.55 + peak * 0.45) * tilt;
        out_raw[b_idx] = val;
        if val > max_val {
            max_val = val;
        }
    }
    max_val
}

fn fft_1024(re: &mut [f32; FFT_N], im: &mut [f32; FFT_N]) {
    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..FFT_N {
        let mut bit = FFT_N >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    // Iterative butterfly stages
    let mut len = 2usize;
    while len <= FFT_N {
        let half = len >> 1;
        let ang = -2.0 * PI / (len as f32);
        let wlen_r = ang.cos();
        let wlen_i = ang.sin();
        for start in (0..FFT_N).step_by(len) {
            let mut wr = 1.0f32;
            let mut wi = 0.0f32;
            for k in 0..half {
                let u_idx = start + k;
                let v_idx = u_idx + half;
                let vr = re[v_idx] * wr - im[v_idx] * wi;
                let vi = re[v_idx] * wi + im[v_idx] * wr;
                re[v_idx] = re[u_idx] - vr;
                im[v_idx] = im[u_idx] - vi;
                re[u_idx] += vr;
                im[u_idx] += vi;
                let next_wr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = next_wr;
            }
        }
        len <<= 1;
    }
}

// --- WASAPI COM Loopback Client ---

const CLSID_MMDEVICE_ENUMERATOR: GUID = GUID {
    data1: 0xBCDE_0395,
    data2: 0xE52F,
    data3: 0x467C,
    data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
};

const IID_IMMDEVICE_ENUMERATOR: GUID = GUID {
    data1: 0xA956_64D2,
    data2: 0x9614,
    data3: 0x4F35,
    data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
};

const IID_IAUDIO_CLIENT: GUID = GUID {
    data1: 0x1CB9_AD4C,
    data2: 0xDBFA,
    data3: 0x4C32,
    data4: [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2],
};

const IID_IAUDIO_CAPTURE_CLIENT: GUID = GUID {
    data1: 0xC8AD_BD64,
    data2: 0xE71E,
    data3: 0x48A0,
    data4: [0xA4, 0xDE, 0x18, 0x5C, 0x39, 0x5C, 0xD3, 0x17],
};

const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID = GUID {
    data1: 0x0000_0003,
    data2: 0x0000,
    data3: 0x0010,
    data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
};

const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID {
    data1: 0x0000_0001,
    data2: 0x0000,
    data3: 0x0010,
    data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
};

const AUDCLNT_SHAREMODE_SHARED: i32 = 0;
const AUDCLNT_STREAMFLAGS_LOOPBACK: DWORD = 0x0002_0000;
const AUDCLNT_BUFFERFLAGS_SILENT: DWORD = 0x0000_0002;

struct AudioCom(*mut *const *const c_void);

impl AudioCom {
    #[inline]
    unsafe fn vtable_fn(&self, idx: usize) -> *const c_void {
        unsafe { *((*self.0).add(idx)) }
    }
}

impl Drop for AudioCom {
    fn drop(&mut self) {
        type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
        unsafe {
            let f: ReleaseFn = std::mem::transmute(self.vtable_fn(2));
            f(self.0 as *mut c_void);
        }
    }
}

#[derive(Clone, Copy)]
enum SampleKind {
    Float32,
    Pcm16,
    Pcm24,
    Pcm32,
}

struct LoopbackSession {
    endpoint_id: String,
    client: AudioCom,
    capture: AudioCom,
    channels: usize,
    sample_rate: u32,
    sample_kind: SampleKind,
    block_align: usize,
}

unsafe fn query_default_endpoint_id() -> Option<String> {
    let mut enum_raw = ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_MMDEVICE_ENUMERATOR,
            ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMMDEVICE_ENUMERATOR,
            &mut enum_raw,
        )
    };
    if hr != 0 || enum_raw.is_null() {
        return None;
    }
    let enumerator = AudioCom(enum_raw as *mut _);
    type GetDefFn = unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32;
    let get_def: GetDefFn = unsafe { std::mem::transmute(enumerator.vtable_fn(4)) };
    let mut dev_raw = ptr::null_mut();
    if unsafe { get_def(enumerator.0 as *mut c_void, 0, 0, &mut dev_raw) } != 0 || dev_raw.is_null() {
        return None;
    }
    let device = AudioCom(dev_raw as *mut _);
    // IMMDevice::GetId (slot 5)
    type GetIdFn = unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32;
    let get_id: GetIdFn = unsafe { std::mem::transmute(device.vtable_fn(5)) };
    let mut id_ptr: *mut u16 = ptr::null_mut();
    if unsafe { get_id(device.0 as *mut c_void, &mut id_ptr) } != 0 || id_ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    unsafe {
        while *id_ptr.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(id_ptr, len));
        CoTaskMemFree(id_ptr as *mut c_void);
        Some(s)
    }
}

unsafe fn open_loopback_session() -> Option<LoopbackSession> {
    let mut enum_raw = ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_MMDEVICE_ENUMERATOR,
            ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMMDEVICE_ENUMERATOR,
            &mut enum_raw,
        )
    };
    if hr != 0 || enum_raw.is_null() {
        return None;
    }
    let enumerator = AudioCom(enum_raw as *mut _);

    // IMMDeviceEnumerator::GetDefaultAudioEndpoint (slot 4)
    type GetDefFn = unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32;
    let get_def: GetDefFn = unsafe { std::mem::transmute(enumerator.vtable_fn(4)) };
    let mut dev_raw = ptr::null_mut();
    if unsafe { get_def(enumerator.0 as *mut c_void, 0, 0, &mut dev_raw) } != 0 || dev_raw.is_null() {
        return None;
    }
    let device = AudioCom(dev_raw as *mut _);

    type GetIdFn = unsafe extern "system" fn(*mut c_void, *mut *mut u16) -> i32;
    let get_id: GetIdFn = unsafe { std::mem::transmute(device.vtable_fn(5)) };
    let mut id_ptr: *mut u16 = ptr::null_mut();
    let endpoint_id = if unsafe { get_id(device.0 as *mut c_void, &mut id_ptr) } == 0 && !id_ptr.is_null() {
        let mut len = 0usize;
        unsafe {
            while *id_ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(id_ptr, len));
            CoTaskMemFree(id_ptr as *mut c_void);
            s
        }
    } else {
        String::new()
    };

    // IMMDevice::Activate (slot 3)
    type ActivateFn = unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        DWORD,
        *mut c_void,
        *mut *mut c_void,
    ) -> i32;
    let activate: ActivateFn = unsafe { std::mem::transmute(device.vtable_fn(3)) };
    let mut client_raw = ptr::null_mut();
    if unsafe {
        activate(
            device.0 as *mut c_void,
            &IID_IAUDIO_CLIENT,
            CLSCTX_ALL,
            ptr::null_mut(),
            &mut client_raw,
        )
    } != 0
        || client_raw.is_null()
    {
        return None;
    }
    let client = AudioCom(client_raw as *mut _);

    // IAudioClient::GetMixFormat (slot 8)
    type GetMixFn = unsafe extern "system" fn(*mut c_void, *mut *mut WAVEFORMATEX) -> i32;
    let get_mix: GetMixFn = unsafe { std::mem::transmute(client.vtable_fn(8)) };
    let mut wfx_ptr: *mut WAVEFORMATEX = ptr::null_mut();
    if unsafe { get_mix(client.0 as *mut c_void, &mut wfx_ptr) } != 0 || wfx_ptr.is_null() {
        return None;
    }

    let wfx = unsafe { ptr::read_unaligned(wfx_ptr) };
    let fmt_tag = wfx.wFormatTag;
    let bits_per_sample = wfx.wBitsPerSample;
    let cb_size = wfx.cbSize;
    let channels = (wfx.nChannels as usize).max(1);
    let sample_rate = wfx.nSamplesPerSec.max(8000);
    let block_align = (wfx.nBlockAlign as usize).max(1);

    let sample_kind = match fmt_tag {
        3 => Some(SampleKind::Float32),
        1 => match bits_per_sample {
            16 => Some(SampleKind::Pcm16),
            24 => Some(SampleKind::Pcm24),
            32 => Some(SampleKind::Pcm32),
            _ => None,
        },
        0xFFFE if cb_size >= 22 => {
            let ext = unsafe { ptr::read_unaligned(wfx_ptr as *const WAVEFORMATEXTENSIBLE) };
            let subfmt = ext.SubFormat;
            if subfmt == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits_per_sample == 32 {
                Some(SampleKind::Float32)
            } else if subfmt == KSDATAFORMAT_SUBTYPE_PCM {
                match bits_per_sample {
                    16 => Some(SampleKind::Pcm16),
                    24 => Some(SampleKind::Pcm24),
                    32 => Some(SampleKind::Pcm32),
                    _ => None,
                }
            } else {
                None
            }
        }
        _ => None,
    };

    let Some(sample_kind) = sample_kind else {
        unsafe { CoTaskMemFree(wfx_ptr as *mut c_void) };
        return None;
    };

    // IAudioClient::Initialize (slot 3): shared loopback buffer (hnsBufferDuration=0 -> engine default)
    type InitFn = unsafe extern "system" fn(
        *mut c_void,
        i32,
        DWORD,
        i64,
        i64,
        *const WAVEFORMATEX,
        *const GUID,
    ) -> i32;
    let init: InitFn = unsafe { std::mem::transmute(client.vtable_fn(3)) };
    let init_hr = unsafe {
        init(
            client.0 as *mut c_void,
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            0,
            0,
            wfx_ptr,
            ptr::null(),
        )
    };
    unsafe { CoTaskMemFree(wfx_ptr as *mut c_void) };
    if init_hr != 0 {
        return None;
    }

    // IAudioClient::GetService (slot 14) -> IAudioCaptureClient
    type GetSvcFn = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
    let get_svc: GetSvcFn = unsafe { std::mem::transmute(client.vtable_fn(14)) };
    let mut cap_raw = ptr::null_mut();
    if unsafe { get_svc(client.0 as *mut c_void, &IID_IAUDIO_CAPTURE_CLIENT, &mut cap_raw) } != 0
        || cap_raw.is_null()
    {
        return None;
    }
    let capture = AudioCom(cap_raw as *mut _);

    // IAudioClient::Start (slot 10)
    type StartFn = unsafe extern "system" fn(*mut c_void) -> i32;
    let start: StartFn = unsafe { std::mem::transmute(client.vtable_fn(10)) };
    if unsafe { start(client.0 as *mut c_void) } != 0 {
        return None;
    }

    Some(LoopbackSession {
        endpoint_id,
        client,
        capture,
        channels,
        sample_rate,
        sample_kind,
        block_align,
    })
}

fn decode_mono_frame(frame: &[u8], channels: usize, kind: SampleKind) -> f32 {
    let mut sum = 0.0f32;
    let ch_count = channels.max(1);
    match kind {
        SampleKind::Float32 => {
            for ch in 0..ch_count {
                let off = ch * 4;
                if off + 4 <= frame.len() {
                    sum += f32::from_le_bytes([frame[off], frame[off + 1], frame[off + 2], frame[off + 3]]);
                }
            }
        }
        SampleKind::Pcm16 => {
            for ch in 0..ch_count {
                let off = ch * 2;
                if off + 2 <= frame.len() {
                    let s = i16::from_le_bytes([frame[off], frame[off + 1]]);
                    sum += (s as f32) / 32768.0;
                }
            }
        }
        SampleKind::Pcm24 => {
            for ch in 0..ch_count {
                let off = ch * 3;
                if off + 3 <= frame.len() {
                    let v = ((frame[off] as i32) << 8
                        | (frame[off + 1] as i32) << 16
                        | (frame[off + 2] as i32) << 24)
                        >> 8;
                    sum += (v as f32) / 8_388_608.0;
                }
            }
        }
        SampleKind::Pcm32 => {
            for ch in 0..ch_count {
                let off = ch * 4;
                if off + 4 <= frame.len() {
                    let s = i32::from_le_bytes([frame[off], frame[off + 1], frame[off + 2], frame[off + 3]]);
                    sum += (s as f32) / 2_147_483_648.0;
                }
            }
        }
    }
    sum / (ch_count as f32)
}

fn run_capture_loop(
    bands_out: Arc<Mutex<AudioBands>>,
    want_active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    let hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_MULTITHREADED) };
    let com_ok = hr == 0 || hr == 1;

    let mut session: Option<LoopbackSession> = None;
    let mut analyzer = SpectrumAnalyzer::new();
    let mut sample_rate = 48000u32;
    let mut silent_ticks = 0u32;
    let mut endpoint_check_ticks = 0u32;

    while !stop.load(Ordering::Relaxed) {
        if !want_active.load(Ordering::Relaxed) {
            silent_ticks = 0;
            endpoint_check_ticks = 0;
            // Release WASAPI stream when widgets are hidden so 0% audio overhead remains.
            if session.is_some() {
                if let Some(ref sess) = session {
                    type StopFn = unsafe extern "system" fn(*mut c_void) -> i32;
                    unsafe {
                        let stop_fn: StopFn = std::mem::transmute(sess.client.vtable_fn(11));
                        stop_fn(sess.client.0 as *mut c_void);
                    }
                }
                session = None;
            }
            let decayed = analyzer.decay_to_zero();
            if let Ok(mut guard) = bands_out.lock() {
                *guard = decayed;
            }
            std::thread::park_timeout(Duration::from_millis(if decayed.active { 30 } else { 140 }));
            continue;
        }

        if session.is_none() {
            session = unsafe { open_loopback_session() };
            if let Some(ref s) = session {
                sample_rate = s.sample_rate;
            } else {
                std::thread::park_timeout(Duration::from_millis(400));
                continue;
            }
        }

        let Some(ref sess) = session else {
            continue;
        };

        type NextPktFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
        type GetBufFn = unsafe extern "system" fn(
            *mut c_void,
            *mut *mut u8,
            *mut u32,
            *mut DWORD,
            *mut u64,
            *mut u64,
        ) -> i32;
        type RelBufFn = unsafe extern "system" fn(*mut c_void, u32) -> i32;

        let next_pkt: NextPktFn = unsafe { std::mem::transmute(sess.capture.vtable_fn(5)) };
        let get_buf: GetBufFn = unsafe { std::mem::transmute(sess.capture.vtable_fn(3)) };
        let rel_buf: RelBufFn = unsafe { std::mem::transmute(sess.capture.vtable_fn(4)) };

        let mut pkt_frames = 0u32;
        let mut had_audio = false;
        let mut all_silent = true;
        let mut invalidated = false;

        loop {
            let hr_n = unsafe { next_pkt(sess.capture.0 as *mut c_void, &mut pkt_frames) };
            if hr_n != 0 {
                invalidated = true;
                break;
            }
            if pkt_frames == 0 {
                break;
            }

            let mut data_ptr: *mut u8 = ptr::null_mut();
            let mut frames_read = 0u32;
            let mut flags = 0u32;
            let hr_g = unsafe {
                get_buf(
                    sess.capture.0 as *mut c_void,
                    &mut data_ptr,
                    &mut frames_read,
                    &mut flags,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if hr_g != 0 {
                invalidated = true;
                break;
            }

            had_audio = true;
            if (flags & AUDCLNT_BUFFERFLAGS_SILENT) != 0 || data_ptr.is_null() {
                for _ in 0..frames_read {
                    analyzer.push_sample(0.0);
                }
            } else {
                all_silent = false;
                let bytes_len = (frames_read as usize) * sess.block_align;
                let slice = unsafe { std::slice::from_raw_parts(data_ptr, bytes_len) };
                for frame in slice.chunks_exact(sess.block_align) {
                    let mono = decode_mono_frame(frame, sess.channels, sess.sample_kind);
                    analyzer.push_sample(mono);
                }
            }

            unsafe { rel_buf(sess.capture.0 as *mut c_void, frames_read) };
        }

        if invalidated {
            session = None;
            std::thread::park_timeout(Duration::from_millis(120));
            continue;
        }

        let next_bands = if had_audio {
            analyzer.compute(sample_rate, all_silent)
        } else {
            analyzer.decay_to_zero()
        };
        if !next_bands.active {
            silent_ticks = silent_ticks.saturating_add(1);
        } else {
            silent_ticks = 0;
        }
        // Always check for default playback device switches periodically (~750ms) even during playback.
        endpoint_check_ticks = endpoint_check_ticks.saturating_add(1);
        if endpoint_check_ticks >= 40 {
            endpoint_check_ticks = 0;
            if let Some(cur_id) = unsafe { query_default_endpoint_id() } {
                if cur_id != sess.endpoint_id {
                    session = None;
                }
            }
        }
        if let Ok(mut guard) = bands_out.lock() {
            *guard = next_bands;
        }

        let sleep_ms = if next_bands.active || silent_ticks < 60 {
            18
        } else {
            45
        };
        std::thread::park_timeout(Duration::from_millis(sleep_ms));
    }

    if let Some(sess) = session {
        type StopFn = unsafe extern "system" fn(*mut c_void) -> i32;
        unsafe {
            let stop_fn: StopFn = std::mem::transmute(sess.client.vtable_fn(11));
            stop_fn(sess.client.0 as *mut c_void);
        }
    }
    if com_ok {
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_waveformat_packing() {
        assert_eq!(std::mem::size_of::<WAVEFORMATEX>(), 18);
        assert_eq!(std::mem::size_of::<WAVEFORMATEXTENSIBLE>(), 40);
    }

    #[test]
    #[ignore = "requires active WASAPI audio endpoint"]
    fn test_live_loopback_open() {
        let hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_MULTITHREADED) };
        let com_ok = hr == 0 || hr == 1;
        // On a system with an audio output endpoint, opening shared WASAPI loopback must succeed.
        if unsafe { query_default_endpoint_id() }.is_some() {
            let sess = unsafe { open_loopback_session() };
            assert!(sess.is_some(), "open_loopback_session failed on active audio endpoint");
        }
        if com_ok {
            unsafe { CoUninitialize() };
        }
    }

    #[test]
    fn test_fft_separates_bass_voice_and_others() {
        let mut hann = [0.0f32; FFT_N];
        for (i, v) in hann.iter_mut().enumerate() {
            *v = 0.5 * (1.0 - (2.0 * PI * (i as f32) / ((FFT_N - 1) as f32)).cos());
        }
        let sr = 48000u32;

        // 1. Pure 80 Hz bass sine wave -> peaks in Bass [0..4]
        let mut ring_bass = [0.0f32; FFT_N];
        for (i, s) in ring_bass.iter_mut().enumerate() {
            *s = (2.0 * PI * 80.0 * (i as f32) / (sr as f32)).sin();
        }
        let mut raw_bass = [0.0f32; 12];
        analyze_ring_spectrum(&ring_bass, 0, &hann, sr, &mut raw_bass);
        let bass_e: f32 = raw_bass[0..4].iter().sum();
        let voice_e: f32 = raw_bass[4..8].iter().sum();
        let high_e: f32 = raw_bass[8..12].iter().sum();
        assert!(bass_e > voice_e * 5.0 && bass_e > high_e * 5.0);

        // 2. Pure 1200 Hz vocal sine wave -> peaks in Voice [4..8]
        let mut ring_voice = [0.0f32; FFT_N];
        for (i, s) in ring_voice.iter_mut().enumerate() {
            *s = (2.0 * PI * 1200.0 * (i as f32) / (sr as f32)).sin();
        }
        let mut raw_voice = [0.0f32; 12];
        analyze_ring_spectrum(&ring_voice, 0, &hann, sr, &mut raw_voice);
        let b2: f32 = raw_voice[0..4].iter().sum();
        let v2: f32 = raw_voice[4..8].iter().sum();
        let h2: f32 = raw_voice[8..12].iter().sum();
        assert!(v2 > b2 * 5.0 && v2 > h2 * 5.0);

        // 3. Pure 7000 Hz hi-hat/others sine wave -> peaks in Others [8..12]
        let mut ring_high = [0.0f32; FFT_N];
        for (i, s) in ring_high.iter_mut().enumerate() {
            *s = (2.0 * PI * 7000.0 * (i as f32) / (sr as f32)).sin();
        }
        let mut raw_high = [0.0f32; 12];
        analyze_ring_spectrum(&ring_high, 0, &hann, sr, &mut raw_high);
        let b3: f32 = raw_high[0..4].iter().sum();
        let v3: f32 = raw_high[4..8].iter().sum();
        let h3: f32 = raw_high[8..12].iter().sum();
        assert!(h3 > b3 * 5.0 && h3 > v3 * 5.0);
    }
}
