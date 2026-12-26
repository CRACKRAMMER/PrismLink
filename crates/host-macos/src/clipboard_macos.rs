#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_host_core::{ClipboardBackend, ClipboardLazyFetcher, HostError};
use prismlink_media_common::{ClipboardFormatMeta, ClipboardOfferMeta, sha256_bytes};
use tokio::sync::broadcast;
use tracing::info;

type PlMacLazyFetchFn = unsafe extern "C" fn(
    userdata: *mut c_void,
    mime_type: *const c_char,
    out_buf: *mut *mut u8,
    out_len: *mut usize,
) -> i32;

type PlMacFreeBufFn = unsafe extern "C" fn(buf: *mut u8, len: usize);
type PlMacReleaseUserdataFn = unsafe extern "C" fn(userdata: *mut c_void);
type PlMacChangeCountUpdatedFn = unsafe extern "C" fn(userdata: *mut c_void, change_count: i64);

unsafe extern "C" {
    fn pl_macos_pasteboard_change_count() -> i64;
    fn pl_macos_pasteboard_read(
        mime_type: *const c_char,
        out_data: *mut *mut u8,
        out_len: *mut usize,
    ) -> i32;
    fn pl_macos_pasteboard_advertise_lazy(
        offer_utf8: i32,
        offer_png: i32,
        fetch_fn: PlMacLazyFetchFn,
        free_fn: PlMacFreeBufFn,
        release_fn: PlMacReleaseUserdataFn,
        cc_cb: PlMacChangeCountUpdatedFn,
        userdata: *mut c_void,
    ) -> i64;
    fn pl_macos_pasteboard_clear_provider();
    pub(crate) fn pl_macos_install_poweroff_observer();
    pub(crate) fn pl_macos_poweroff_requested() -> i32;
    pub(crate) fn pl_macos_pump_runloop_once(seconds: f64);
}

struct SharedPasteboardState {
    local_changes_tx: broadcast::Sender<ClipboardOfferMeta>,
    local_cache: Mutex<HashMap<String, Bytes>>,
    active_remote: Mutex<Option<(ClipboardOfferMeta, Arc<dyn ClipboardLazyFetcher>)>>,
    rt_handle: Option<tokio::runtime::Handle>,
    last_change_count: AtomicI64,
    next_offer_id: AtomicU64,
}

unsafe extern "C" fn on_pasteboard_lazy_fetch(
    userdata: *mut c_void,
    mime_type: *const c_char,
    out_buf: *mut *mut u8,
    out_len: *mut usize,
) -> i32 {
    if userdata.is_null() || mime_type.is_null() || out_buf.is_null() || out_len.is_null() {
        return -1;
    }
    let st = unsafe { &*(userdata as *const SharedPasteboardState) };
    let Ok(mime) = unsafe { CStr::from_ptr(mime_type) }.to_str() else {
        return -1;
    };
    let entry = st.active_remote.lock().unwrap().clone();
    let (Some((offer, fetcher)), Some(rt)) = (entry, st.rt_handle.as_ref()) else {
        return -1;
    };
    let Ok(Ok(bytes)) = rt.block_on(tokio::time::timeout(
        Duration::from_secs(5),
        fetcher.fetch_mime(offer.offer_id, mime),
    )) else {
        return -1;
    };
    let mut boxed = bytes.to_vec().into_boxed_slice();
    let len = boxed.len();
    let raw = boxed.as_mut_ptr();
    std::mem::forget(boxed);
    unsafe {
        *out_buf = raw;
        *out_len = len;
    }
    0
}

unsafe extern "C" fn on_pasteboard_free_buf(buf: *mut u8, len: usize) {
    if !buf.is_null() && len > 0 {
        unsafe {
            let _ = Box::from_raw(std::ptr::slice_from_raw_parts_mut(buf, len));
        }
    }
}

unsafe extern "C" fn on_pasteboard_release_state(userdata: *mut c_void) {
    if !userdata.is_null() {
        unsafe {
            drop(Arc::from_raw(userdata as *const SharedPasteboardState));
        }
    }
}

unsafe extern "C" fn on_pasteboard_cc_updated(userdata: *mut c_void, change_count: i64) {
    if !userdata.is_null() {
        let st = unsafe { &*(userdata as *const SharedPasteboardState) };
        st.last_change_count.store(change_count, Ordering::Release);
    }
}

fn read_macos_pb(mime: &str) -> Option<Bytes> {
    let c_mime = CString::new(mime).ok()?;
    let mut ptr_out: *mut u8 = ptr::null_mut();
    let mut len_out: usize = 0;
    let rc = unsafe { pl_macos_pasteboard_read(c_mime.as_ptr(), &mut ptr_out, &mut len_out) };
    if rc != 0 || ptr_out.is_null() || len_out == 0 {
        return None;
    }
    let bytes = Bytes::copy_from_slice(unsafe { slice::from_raw_parts(ptr_out, len_out) });
    unsafe { libc::free(ptr_out.cast::<c_void>()) };
    Some(bytes)
}

/// macOS `NSPasteboard` delayed-rendering clipboard (`changeCount` polling +
/// `NSPasteboardItemDataProvider` lazy fetch on paste for UTF-8 text & PNG images).
pub struct MacOsPasteboardClipboard {
    state: Arc<SharedPasteboardState>,
    stop: Arc<AtomicBool>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl MacOsPasteboardClipboard {
    pub fn new() -> Self {
        let (local_changes_tx, _) = broadcast::channel(32);
        let initial_cc = unsafe { pl_macos_pasteboard_change_count() };
        let state = Arc::new(SharedPasteboardState {
            local_changes_tx,
            local_cache: Mutex::new(HashMap::new()),
            active_remote: Mutex::new(None),
            rt_handle: tokio::runtime::Handle::try_current().ok(),
            last_change_count: AtomicI64::new(initial_cc),
            next_offer_id: AtomicU64::new(1),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let st_bg = state.clone();
        let join = thread::Builder::new()
            .name("prismlink-macos-pb-poll".into())
            .spawn(move || {
                while !stop_bg.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(250));
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let cc = unsafe { pl_macos_pasteboard_change_count() };
                    if cc < 0 {
                        // Main runloop is not running (startup or shutdown teardown); never treat
                        // bounded dispatch timeout as a clipboard mutation.
                        continue;
                    }
                    let prev = st_bg.last_change_count.load(Ordering::Acquire);
                    if prev < 0 {
                        // First valid observation after startup: seed baseline changeCount without
                        // broadcasting pre-existing clipboard contents copied before daemon start.
                        st_bg.last_change_count.store(cc, Ordering::Release);
                        continue;
                    }
                    if cc == prev {
                        continue;
                    }
                    st_bg.last_change_count.store(cc, Ordering::Release);
                    let item = read_macos_pb("image/png")
                        .map(|b| ("image/png".to_owned(), b))
                        .or_else(|| {
                            read_macos_pb("text/plain;charset=utf-8")
                                .map(|b| ("text/plain;charset=utf-8".to_owned(), b))
                        });
                    if let Some((mime_type, data)) = item {
                        let hash = sha256_bytes(&data);
                        let len = data.len() as u64;
                        st_bg
                            .local_cache
                            .lock()
                            .unwrap()
                            .insert(mime_type.clone(), data);
                        let oid = st_bg.next_offer_id.fetch_add(1, Ordering::Relaxed);
                        let _ = st_bg.local_changes_tx.send(ClipboardOfferMeta {
                            offer_id: oid,
                            sha256_hash: hash,
                            formats: vec![ClipboardFormatMeta {
                                mime_type,
                                byte_len: len,
                            }],
                        });
                    }
                }
            })
            .ok();
        Self {
            state,
            stop,
            join: Mutex::new(join),
        }
    }
}

impl Drop for MacOsPasteboardClipboard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe { pl_macos_pasteboard_clear_provider() };
        if let Ok(mut guard) = self.join.lock()
            && let Some(j) = guard.take()
        {
            let _ = j.join();
        }
    }
}

impl Default for MacOsPasteboardClipboard {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ClipboardBackend for MacOsPasteboardClipboard {
    async fn advertise_remote_offer(
        &self,
        offer: ClipboardOfferMeta,
        fetcher: Arc<dyn ClipboardLazyFetcher>,
    ) -> Result<(), HostError> {
        let offer_utf8 = offer
            .formats
            .iter()
            .any(|f| f.mime_type.starts_with("text/plain"));
        let offer_png = offer.formats.iter().any(|f| f.mime_type == "image/png");
        *self.state.active_remote.lock().unwrap() = Some((offer.clone(), fetcher));
        let st_ptr = Arc::into_raw(self.state.clone()) as *mut c_void;
        let _new_cc = unsafe {
            pl_macos_pasteboard_advertise_lazy(
                i32::from(offer_utf8),
                i32::from(offer_png),
                on_pasteboard_lazy_fetch,
                on_pasteboard_free_buf,
                on_pasteboard_release_state,
                on_pasteboard_cc_updated,
                st_ptr,
            )
        };
        info!(
            offer_id = offer.offer_id,
            offer_utf8, offer_png, "Registered real NSPasteboardItemDataProvider lazy offer"
        );
        Ok(())
    }

    async fn read_local_mime(&self, mime_type: &str) -> Result<Bytes, HostError> {
        if let Some(cached) = self
            .state
            .local_cache
            .lock()
            .unwrap()
            .get(mime_type)
            .cloned()
        {
            return Ok(cached);
        }
        read_macos_pb(mime_type)
            .ok_or_else(|| HostError::Clipboard(format!("MIME '{mime_type}' unavailable")))
    }

    fn subscribe_local_changes(&self) -> broadcast::Receiver<ClipboardOfferMeta> {
        self.state.local_changes_tx.subscribe()
    }
}
