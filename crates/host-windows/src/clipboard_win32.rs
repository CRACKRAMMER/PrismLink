#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_host_core::{ClipboardBackend, ClipboardLazyFetcher, HostError};
use prismlink_media_common::{
    ClipboardFormatMeta, ClipboardOfferMeta, ClipboardOsMetadata, is_sensitive_clipboard_metadata,
    sha256_bytes,
};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardOwner, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
    RemoveClipboardFormatListener, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetMessageW,
    GetWindowLongPtrW, HWND_MESSAGE, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SetWindowLongPtrW, TranslateMessage, WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_NCDESTROY,
    WM_RENDERALLFORMATS, WM_RENDERFORMAT, WNDCLASSW,
};
use windows::core::PCWSTR;

const CF_UNICODETEXT_ID: u32 = 13;
const WM_PRISMLINK_SET_REMOTE_OFFER: u32 = WM_APP + 1;

struct SharedClipboardState {
    local_changes_tx: broadcast::Sender<ClipboardOfferMeta>,
    local_cache: Mutex<HashMap<String, Bytes>>,
    active_remote: Mutex<Option<(ClipboardOfferMeta, Arc<dyn ClipboardLazyFetcher>)>>,
    rt_handle: Option<tokio::runtime::Handle>,
    cf_png: u32,
    cf_exclude_monitor: u32,
    cf_can_include_history: u32,
    cf_can_upload_cloud: u32,
    cf_viewer_ignore: u32,
    next_offer_id: std::sync::atomic::AtomicU64,
}

unsafe extern "system" fn clip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CLOSE {
        unsafe {
            let _ = RemoveClipboardFormatListener(hwnd);
            let _ = DestroyWindow(hwnd);
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    if msg == WM_NCDESTROY {
        let ptr =
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *const SharedClipboardState;
        if !ptr.is_null() {
            // Reclaim the owned `Arc<SharedClipboardState>` stored in GWLP_USERDATA on window creation.
            unsafe { drop(Arc::from_raw(ptr)) };
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const SharedClipboardState;
    if !ptr.is_null() {
        // SAFETY: `ptr` was created via `Arc::into_raw` and remains valid until `WM_NCDESTROY` on
        // this exact window thread.
        let st = unsafe { &*ptr };
        match msg {
            WM_CLIPBOARDUPDATE => {
                unsafe { capture_local_win32_clipboard(hwnd, st) };
                return LRESULT(0);
            }
            WM_PRISMLINK_SET_REMOTE_OFFER => {
                unsafe { register_delayed_render_formats(hwnd, st) };
                return LRESULT(0);
            }
            WM_RENDERFORMAT => {
                let fmt = wparam.0 as u32;
                unsafe { handle_render_format(st, fmt) };
                return LRESULT(0);
            }
            WM_RENDERALLFORMATS => {
                unsafe {
                    if OpenClipboard(Some(hwnd)).is_ok() {
                        handle_render_format(st, CF_UNICODETEXT_ID);
                        if st.cf_png != 0 {
                            handle_render_format(st, st.cf_png);
                        }
                        let _ = CloseClipboard();
                    }
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe fn register_delayed_render_formats(hwnd: HWND, st: &SharedClipboardState) {
    let formats = {
        let guard = st.active_remote.lock().unwrap();
        let Some((offer, _)) = guard.as_ref() else {
            return;
        };
        offer
            .formats
            .iter()
            .map(|f| f.mime_type.clone())
            .collect::<Vec<_>>()
    };
    if unsafe { OpenClipboard(Some(hwnd)) }.is_err() {
        return;
    }
    let _ = unsafe { EmptyClipboard() };
    for mime in &formats {
        if mime.starts_with("text/plain") {
            let _ = unsafe { SetClipboardData(CF_UNICODETEXT_ID, None) };
        } else if mime == "image/png" && st.cf_png != 0 {
            let _ = unsafe { SetClipboardData(st.cf_png, None) };
        }
    }
    let _ = unsafe { CloseClipboard() };
    debug!(
        count = formats.len(),
        "Registered Win32 delayed-render clipboard formats"
    );
}

unsafe fn handle_render_format(st: &SharedClipboardState, fmt: u32) {
    let mime = if fmt == CF_UNICODETEXT_ID {
        "text/plain;charset=utf-8"
    } else if st.cf_png != 0 && fmt == st.cf_png {
        "image/png"
    } else {
        return;
    };
    let entry = st.active_remote.lock().unwrap().clone();
    let (Some((offer, fetcher)), Some(rt)) = (entry, st.rt_handle.as_ref()) else {
        return;
    };
    let Ok(Ok(bytes)) = rt.block_on(tokio::time::timeout(
        Duration::from_secs(5),
        fetcher.fetch_mime(offer.offer_id, mime),
    )) else {
        return;
    };
    if fmt == CF_UNICODETEXT_ID {
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return;
        };
        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = utf16.len() * 2;
        if let Ok(hmem) = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) } {
            let ptr = unsafe { GlobalLock(hmem) };
            if ptr.is_null() {
                let _ = unsafe { GlobalFree(Some(hmem)) };
                return;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(utf16.as_ptr().cast::<u8>(), ptr.cast(), byte_len);
                let _ = GlobalUnlock(hmem);
                if SetClipboardData(CF_UNICODETEXT_ID, Some(HANDLE(hmem.0))).is_err() {
                    let _ = GlobalFree(Some(hmem));
                }
            }
        }
    } else if fmt == st.cf_png
        && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        && let Ok(hmem) = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }
    {
        let ptr = unsafe { GlobalLock(hmem) };
        if ptr.is_null() {
            let _ = unsafe { GlobalFree(Some(hmem)) };
            return;
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
            let _ = GlobalUnlock(hmem);
            if SetClipboardData(st.cf_png, Some(HANDLE(hmem.0))).is_err() {
                let _ = GlobalFree(Some(hmem));
            }
        }
    }
}

unsafe fn capture_local_win32_clipboard(hwnd: HWND, st: &SharedClipboardState) {
    // Do NOT re-enter WM_RENDERFORMAT or echo our own delayed-render clipboard offers (`H7`).
    if unsafe { GetClipboardOwner() }.is_ok_and(|owner| owner == hwnd) {
        return;
    }
    if unsafe { OpenClipboard(Some(hwnd)) }.is_err() {
        return;
    }
    // Mandatory sensitive clipboard filter (Windows password managers / cloud clipboard exclusion):
    // never read, sync, queue, or cache sensitive items.
    let mut format_names = Vec::new();
    let mut can_include_in_history: Option<bool> = None;
    if st.cf_exclude_monitor != 0
        && unsafe { IsClipboardFormatAvailable(st.cf_exclude_monitor) }.is_ok()
    {
        format_names.push("ExcludeClipboardContentFromMonitorProcessing".to_owned());
    }
    if st.cf_viewer_ignore != 0
        && unsafe { IsClipboardFormatAvailable(st.cf_viewer_ignore) }.is_ok()
    {
        format_names.push("Clipboard Viewer Ignore".to_owned());
    }
    if st.cf_can_upload_cloud != 0
        && unsafe { IsClipboardFormatAvailable(st.cf_can_upload_cloud) }.is_ok()
    {
        let mut cloud_allowed = false;
        if let Ok(h) = unsafe { GetClipboardData(st.cf_can_upload_cloud) }
            && !h.is_invalid()
        {
            let hmem = windows::Win32::Foundation::HGLOBAL(h.0);
            if unsafe { GlobalSize(hmem) } >= 4 {
                let ptr = unsafe { GlobalLock(hmem) };
                if !ptr.is_null() {
                    let dword = unsafe { std::ptr::read_unaligned(ptr.cast::<u32>()) };
                    cloud_allowed = dword != 0;
                    let _ = unsafe { GlobalUnlock(hmem) };
                }
            }
        }
        if !cloud_allowed {
            format_names.push("CanUploadToCloudClipboard".to_owned());
        }
    }
    if st.cf_can_include_history != 0
        && unsafe { IsClipboardFormatAvailable(st.cf_can_include_history) }.is_ok()
    {
        format_names.push("CanIncludeInClipboardHistory".to_owned());
        if let Ok(h) = unsafe { GetClipboardData(st.cf_can_include_history) }
            && !h.is_invalid()
        {
            let hmem = windows::Win32::Foundation::HGLOBAL(h.0);
            if unsafe { GlobalSize(hmem) } >= 4 {
                let ptr = unsafe { GlobalLock(hmem) };
                if !ptr.is_null() {
                    let dword = unsafe { std::ptr::read_unaligned(ptr.cast::<u32>()) };
                    can_include_in_history = Some(dword != 0);
                    let _ = unsafe { GlobalUnlock(hmem) };
                }
            }
        }
    }
    if is_sensitive_clipboard_metadata(&ClipboardOsMetadata {
        format_names,
        android_is_sensitive: false,
        windows_can_include_in_history: can_include_in_history,
    }) {
        let _ = unsafe { CloseClipboard() };
        debug!("skipping sensitive Windows clipboard selection");
        return;
    }
    let mut captured: Option<(String, Bytes)> = None;
    if st.cf_png != 0
        && let Ok(h) = unsafe { GetClipboardData(st.cf_png) }
        && !h.is_invalid()
    {
        let hmem = windows::Win32::Foundation::HGLOBAL(h.0);
        let sz = unsafe { GlobalSize(hmem) };
        if (8..=32 * 1024 * 1024).contains(&sz) {
            let ptr = unsafe { GlobalLock(hmem) };
            if !ptr.is_null() {
                let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), sz) };
                if slice.starts_with(b"\x89PNG\r\n\x1a\n") {
                    captured = Some(("image/png".to_owned(), Bytes::copy_from_slice(slice)));
                }
                let _ = unsafe { GlobalUnlock(hmem) };
            }
        }
    }
    if captured.is_none()
        && let Ok(h) = unsafe { GetClipboardData(CF_UNICODETEXT_ID) }
        && !h.is_invalid()
    {
        let hmem = windows::Win32::Foundation::HGLOBAL(h.0);
        let sz = unsafe { GlobalSize(hmem) };
        if (2..=32 * 1024 * 1024).contains(&sz) {
            let ptr = unsafe { GlobalLock(hmem) };
            if !ptr.is_null() {
                let units = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), sz / 2) };
                let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
                if end > 0 {
                    let text = String::from_utf16_lossy(&units[..end]);
                    captured = Some((
                        "text/plain;charset=utf-8".to_owned(),
                        Bytes::from(text.into_bytes()),
                    ));
                }
                let _ = unsafe { GlobalUnlock(hmem) };
            }
        }
    }
    let _ = unsafe { CloseClipboard() };

    if let Some((mime_type, payload)) = captured {
        let hash = sha256_bytes(&payload);
        let len = payload.len() as u64;
        st.local_cache
            .lock()
            .unwrap()
            .insert(mime_type.clone(), payload);
        let oid = st
            .next_offer_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = st.local_changes_tx.send(ClipboardOfferMeta {
            offer_id: oid,
            sha256_hash: hash,
            formats: vec![ClipboardFormatMeta {
                mime_type,
                byte_len: len,
            }],
        });
    }
}

/// Windows Win32 delayed-rendering clipboard (`HWND_MESSAGE` + `AddClipboardFormatListener` +
/// `SetClipboardData(fmt, NULL)` + `WM_RENDERFORMAT` lazy fetch for UTF-8 text & PNG images).
pub struct Win32DelayedClipboard {
    state: Arc<SharedClipboardState>,
    hwnd_raw: Arc<std::sync::atomic::AtomicIsize>,
    stop_requested: Arc<std::sync::atomic::AtomicBool>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Win32DelayedClipboard {
    pub fn new() -> Self {
        let (local_changes_tx, _) = broadcast::channel(32);
        let png_name: Vec<u16> = "PNG\0".encode_utf16().collect();
        let cf_png = unsafe { RegisterClipboardFormatW(PCWSTR(png_name.as_ptr())) };
        let exclude_name: Vec<u16> = "ExcludeClipboardContentFromMonitorProcessing\0"
            .encode_utf16()
            .collect();
        let cf_exclude_monitor = unsafe { RegisterClipboardFormatW(PCWSTR(exclude_name.as_ptr())) };
        let history_name: Vec<u16> = "CanIncludeInClipboardHistory\0".encode_utf16().collect();
        let cf_can_include_history =
            unsafe { RegisterClipboardFormatW(PCWSTR(history_name.as_ptr())) };
        let cloud_name: Vec<u16> = "CanUploadToCloudClipboard\0".encode_utf16().collect();
        let cf_can_upload_cloud = unsafe { RegisterClipboardFormatW(PCWSTR(cloud_name.as_ptr())) };
        let ignore_name: Vec<u16> = "Clipboard Viewer Ignore\0".encode_utf16().collect();
        let cf_viewer_ignore = unsafe { RegisterClipboardFormatW(PCWSTR(ignore_name.as_ptr())) };
        let state = Arc::new(SharedClipboardState {
            local_changes_tx,
            local_cache: Mutex::new(HashMap::new()),
            active_remote: Mutex::new(None),
            rt_handle: tokio::runtime::Handle::try_current().ok(),
            cf_png,
            cf_exclude_monitor,
            cf_can_include_history,
            cf_can_upload_cloud,
            cf_viewer_ignore,
            next_offer_id: std::sync::atomic::AtomicU64::new(1),
        });
        let state_bg = Arc::clone(&state);
        let hwnd_raw = Arc::new(std::sync::atomic::AtomicIsize::new(0));
        let hwnd_bg = hwnd_raw.clone();
        let stop_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = stop_requested.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);

        let join = thread::Builder::new()
            .name("prismlink-win32-clip".into())
            .spawn(move || unsafe {
                let cls_name: Vec<u16> = "PrismLinkClipMsgWnd\0".encode_utf16().collect();
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(clip_wnd_proc),
                    lpszClassName: PCWSTR(cls_name.as_ptr()),
                    ..Default::default()
                };
                RegisterClassW(&wc);
                if stop_bg.load(std::sync::atomic::Ordering::Acquire) {
                    let _ = ready_tx.try_send(());
                    return;
                }
                if let Ok(hwnd) = CreateWindowExW(
                    Default::default(),
                    PCWSTR(cls_name.as_ptr()),
                    PCWSTR::null(),
                    Default::default(),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                ) {
                    let raw_state = Arc::into_raw(state_bg) as isize;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_state);
                    hwnd_bg.store(hwnd.0 as isize, std::sync::atomic::Ordering::Release);
                    let _ = ready_tx.try_send(());
                    if stop_bg.load(std::sync::atomic::Ordering::Acquire) {
                        let _ = DestroyWindow(hwnd);
                        hwnd_bg.store(0, std::sync::atomic::Ordering::Release);
                        return;
                    }
                    let _ = AddClipboardFormatListener(hwnd);
                    info!("Windows Win32 HWND_MESSAGE delayed-rendering clipboard active");
                    let mut msg = MSG::default();
                    while !stop_bg.load(std::sync::atomic::Ordering::Acquire) {
                        // GetMessageW returns >0 for normal messages, 0 for WM_QUIT, and -1 on error.
                        if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                            break;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    hwnd_bg.store(0, std::sync::atomic::Ordering::Release);
                } else {
                    let _ = ready_tx.try_send(());
                    warn!("CreateWindowExW(HWND_MESSAGE) failed for Win32 clipboard");
                }
            })
            .ok();

        if join.is_some() {
            let _ = ready_rx.recv_timeout(Duration::from_millis(250));
        }

        Self {
            state,
            hwnd_raw,
            stop_requested,
            join: Mutex::new(join),
        }
    }
}

impl Drop for Win32DelayedClipboard {
    fn drop(&mut self) {
        self.stop_requested
            .store(true, std::sync::atomic::Ordering::Release);
        let raw = self.hwnd_raw.swap(0, std::sync::atomic::Ordering::AcqRel);
        if raw != 0 {
            let hwnd = HWND(raw as *mut std::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Ok(mut j) = self.join.lock()
            && let Some(handle) = j.take()
        {
            let _ = handle.join();
        }
    }
}

impl Default for Win32DelayedClipboard {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ClipboardBackend for Win32DelayedClipboard {
    async fn advertise_remote_offer(
        &self,
        offer: ClipboardOfferMeta,
        fetcher: Arc<dyn ClipboardLazyFetcher>,
    ) -> Result<(), HostError> {
        *self.state.active_remote.lock().unwrap() = Some((offer.clone(), fetcher));
        let raw = self.hwnd_raw.load(std::sync::atomic::Ordering::Acquire);
        if raw != 0 {
            let hwnd = HWND(raw as *mut std::ffi::c_void);
            unsafe {
                let _ = PostMessageW(
                    Some(hwnd),
                    WM_PRISMLINK_SET_REMOTE_OFFER,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        info!(
            offer_id = offer.offer_id,
            formats = offer.formats.len(),
            "Posted Win32 delayed-rendering clipboard offer"
        );
        Ok(())
    }

    async fn read_local_mime(&self, mime_type: &str) -> Result<Bytes, HostError> {
        self.state
            .local_cache
            .lock()
            .unwrap()
            .get(mime_type)
            .cloned()
            .ok_or_else(|| HostError::Clipboard(format!("MIME '{mime_type}' unavailable")))
    }

    fn subscribe_local_changes(&self) -> broadcast::Receiver<ClipboardOfferMeta> {
        self.state.local_changes_tx.subscribe()
    }
}
