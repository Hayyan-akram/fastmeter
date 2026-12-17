//! Native WinRT GlobalSystemMediaTransportControls (GSMTC) reader & media key controller.

use crate::win32::*;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaCover {
    pub hash: u64,
    pub width: u32,
    pub height: u32,
    pub pbgra: Vec<u8>,
    pub accent: u32,
    pub secondary: u32,
    pub deep: u32,
    pub icon_on_accent: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaState {
    pub title: String,
    pub artist: String,
    pub is_playing: bool,
    pub has_session: bool,
    pub cover: Option<Arc<MediaCover>>,
}

impl Default for MediaState {
    fn default() -> Self {
        Self {
            title: String::from("Nothing Playing"),
            artist: String::from("No active media"),
            is_playing: false,
            has_session: false,
            cover: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaAction {
    Prev,
    PlayPause,
    Next,
}

pub fn send_media_action(action: MediaAction) {
    let vk = match action {
        MediaAction::Prev => VK_MEDIA_PREV_TRACK,
        MediaAction::PlayPause => VK_MEDIA_PLAY_PAUSE,
        MediaAction::Next => VK_MEDIA_NEXT_TRACK,
    };
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            u: INPUT_UNION {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            u: INPUT_UNION {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    unsafe {
        SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
}

pub struct MediaWatcher {
    state: Arc<Mutex<MediaState>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MediaWatcher {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(MediaState::default()));
        let stop = Arc::new(AtomicBool::new(false));

        let st = Arc::clone(&state);
        let sp = Arc::clone(&stop);

        let thread = std::thread::spawn(move || unsafe {
            let hr = RoInitialize(1); // RO_INIT_MULTITHREADED
            let com_ok = hr == 0 || hr == 1; // S_OK or S_FALSE
            let mut mgr: Option<ComPtr> = None;
            let mut last_key: (String, String, bool) = (String::new(), String::new(), false);
            let mut cached_cover: Option<Arc<MediaCover>> = None;
            let mut cover_retries: u8 = 0;

            while !sp.load(Ordering::Relaxed) {
                if mgr.is_none() {
                    mgr = acquire_session_manager();
                }
                if let Some(ref manager) = mgr {
                    let mut next = read_session_state(manager, false);
                    let key = (next.title.clone(), next.artist.clone(), next.has_session);
                    if key != last_key {
                        last_key = key;
                        cached_cover = None;
                        cover_retries = 0;
                    }
                    if next.has_session && cached_cover.is_none() && cover_retries < 4 {
                        cover_retries += 1;
                        let with_cover = read_session_state(manager, true);
                        if with_cover.cover.is_some() {
                            cached_cover = with_cover.cover;
                        }
                    }
                    next.cover = if next.has_session {
                        cached_cover.clone()
                    } else {
                        None
                    };
                    if let Ok(mut guard) = st.lock() {
                        *guard = next;
                    }
                }

                if sp.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::park_timeout(Duration::from_millis(650));
            }

            drop(mgr);
            if com_ok {
                RoUninitialize();
            }
        });

        Self {
            state,
            stop,
            thread: Some(thread),
        }
    }

    pub fn snapshot(&self) -> MediaState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn nudge(&self) {
        if let Some(ref h) = self.thread {
            h.thread().unpark();
        }
    }
}

impl Drop for MediaWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.thread.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

/// One-shot media query for CLI `--probe`.
pub fn query_media_once() -> MediaState {
    unsafe {
        let hr = RoInitialize(1);
        let com_ok = hr == 0 || hr == 1;
        let state = if let Some(mgr) = acquire_session_manager() {
            read_session_state(&mgr, false)
        } else {
            MediaState::default()
        };
        if com_ok {
            RoUninitialize();
        }
        state
    }
}

// --- Minimal WinRT COM helpers (all vtable offsets verified against Windows SDK 10.0.26100.0) ---

const IID_IASYNC_INFO: GUID = GUID {
    data1: 0x0000_0036,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const IID_GSMTC_STATICS: GUID = GUID {
    data1: 0x2050_C4EE,
    data2: 0x11A0,
    data3: 0x57DE,
    data4: [0xAE, 0xD7, 0xC9, 0x7C, 0x70, 0x33, 0x82, 0x45],
};

const IID_IRANDOM_ACCESS_STREAM: GUID = GUID {
    data1: 0x905A_0FE1,
    data2: 0xBC53,
    data3: 0x11DF,
    data4: [0x8C, 0x49, 0x00, 0x1E, 0x4F, 0xC6, 0x86, 0xDA],
};

const IID_IBUFFER_FACTORY: GUID = GUID {
    data1: 0x71AF_914D,
    data2: 0xC10F,
    data3: 0x484B,
    data4: [0xBC, 0x50, 0x14, 0xBC, 0x62, 0x3B, 0x3A, 0x27],
};

const IID_IBUFFER_BYTE_ACCESS: GUID = GUID {
    data1: 0x905A_0FEF,
    data2: 0xBC53,
    data3: 0x11DF,
    data4: [0x8C, 0x49, 0x00, 0x1E, 0x4F, 0xC6, 0x86, 0xDA],
};

struct ComPtr(*mut *const *const c_void);

impl ComPtr {
    #[inline]
    unsafe fn vtable_fn(&self, idx: usize) -> *const c_void {
        unsafe { *((*self.0).add(idx)) }
    }

    unsafe fn query_interface(&self, iid: &GUID) -> Option<ComPtr> {
        type QiFn = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
        let f: QiFn = unsafe { std::mem::transmute(self.vtable_fn(0)) };
        let mut out = ptr::null_mut();
        if unsafe { f(self.0 as *mut c_void, iid, &mut out) } == 0 && !out.is_null() {
            Some(ComPtr(out as *mut _))
        } else {
            None
        }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
        unsafe {
            let f: ReleaseFn = std::mem::transmute(self.vtable_fn(2));
            f(self.0 as *mut c_void);
        }
    }
}

unsafe fn await_async_op(op: &ComPtr) -> Option<ComPtr> {
    unsafe { await_async_op_slot(op, 8) }
}

unsafe fn await_async_op_slot(op: &ComPtr, results_slot: usize) -> Option<ComPtr> {
    let info = unsafe { op.query_interface(&IID_IASYNC_INFO) }?;
    type GetStatusFn = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;
    let get_status: GetStatusFn = unsafe { std::mem::transmute(info.vtable_fn(7)) };

    let mut status = 0i32;
    for _ in 0..250 {
        if unsafe { get_status(info.0 as *mut c_void, &mut status) } != 0 {
            return None;
        }
        if status == 1 {
            // AsyncStatus::Completed
            type GetResultsFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
            let get_results: GetResultsFn = unsafe { std::mem::transmute(op.vtable_fn(results_slot)) };
            let mut res = ptr::null_mut();
            if unsafe { get_results(op.0 as *mut c_void, &mut res) } == 0 && !res.is_null() {
                return Some(ComPtr(res as *mut _));
            }
            return None;
        }
        if status > 1 {
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    None
}

unsafe fn acquire_session_manager() -> Option<ComPtr> {
    let class_name = to_wide("Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager");
    let mut header = HSTRING_HEADER { reserved: [0; 3] };
    let mut hstr = 0isize;
    let len = (class_name.len() - 1) as u32;
    if unsafe { WindowsCreateStringReference(class_name.as_ptr(), len, &mut header, &mut hstr) } != 0
    {
        return None;
    }

    let mut factory_raw = ptr::null_mut();
    if unsafe { RoGetActivationFactory(hstr, &IID_GSMTC_STATICS, &mut factory_raw) } != 0
        || factory_raw.is_null()
    {
        return None;
    }
    let factory = ComPtr(factory_raw as *mut _);

    // Slot 6: RequestAsync
    type ReqFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    let req: ReqFn = unsafe { std::mem::transmute(factory.vtable_fn(6)) };
    let mut op_raw = ptr::null_mut();
    if unsafe { req(factory.0 as *mut c_void, &mut op_raw) } != 0 || op_raw.is_null() {
        return None;
    }
    let op = ComPtr(op_raw as *mut _);
    unsafe { await_async_op(&op) }
}

unsafe fn hstring_to_string(hs: isize) -> String {
    if hs == 0 {
        return String::new();
    }
    let mut len = 0u32;
    let ptr = unsafe { WindowsGetStringRawBuffer(hs, &mut len) };
    let s = if !ptr.is_null() && len > 0 {
        let slice = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        String::from_utf16_lossy(slice).trim().to_string()
    } else {
        String::new()
    };
    unsafe { WindowsDeleteString(hs) };
    s
}

unsafe fn read_session_state(manager: &ComPtr, fetch_cover: bool) -> MediaState {
    // Slot 6: GetCurrentSession
    type GetSessFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    let get_sess: GetSessFn = unsafe { std::mem::transmute(manager.vtable_fn(6)) };
    let mut sess_raw = ptr::null_mut();
    if unsafe { get_sess(manager.0 as *mut c_void, &mut sess_raw) } != 0 || sess_raw.is_null() {
        return MediaState::default();
    }
    let session = ComPtr(sess_raw as *mut _);

    // Slot 9: GetPlaybackInfo -> slot 7: get_PlaybackStatus (4 == Playing)
    let mut is_playing = false;
    type GetPlayInfoFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    let get_play_info: GetPlayInfoFn = unsafe { std::mem::transmute(session.vtable_fn(9)) };
    let mut pinfo_raw = ptr::null_mut();
    if unsafe { get_play_info(session.0 as *mut c_void, &mut pinfo_raw) } == 0
        && !pinfo_raw.is_null()
    {
        let pinfo = ComPtr(pinfo_raw as *mut _);
        type GetStatusFn = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;
        let get_status: GetStatusFn = unsafe { std::mem::transmute(pinfo.vtable_fn(7)) };
        let mut status = 0i32;
        if unsafe { get_status(pinfo.0 as *mut c_void, &mut status) } == 0 {
            is_playing = status == 4;
        }
    }

    // Slot 7: TryGetMediaPropertiesAsync
    type GetMediaFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    let get_media: GetMediaFn = unsafe { std::mem::transmute(session.vtable_fn(7)) };
    let mut op_raw = ptr::null_mut();
    let mut title = String::new();
    let mut artist = String::new();
    let mut cover: Option<Arc<MediaCover>> = None;

    if unsafe { get_media(session.0 as *mut c_void, &mut op_raw) } == 0 && !op_raw.is_null() {
        let op = ComPtr(op_raw as *mut _);
        if let Some(props) = unsafe { await_async_op(&op) } {
            type GetStrFn = unsafe extern "system" fn(*mut c_void, *mut isize) -> i32;
            let get_title: GetStrFn = unsafe { std::mem::transmute(props.vtable_fn(6)) };
            let get_album_artist: GetStrFn = unsafe { std::mem::transmute(props.vtable_fn(8)) };
            let get_artist: GetStrFn = unsafe { std::mem::transmute(props.vtable_fn(9)) };

            let mut hs = 0isize;
            if unsafe { get_title(props.0 as *mut c_void, &mut hs) } == 0 {
                title = unsafe { hstring_to_string(hs) };
            }
            hs = 0;
            if unsafe { get_artist(props.0 as *mut c_void, &mut hs) } == 0 {
                artist = unsafe { hstring_to_string(hs) };
            }
            if artist.is_empty() {
                hs = 0;
                if unsafe { get_album_artist(props.0 as *mut c_void, &mut hs) } == 0 {
                    artist = unsafe { hstring_to_string(hs) };
                }
            }
            if fetch_cover {
                if let Some(bytes) = unsafe { read_thumbnail_bytes(&props) } {
                    cover = decode_cover_and_palette(&bytes);
                }
            }
        }
    }

    if title.is_empty() {
        title = if is_playing {
            String::from("Playing")
        } else {
            String::from("Nothing Playing")
        };
    }
    if artist.is_empty() {
        artist = if is_playing {
            String::from("Media Active")
        } else {
            String::from("Paused")
        };
    }

    MediaState {
        title,
        artist,
        is_playing,
        has_session: true,
        cover,
    }
}

unsafe fn read_thumbnail_bytes(props: &ComPtr) -> Option<Vec<u8>> {
    // Slot 15: get_Thumbnail -> IRandomAccessStreamReference*
    type GetThumbFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    let get_thumb: GetThumbFn = unsafe { std::mem::transmute(props.vtable_fn(15)) };
    let mut thumb_raw = ptr::null_mut();
    if unsafe { get_thumb(props.0 as *mut c_void, &mut thumb_raw) } != 0 || thumb_raw.is_null() {
        return None;
    }
    let thumb_ref = ComPtr(thumb_raw as *mut _);

    // Slot 6: OpenReadAsync -> IAsyncOperation<IRandomAccessStreamWithContentType>*
    type OpenReadFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    let open_read: OpenReadFn = unsafe { std::mem::transmute(thumb_ref.vtable_fn(6)) };
    let mut open_op_raw = ptr::null_mut();
    if unsafe { open_read(thumb_ref.0 as *mut c_void, &mut open_op_raw) } != 0
        || open_op_raw.is_null()
    {
        return None;
    }
    let open_op = ComPtr(open_op_raw as *mut _);
    let stream_ct = unsafe { await_async_op(&open_op) }?;
    let ras = unsafe { stream_ct.query_interface(&IID_IRANDOM_ACCESS_STREAM) }?;

    // Slot 6: get_Size(&u64)
    type GetSizeFn = unsafe extern "system" fn(*mut c_void, *mut u64) -> i32;
    let get_size: GetSizeFn = unsafe { std::mem::transmute(ras.vtable_fn(6)) };
    let mut size = 0u64;
    if unsafe { get_size(ras.0 as *mut c_void, &mut size) } != 0 || size == 0 {
        return None;
    }
    let to_read = (size.min(4 * 1024 * 1024)) as u32;

    // Slot 8: GetInputStreamAt(0, &IInputStream*)
    type GetInpFn = unsafe extern "system" fn(*mut c_void, u64, *mut *mut c_void) -> i32;
    let get_inp: GetInpFn = unsafe { std::mem::transmute(ras.vtable_fn(8)) };
    let mut inp_raw = ptr::null_mut();
    if unsafe { get_inp(ras.0 as *mut c_void, 0, &mut inp_raw) } != 0 || inp_raw.is_null() {
        return None;
    }
    let inp = ComPtr(inp_raw as *mut _);

    // Create Windows.Storage.Streams.Buffer via IBufferFactory
    let buf_cls = to_wide("Windows.Storage.Streams.Buffer");
    let mut header = HSTRING_HEADER { reserved: [0; 3] };
    let mut hstr = 0isize;
    if unsafe {
        WindowsCreateStringReference(buf_cls.as_ptr(), (buf_cls.len() - 1) as u32, &mut header, &mut hstr)
    } != 0
    {
        return None;
    }
    let mut factory_raw = ptr::null_mut();
    if unsafe { RoGetActivationFactory(hstr, &IID_IBUFFER_FACTORY, &mut factory_raw) } != 0
        || factory_raw.is_null()
    {
        return None;
    }
    let buf_factory = ComPtr(factory_raw as *mut _);
    type CreateBufFn = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    let create_buf: CreateBufFn = unsafe { std::mem::transmute(buf_factory.vtable_fn(6)) };
    let mut buf_raw = ptr::null_mut();
    if unsafe { create_buf(buf_factory.0 as *mut c_void, to_read, &mut buf_raw) } != 0
        || buf_raw.is_null()
    {
        return None;
    }
    let buf = ComPtr(buf_raw as *mut _);

    // IInputStream::ReadAsync (slot 6) -> IAsyncOperationWithProgress (GetResults at slot 10)
    type ReadAsyncFn =
        unsafe extern "system" fn(*mut c_void, *mut c_void, u32, i32, *mut *mut c_void) -> i32;
    let read_async: ReadAsyncFn = unsafe { std::mem::transmute(inp.vtable_fn(6)) };
    let mut read_op_raw = ptr::null_mut();
    if unsafe { read_async(inp.0 as *mut c_void, buf.0 as *mut c_void, to_read, 0, &mut read_op_raw) }
        != 0
        || read_op_raw.is_null()
    {
        return None;
    }
    let read_op = ComPtr(read_op_raw as *mut _);
    let res_buf = unsafe { await_async_op_slot(&read_op, 10) }?;

    // IBuffer::get_Length (slot 7) & IBufferByteAccess::Buffer (slot 3)
    type GetLenFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
    let get_len: GetLenFn = unsafe { std::mem::transmute(res_buf.vtable_fn(7)) };
    let mut len = 0u32;
    if unsafe { get_len(res_buf.0 as *mut c_void, &mut len) } != 0 || len == 0 {
        return None;
    }
    let byte_access = unsafe { res_buf.query_interface(&IID_IBUFFER_BYTE_ACCESS) }?;
    type BufPtrFn = unsafe extern "system" fn(*mut c_void, *mut *mut u8) -> i32;
    let get_ptr: BufPtrFn = unsafe { std::mem::transmute(byte_access.vtable_fn(3)) };
    let mut data_ptr = ptr::null_mut();
    if unsafe { get_ptr(byte_access.0 as *mut c_void, &mut data_ptr) } != 0 || data_ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data_ptr, len as usize) }.to_vec();
    Some(bytes)
}

struct GpImgGuard(*mut c_void);
impl Drop for GpImgGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDisposeImage(self.0) };
        }
    }
}

struct GpGfxGuard(*mut c_void);
impl Drop for GpGfxGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GdipDeleteGraphics(self.0) };
        }
    }
}

fn fnv1a_64(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

pub fn decode_cover_and_palette(bytes: &[u8]) -> Option<Arc<MediaCover>> {
    if bytes.is_empty() {
        return None;
    }
    let hash = fnv1a_64(bytes);

    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if hmem == 0 {
            return None;
        }
        let locked = GlobalLock(hmem);
        if locked.is_null() {
            GlobalFree(hmem);
            return None;
        }
        ptr::copy_nonoverlapping(bytes.as_ptr(), locked as *mut u8, bytes.len());
        GlobalUnlock(hmem);

        let mut stm_raw = ptr::null_mut();
        if CreateStreamOnHGlobal(hmem, 1, &mut stm_raw) != 0 || stm_raw.is_null() {
            GlobalFree(hmem);
            return None;
        }
        let _stm = ComPtr(stm_raw as *mut _);

        let mut src_raw = ptr::null_mut();
        if GdipCreateBitmapFromStream(stm_raw, &mut src_raw) != 0 || src_raw.is_null() {
            return None;
        }
        let src = GpImgGuard(src_raw);

        let mut sw = 0u32;
        let mut sh = 0u32;
        GdipGetImageWidth(src.0, &mut sw);
        GdipGetImageHeight(src.0, &mut sh);
        if sw == 0 || sh == 0 {
            return None;
        }

        // Center-crop to square and resample to 96x96 premultiplied ARGB for fast rendering & analysis.
        const TARGET: i32 = 96;
        let side = sw.min(sh) as f32;
        let sx = ((sw as f32) - side) * 0.5;
        let sy = ((sh as f32) - side) * 0.5;

        let mut dst_raw = ptr::null_mut();
        if GdipCreateBitmapFromScan0(
            TARGET,
            TARGET,
            0,
            PIXEL_FORMAT_32BPP_PARGB,
            ptr::null_mut(),
            &mut dst_raw,
        ) != 0
            || dst_raw.is_null()
        {
            return None;
        }
        let dst = GpImgGuard(dst_raw);

        {
            let mut gfx_raw = ptr::null_mut();
            if GdipGetImageGraphicsContext(dst.0, &mut gfx_raw) != 0 || gfx_raw.is_null() {
                return None;
            }
            let gfx = GpGfxGuard(gfx_raw);
            GdipSetInterpolationMode(gfx.0, INTERPOLATION_HIGH_QUALITY_BICUBIC);
            GdipDrawImageRectRect(
                gfx.0,
                src.0,
                0.0,
                0.0,
                TARGET as f32,
                TARGET as f32,
                sx,
                sy,
                side,
                side,
                UNIT_PIXEL,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
            );
        }

        let lock_rect = GpRectI {
            X: 0,
            Y: 0,
            Width: TARGET,
            Height: TARGET,
        };
        let mut bd: GpBitmapData = std::mem::zeroed();
        if GdipBitmapLockBits(
            dst.0,
            &lock_rect,
            IMAGE_LOCK_MODE_READ,
            PIXEL_FORMAT_32BPP_PARGB,
            &mut bd,
        ) != 0
        {
            return None;
        }

        let mut pbgra = vec![0u8; (TARGET * TARGET * 4) as usize];
        let stride = bd.Stride;
        let base = bd.Scan0 as *const u8;
        if !base.is_null() {
            for y in 0..TARGET {
                let row_src = if stride >= 0 {
                    base.add((y as usize) * (stride as usize))
                } else {
                    base.offset((y as isize) * (stride as isize))
                };
                let row_dst = &mut pbgra[(y as usize) * (TARGET as usize * 4)
                    ..((y + 1) as usize) * (TARGET as usize * 4)];
                ptr::copy_nonoverlapping(row_src, row_dst.as_mut_ptr(), (TARGET * 4) as usize);
            }
        }
        GdipBitmapUnlockBits(dst.0, &mut bd);

        let (accent, secondary, deep, icon_on_accent) = extract_cover_palette(&pbgra);
        Some(Arc::new(MediaCover {
            hash,
            width: TARGET as u32,
            height: TARGET as u32,
            pbgra,
            accent,
            secondary,
            deep,
            icon_on_accent,
        }))
    }
}

#[inline]
fn argb(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

#[inline]
fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let s = if max > 1e-4 { d / max } else { 0.0 };
    let h = if d <= 1e-4 {
        0.0
    } else if (max - r).abs() < 1e-5 {
        60.0 * (((g - b) / d) % 6.0)
    } else if (max - g).abs() < 1e-5 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    (if h < 0.0 { h + 360.0 } else { h }, s, max)
}

#[inline]
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let c = v * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = v - c;
    let (rp, gp, bp) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    (
        ((rp + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((gp + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((bp + m).clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// Extract vibrant primary accent, airy secondary highlight, deeper bass tone, and contrasting icon color.
pub fn extract_cover_palette(pbgra: &[u8]) -> (u32, u32, u32, u32) {
    const BINS: usize = 24;
    let mut sum_w = [0.0f32; BINS];
    let mut sum_r = [0.0f32; BINS];
    let mut sum_g = [0.0f32; BINS];
    let mut sum_b = [0.0f32; BINS];
    let mut neutral_w = 0.0f32;
    let mut neutral_luma = 0.0f32;

    for px in pbgra.as_chunks::<4>().0 {
        let a = px[3];
        if a < 128 {
            continue;
        }
        let inv_a = 1.0 / (a as f32);
        let b = (px[0] as f32 * inv_a).clamp(0.0, 1.0);
        let g = (px[1] as f32 * inv_a).clamp(0.0, 1.0);
        let r = (px[2] as f32 * inv_a).clamp(0.0, 1.0);
        let (h, s, v) = rgb_to_hsv(r, g, b);

        neutral_w += 1.0;
        neutral_luma += 0.2126 * r + 0.7152 * g + 0.0722 * b;

        if s >= 0.20 && v >= 0.16 {
            let bin = (((h / 360.0) * (BINS as f32)) as usize).min(BINS - 1);
            let lum_factor = if v > 0.92 && s < 0.35 { 0.35 } else { 0.35 + v * 0.65 };
            let w = (0.15 + s * s * 2.4) * lum_factor;
            sum_w[bin] += w;
            sum_r[bin] += r * w;
            sum_g[bin] += g * w;
            sum_b[bin] += b * w;
        }
    }

    let mut best_bin = 0usize;
    let mut best_w = 0.0f32;
    for i in 0..BINS {
        if sum_w[i] > best_w {
            best_w = sum_w[i];
            best_bin = i;
        }
    }

    let (ar, ag, ab) = if best_w > 1.5 {
        let r = (sum_r[best_bin] / best_w).clamp(0.0, 1.0);
        let g = (sum_g[best_bin] / best_w).clamp(0.0, 1.0);
        let b = (sum_b[best_bin] / best_w).clamp(0.0, 1.0);
        let (h, s, v) = rgb_to_hsv(r, g, b);
        hsv_to_rgb(h, s.clamp(0.46, 0.92), v.clamp(0.66, 0.95))
    } else if neutral_w > 0.0 {
        let l = (neutral_luma / neutral_w).clamp(0.55, 0.88);
        let c = (l * 255.0).round() as u8;
        (c, c.saturating_add(4), c.saturating_add(10))
    } else {
        (56, 189, 248)
    };

    let (ah, asat, aval) = rgb_to_hsv(ar as f32 / 255.0, ag as f32 / 255.0, ab as f32 / 255.0);
    // Harmonic secondary highlight (lighter airy tint for high frequencies & prev/next glyphs)
    let (sr, sg, sb) = hsv_to_rgb(
        (ah + 14.0) % 360.0,
        (asat * 0.52).clamp(0.0, 0.72),
        (aval + 0.18).clamp(0.84, 0.98),
    );
    // Deeper grounded tone for bass band
    let (dr, dg, db) = hsv_to_rgb(
        (ah + 350.0) % 360.0,
        (asat * 1.08).clamp(0.0, 0.96),
        (aval * 0.76).clamp(0.44, 0.82),
    );

    let luma = (0.2126 * (ar as f32) + 0.7152 * (ag as f32) + 0.0722 * (ab as f32)) / 255.0;
    let icon_on_accent = if luma > 0.54 {
        argb(15, 18, 27, 255)
    } else {
        argb(248, 250, 252, 255)
    };

    (
        argb(ar, ag, ab, 255),
        argb(sr, sg, sb, 255),
        argb(dr, dg, db, 255),
        icon_on_accent,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_cover_palette_vibrant_and_monochrome() {
        // Dark cover with a glowing magenta-crimson core
        let mut pbgra = vec![0u8; 96 * 96 * 4];
        for (idx, px) in pbgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if idx < 2200 {
                // Vivid crimson-coral (B, G, R, A)
                px[0] = 95;
                px[1] = 45;
                px[2] = 235;
                px[3] = 255;
            } else {
                // Dark near-black background
                px[0] = 18;
                px[1] = 16;
                px[2] = 20;
                px[3] = 255;
            }
        }
        let (accent, secondary, deep, _icon) = extract_cover_palette(&pbgra);
        let r = ((accent >> 16) & 0xFF) as u8;
        assert!(r > 170, "expected strong red channel in accent, got r={r}");
        assert!(secondary != accent && deep != accent);

        // Pure grayscale cover falls back to clean bright silver
        let mut gray = vec![0u8; 32 * 32 * 4];
        for px in gray.as_chunks_mut::<4>().0 {
            px[0] = 90;
            px[1] = 90;
            px[2] = 90;
            px[3] = 255;
        }
        let (g_accent, _, _, g_icon) = extract_cover_palette(&gray);
        assert!(((g_accent >> 16) & 0xFF) >= 130);
        assert_eq!(g_icon, argb(15, 18, 27, 255));
    }

    #[test]
    fn test_decode_cover_and_palette_from_bmp_bytes() {
        let _gdip = GdiplusGuard::new().expect("gdi+");
        // Minimal 2x2 24bpp uncompressed BMP filled with vivid electric blue (BGR = 250, 120, 30)
        let mut bmp: Vec<u8> = vec![
            b'B', b'M', 70, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, // BITMAPFILEHEADER (14 bytes)
            40, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24, 0, // BITMAPINFOHEADER (40 bytes)
            0, 0, 0, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        // Two rows of 2 pixels (6 bytes + 2 padding bytes = 8 bytes each)
        for _row in 0..2 {
            bmp.extend_from_slice(&[250, 120, 30, 250, 120, 30, 0, 0]);
        }
        let cov = decode_cover_and_palette(&bmp).expect("decoded BMP cover");
        assert_eq!(cov.width, 96);
        assert_eq!(cov.height, 96);
        assert_eq!(cov.pbgra.len(), 96 * 96 * 4);
        let blue_ch = cov.accent & 0xFF;
        assert!(blue_ch > 180, "expected strong blue accent, got {:#X}", cov.accent);
    }
}
