//! Cross-platform global hotkey registration for toggling the standalone PrismLink clipboard popup:
//! - Linux Wayland: native `org.freedesktop.portal.GlobalShortcuts` via `zbus` (graceful fallback to
//!   tray menu & `prismlink --clipboard` when the compositor has no GlobalShortcuts portal).
//! - Windows: dedicated Win32 `RegisterHotKey` message thread (supports live rebind).
//! - macOS: Carbon `RegisterEventHotKey` (requires zero Accessibility TCC permission).

use std::sync::{Mutex, OnceLock};

use serde::Serialize;
use tauri::AppHandle;
use tracing::{info, warn};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    pub key: String,
}

impl ParsedHotkey {
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut super_key = false;
        let mut key: Option<String> = None;

        for raw in spec.split('+').map(str::trim).filter(|s| !s.is_empty()) {
            match raw.to_ascii_uppercase().as_str() {
                "CTRL" | "CONTROL" => ctrl = true,
                "ALT" | "OPTION" | "OPT" => alt = true,
                "SHIFT" => shift = true,
                "CMD" | "COMMAND" | "SUPER" | "META" | "WIN" | "LOGO" => super_key = true,
                other => {
                    if key.is_some() {
                        return Err(format!("multiple non-modifier keys in hotkey '{spec}'"));
                    }
                    key = Some(other.to_owned());
                }
            }
        }

        let Some(k) = key else {
            return Err(format!("missing key in hotkey '{spec}'"));
        };
        if !ctrl && !alt && !shift && !super_key {
            return Err(format!(
                "global hotkey '{spec}' requires at least one modifier (Ctrl/Alt/Shift/Cmd)"
            ));
        }
        Ok(Self {
            ctrl,
            alt,
            shift,
            super_key,
            key: k,
        })
    }

    /// Format as XDG `org.freedesktop.portal.GlobalShortcuts` `preferred_trigger` (shortcuts-v1).
    pub fn to_xdg_trigger(&self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("CTRL".into());
        }
        if self.alt {
            parts.push("ALT".into());
        }
        if self.shift {
            parts.push("SHIFT".into());
        }
        if self.super_key {
            parts.push("LOGO".into());
        }
        let k = if self.key.len() == 1 {
            self.key.to_ascii_lowercase()
        } else {
            self.key.clone()
        };
        parts.push(k);
        parts.join("+")
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn to_win32_vk(&self) -> Option<u32> {
        let b = self.key.as_bytes();
        if b.len() == 1 {
            let ch = b[0];
            if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
                return Some(u32::from(ch));
            }
        }
        match self.key.as_str() {
            "F1" => Some(0x70),
            "F2" => Some(0x71),
            "F3" => Some(0x72),
            "F4" => Some(0x73),
            "F5" => Some(0x74),
            "F6" => Some(0x75),
            "F7" => Some(0x76),
            "F8" => Some(0x77),
            "F9" => Some(0x78),
            "F10" => Some(0x79),
            "F11" => Some(0x7A),
            "F12" => Some(0x7B),
            "SPACE" => Some(0x20),
            "TAB" => Some(0x09),
            "INSERT" => Some(0x2D),
            _ => None,
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn to_macos_keycode(&self) -> Option<u32> {
        // Carbon ANSI virtual key codes (HIToolbox/Events.h)
        match self.key.as_str() {
            "A" => Some(0x00),
            "S" => Some(0x01),
            "D" => Some(0x02),
            "F" => Some(0x03),
            "H" => Some(0x04),
            "G" => Some(0x05),
            "Z" => Some(0x06),
            "X" => Some(0x07),
            "C" => Some(0x08),
            "V" => Some(0x09),
            "B" => Some(0x0B),
            "Q" => Some(0x0C),
            "W" => Some(0x0D),
            "E" => Some(0x0E),
            "R" => Some(0x0F),
            "Y" => Some(0x10),
            "T" => Some(0x11),
            "1" => Some(0x12),
            "2" => Some(0x13),
            "3" => Some(0x14),
            "4" => Some(0x15),
            "6" => Some(0x16),
            "5" => Some(0x17),
            "9" => Some(0x19),
            "7" => Some(0x1A),
            "8" => Some(0x1C),
            "0" => Some(0x1D),
            "O" => Some(0x1F),
            "U" => Some(0x20),
            "I" => Some(0x22),
            "P" => Some(0x23),
            "L" => Some(0x25),
            "J" => Some(0x26),
            "K" => Some(0x28),
            "N" => Some(0x2D),
            "M" => Some(0x2E),
            "TAB" => Some(0x30),
            "SPACE" => Some(0x31),
            "F1" => Some(0x7A),
            "F2" => Some(0x78),
            "F3" => Some(0x63),
            "F4" => Some(0x76),
            "F5" => Some(0x60),
            "F6" => Some(0x61),
            "F7" => Some(0x62),
            "F8" => Some(0x64),
            "F9" => Some(0x65),
            "F10" => Some(0x6D),
            "F11" => Some(0x67),
            "F12" => Some(0x6F),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HotkeyRegistrationStatus {
    pub spec: String,
    pub registered: bool,
    pub backend: String,
    pub detail: Option<String>,
}

static CURRENT_HOTKEY_SPEC: OnceLock<Mutex<String>> = OnceLock::new();
static HOTKEY_STATUS: OnceLock<Mutex<HotkeyRegistrationStatus>> = OnceLock::new();

fn hotkey_slot() -> &'static Mutex<String> {
    CURRENT_HOTKEY_SPEC
        .get_or_init(|| Mutex::new(prismlink_peer_daemon::default_clipboard_hotkey()))
}

fn status_slot() -> &'static Mutex<HotkeyRegistrationStatus> {
    HOTKEY_STATUS.get_or_init(|| {
        Mutex::new(HotkeyRegistrationStatus {
            spec: prismlink_peer_daemon::default_clipboard_hotkey(),
            registered: false,
            backend: "pending".into(),
            detail: None,
        })
    })
}

fn set_hotkey_status(spec: String, registered: bool, backend: &str, detail: Option<String>) {
    *status_slot().lock().unwrap() = HotkeyRegistrationStatus {
        spec,
        registered,
        backend: backend.to_owned(),
        detail,
    };
}

pub fn hotkey_status() -> HotkeyRegistrationStatus {
    status_slot().lock().unwrap().clone()
}

#[tauri::command]
pub fn get_clipboard_hotkey_status() -> HotkeyRegistrationStatus {
    hotkey_status()
}

pub fn register_clipboard_hotkey(app: AppHandle, spec: String) {
    let parsed = match ParsedHotkey::parse(&spec) {
        Ok(p) => p,
        Err(err) => {
            warn!(%err, "Invalid clipboard_hotkey configured; falling back to platform default");
            let fallback_spec = prismlink_peer_daemon::default_clipboard_hotkey();
            set_hotkey_status(fallback_spec.clone(), false, "invalid", Some(err));
            ParsedHotkey::parse(&fallback_spec).expect("default clipboard hotkey must parse")
        }
    };
    *hotkey_slot().lock().unwrap() = spec.clone();

    #[cfg(target_os = "linux")]
    linux_portal::spawn_or_rebind(app, spec, parsed);

    #[cfg(target_os = "windows")]
    windows_hotkey::spawn_or_rebind(app, spec, parsed);

    #[cfg(target_os = "macos")]
    macos_hotkey::register_or_rebind(app, spec, parsed);
}

#[cfg(target_os = "linux")]
mod linux_portal {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};

    use super::*;
    use tracing::debug;
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

    static PORTAL_TASK: OnceLock<Mutex<Option<tauri::async_runtime::JoinHandle<()>>>> =
        OnceLock::new();
    static ACTIVE_SESSION: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

    fn next_token(prefix: &str) -> String {
        let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
        format!("prismlink_{prefix}_{}_{seq}", std::process::id())
    }

    fn expected_request_path(conn: &zbus::Connection, token: &str) -> Result<String, String> {
        let unique = conn
            .unique_name()
            .ok_or_else(|| "D-Bus connection has no unique name".to_owned())?;
        let sender = unique.as_str().trim_start_matches(':').replace('.', "_");
        Ok(format!(
            "/org/freedesktop/portal/desktop/request/{sender}/{token}"
        ))
    }

    async fn close_previous_session(conn: &zbus::Connection) {
        let prev = ACTIVE_SESSION
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap()
            .take();
        if let Some(handle) = prev
            && let Ok(path) = ObjectPath::try_from(handle.as_str())
        {
            let _ = conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    path,
                    Some("org.freedesktop.portal.Session"),
                    "Close",
                    &(),
                )
                .await;
        }
    }

    pub fn spawn_or_rebind(app: AppHandle, spec: String, hotkey: ParsedHotkey) {
        let slot = PORTAL_TASK.get_or_init(|| Mutex::new(None));
        if let Some(prev) = slot.lock().unwrap().take() {
            prev.abort();
        }
        let handle = tauri::async_runtime::spawn(async move {
            if let Err(err) = run_portal_loop(app, spec.clone(), hotkey).await {
                set_hotkey_status(spec, false, "xdg-global-shortcuts", Some(err.clone()));
                debug!(
                    %err,
                    "XDG GlobalShortcuts portal unavailable; use tray menu or bind `prismlink --clipboard` in compositor"
                );
            }
        });
        *slot.lock().unwrap() = Some(handle);
    }

    async fn run_portal_loop(
        app: AppHandle,
        spec: String,
        hotkey: ParsedHotkey,
    ) -> Result<(), String> {
        use futures_util_lite::StreamExt as _;
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| format!("session D-Bus connect failed: {e}"))?;

        close_previous_session(&conn).await;

        let proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.GlobalShortcuts",
        )
        .await
        .map_err(|e| format!("GlobalShortcuts proxy failed: {e}"))?;

        // Per XDG Portal spec, pre-compute the exact Request path and subscribe to `Response`
        // BEFORE invoking `CreateSession` so fast responses can never be missed.
        let req_token = next_token("gs_req");
        let sess_token = next_token("gs_sess");
        let predicted_req_path = expected_request_path(&conn, &req_token)?;
        let req_obj =
            ObjectPath::try_from(predicted_req_path.as_str()).map_err(|e| e.to_string())?;
        let req_proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            req_obj,
            "org.freedesktop.portal.Request",
        )
        .await
        .map_err(|e| e.to_string())?;
        let mut resp_stream = req_proxy
            .receive_signal("Response")
            .await
            .map_err(|e| e.to_string())?;

        let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
        create_opts.insert("handle_token", Value::from(req_token.as_str()));
        create_opts.insert("session_handle_token", Value::from(sess_token.as_str()));

        let _req_path: OwnedObjectPath = proxy
            .call("CreateSession", &(create_opts,))
            .await
            .map_err(|e| format!("GlobalShortcuts.CreateSession unsupported: {e}"))?;

        // Subscribe to Activated BEFORE BindShortcuts so we never miss a fast trigger.
        let mut activated_stream = proxy
            .receive_signal("Activated")
            .await
            .map_err(|e| e.to_string())?;

        let session_handle: String =
            match tokio::time::timeout(std::time::Duration::from_secs(5), resp_stream.next()).await
            {
                Ok(Some(msg)) => {
                    let (code, results): (u32, HashMap<String, OwnedValue>) =
                        msg.body().deserialize().map_err(|e| e.to_string())?;
                    if code != 0 {
                        return Err(format!("CreateSession declined with response code {code}"));
                    }
                    match results.get("session_handle") {
                        Some(val) => String::try_from(val.clone()).map_err(|e| e.to_string())?,
                        None => return Err("CreateSession response missing session_handle".into()),
                    }
                }
                _ => return Err("CreateSession timed out".into()),
            };

        *ACTIVE_SESSION
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap() = Some(session_handle.clone());

        let trigger = hotkey.to_xdg_trigger();
        let mut desc_map: HashMap<&str, Value<'_>> = HashMap::new();
        desc_map.insert(
            "description",
            Value::from("Toggle PrismLink Clipboard History"),
        );
        desc_map.insert("preferred_trigger", Value::from(trigger.as_str()));
        let shortcuts: Vec<(&str, HashMap<&str, Value<'_>>)> = vec![("toggle_clipboard", desc_map)];
        let bind_token = next_token("gs_bind");
        let predicted_bind_path = expected_request_path(&conn, &bind_token)?;
        let bind_obj =
            ObjectPath::try_from(predicted_bind_path.as_str()).map_err(|e| e.to_string())?;
        let bind_req_proxy = zbus::Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            bind_obj,
            "org.freedesktop.portal.Request",
        )
        .await
        .map_err(|e| e.to_string())?;
        let mut bind_resp_stream = bind_req_proxy
            .receive_signal("Response")
            .await
            .map_err(|e| e.to_string())?;

        let mut bind_opts: HashMap<&str, Value<'_>> = HashMap::new();
        bind_opts.insert("handle_token", Value::from(bind_token.as_str()));

        let sess_obj = ObjectPath::try_from(session_handle.as_str()).map_err(|e| e.to_string())?;
        let _bind_req: OwnedObjectPath = proxy
            .call("BindShortcuts", &(sess_obj, shortcuts, "", bind_opts))
            .await
            .map_err(|e| format!("GlobalShortcuts.BindShortcuts failed: {e}"))?;

        match tokio::time::timeout(std::time::Duration::from_secs(15), bind_resp_stream.next())
            .await
        {
            Ok(Some(msg)) => {
                let (code, _results): (u32, HashMap<String, OwnedValue>) =
                    msg.body().deserialize().map_err(|e| e.to_string())?;
                if code != 0 {
                    return Err(format!("BindShortcuts declined with response code {code}"));
                }
            }
            _ => {
                return Err("BindShortcuts response timed out".into());
            }
        }

        set_hotkey_status(spec, true, "xdg-global-shortcuts", None);
        info!(
            trigger = %trigger,
            "Registered global clipboard hotkey via XDG GlobalShortcuts portal"
        );

        while let Some(msg) = activated_stream.next().await {
            if let Ok((sig_sess, shortcut_id, _, _)) =
                msg.body()
                    .deserialize::<(OwnedObjectPath, String, u64, HashMap<String, OwnedValue>)>()
                && sig_sess.as_str() == session_handle.as_str()
                && shortcut_id == "toggle_clipboard"
            {
                crate::toggle_clipboard_window(&app);
            }
        }
        Ok(())
    }

    mod futures_util_lite {
        use std::pin::Pin;
        use std::task::{Context, Poll};

        pub trait StreamExt: zbus::export::futures_core::Stream + Unpin {
            fn next(&mut self) -> NextFuture<'_, Self>
            where
                Self: Sized,
            {
                NextFuture(self)
            }
        }
        impl<T: zbus::export::futures_core::Stream + Unpin> StreamExt for T {}

        pub struct NextFuture<'a, S>(&'a mut S);
        impl<S: zbus::export::futures_core::Stream + Unpin> std::future::Future for NextFuture<'_, S> {
            type Output = Option<S::Item>;
            fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                Pin::new(&mut *self.0).poll_next(cx)
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_hotkey {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
        UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY,
    };

    const HOTKEY_ID: i32 = 0x504C; // "PL"
    const WM_REBIND_HOTKEY: u32 = WM_APP + 1;
    static THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static SPAWN_GUARD: OnceLock<Mutex<()>> = OnceLock::new();
    static DESIRED_HOTKEY: OnceLock<Mutex<(String, ParsedHotkey)>> = OnceLock::new();

    fn desired() -> &'static Mutex<(String, ParsedHotkey)> {
        DESIRED_HOTKEY.get_or_init(|| {
            let spec = prismlink_peer_daemon::default_clipboard_hotkey();
            let parsed = ParsedHotkey::parse(&spec).unwrap();
            Mutex::new((spec, parsed))
        })
    }

    fn apply_registration(spec: &str, hk: &ParsedHotkey) {
        unsafe {
            let _ = UnregisterHotKey(None, HOTKEY_ID);
        }
        let Some(vk) = hk.to_win32_vk() else {
            warn!(key = %hk.key, "Unsupported Win32 clipboard hotkey key");
            set_hotkey_status(
                spec.to_owned(),
                false,
                "win32-registerhotkey",
                Some(format!("unsupported key '{}'", hk.key)),
            );
            return;
        };
        let mut mods = MOD_NOREPEAT;
        if hk.ctrl {
            mods |= MOD_CONTROL;
        }
        if hk.alt {
            mods |= MOD_ALT;
        }
        if hk.shift {
            mods |= MOD_SHIFT;
        }
        if hk.super_key {
            mods |= MOD_WIN;
        }
        let ok = unsafe { RegisterHotKey(None, HOTKEY_ID, HOT_KEY_MODIFIERS(mods.0), vk) };
        if ok.is_ok() {
            set_hotkey_status(spec.to_owned(), true, "win32-registerhotkey", None);
            info!(hotkey = %hk.to_xdg_trigger(), "Registered Windows global clipboard hotkey");
        } else {
            set_hotkey_status(
                spec.to_owned(),
                false,
                "win32-registerhotkey",
                Some("RegisterHotKey failed (already bound by another app?)".into()),
            );
            warn!(hotkey = %hk.to_xdg_trigger(), "RegisterHotKey failed (already bound by another app?)");
        }
    }

    pub fn spawn_or_rebind(app: AppHandle, spec: String, hotkey: ParsedHotkey) {
        let _spawn_lock = SPAWN_GUARD.get_or_init(|| Mutex::new(())).lock().unwrap();
        *desired().lock().unwrap() = (spec, hotkey);
        let tid = THREAD_ID.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_REBIND_HOTKEY, WPARAM(0), LPARAM(0));
            }
            return;
        }
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<u32>(1);
        let _ = std::thread::Builder::new()
            .name("prismlink-win-hotkey".into())
            .spawn(move || {
                let mut msg = MSG::default();
                // Force creation of the thread message queue BEFORE publishing THREAD_ID so
                // concurrent `PostThreadMessageW` rebinds can never race against queue init.
                unsafe {
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                }
                let tid = unsafe { GetCurrentThreadId() };
                THREAD_ID.store(tid, Ordering::Release);
                let _ = ready_tx.try_send(tid);
                {
                    let (s, hk) = desired().lock().unwrap().clone();
                    apply_registration(&s, &hk);
                }
                // `GetMessageW` returns >0 for normal messages, 0 for WM_QUIT, and -1 on error.
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                    if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == HOTKEY_ID {
                        crate::toggle_clipboard_window(&app);
                    } else if msg.message == WM_REBIND_HOTKEY {
                        let (s, hk) = desired().lock().unwrap().clone();
                        apply_registration(&s, &hk);
                    }
                }
                unsafe {
                    let _ = UnregisterHotKey(None, HOTKEY_ID);
                }
                THREAD_ID.store(0, Ordering::Release);
            });
        let _ = ready_rx.recv_timeout(std::time::Duration::from_millis(250));
    }
}

#[cfg(target_os = "macos")]
mod macos_hotkey {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    type EventTargetRef = *mut c_void;
    type EventHandlerCallRef = *mut c_void;
    type EventRef = *mut c_void;
    type EventHandlerRef = *mut c_void;
    type EventHotKeyRef = *mut c_void;
    type OSStatus = i32;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct EventHotKeyID {
        signature: u32,
        id: u32,
    }

    const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
    const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
    const K_EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
    const TYPE_EVENT_HOT_KEY_ID: u32 = u32::from_be_bytes(*b"hkid");
    const PL_SIGNATURE: u32 = u32::from_be_bytes(*b"PLCB");
    const CMD_KEY: u32 = 1 << 8;
    const SHIFT_KEY: u32 = 1 << 9;
    const OPTION_KEY: u32 = 1 << 11;
    const CONTROL_KEY: u32 = 1 << 12;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> EventTargetRef;
        fn InstallEventHandler(
            in_target: EventTargetRef,
            in_handler: extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus,
            in_num_types: usize,
            in_list: *const EventTypeSpec,
            in_user_data: *mut c_void,
            out_ref: *mut EventHandlerRef,
        ) -> OSStatus;
        fn GetEventParameter(
            in_event: EventRef,
            in_name: u32,
            in_desired_type: u32,
            out_actual_type: *mut u32,
            in_buffer_size: usize,
            out_actual_size: *mut usize,
            out_data: *mut c_void,
        ) -> OSStatus;
        fn RegisterEventHotKey(
            in_hot_key_code: u32,
            in_hot_key_modifiers: u32,
            in_hot_key_id: EventHotKeyID,
            in_target: EventTargetRef,
            in_options: u32,
            out_ref: *mut EventHotKeyRef,
        ) -> OSStatus;
        fn UnregisterEventHotKey(in_hot_key: EventHotKeyRef) -> OSStatus;
    }

    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
    static HANDLER_INSTALLED: AtomicBool = AtomicBool::new(false);
    static HOTKEY_REF_ADDR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    extern "C" fn hotkey_callback(
        _next: EventHandlerCallRef,
        event: EventRef,
        _user_data: *mut c_void,
    ) -> OSStatus {
        let mut hk_id = EventHotKeyID::default();
        let st = unsafe {
            GetEventParameter(
                event,
                K_EVENT_PARAM_DIRECT_OBJECT,
                TYPE_EVENT_HOT_KEY_ID,
                std::ptr::null_mut(),
                std::mem::size_of::<EventHotKeyID>(),
                std::ptr::null_mut(),
                (&mut hk_id as *mut EventHotKeyID).cast(),
            )
        };
        if st == 0 && hk_id.signature == PL_SIGNATURE && hk_id.id == 1 {
            if let Some(app) = APP_HANDLE.get() {
                crate::toggle_clipboard_window(app);
            }
            return 0;
        }
        -9874 // eventNotHandledErr
    }

    pub fn register_or_rebind(app: AppHandle, spec: String, hotkey: ParsedHotkey) {
        let _ = APP_HANDLE.set(app.clone());
        let _ = app.run_on_main_thread(move || unsafe {
            let prev = HOTKEY_REF_ADDR.swap(0, Ordering::AcqRel);
            if prev != 0 {
                let _ = UnregisterEventHotKey(prev as EventHotKeyRef);
            }
            let target = GetApplicationEventTarget();
            if target.is_null() {
                set_hotkey_status(
                    spec,
                    false,
                    "macos-carbon",
                    Some("GetApplicationEventTarget returned null".into()),
                );
                return;
            }
            if !HANDLER_INSTALLED.swap(true, Ordering::AcqRel) {
                let spec_ev = EventTypeSpec {
                    event_class: K_EVENT_CLASS_KEYBOARD,
                    event_kind: K_EVENT_HOT_KEY_PRESSED,
                };
                let mut handler_ref: EventHandlerRef = std::ptr::null_mut();
                let st = InstallEventHandler(
                    target,
                    hotkey_callback,
                    1,
                    &spec_ev,
                    std::ptr::null_mut(),
                    &mut handler_ref,
                );
                if st != 0 {
                    warn!(status = st, "Carbon InstallEventHandler failed");
                    HANDLER_INSTALLED.store(false, Ordering::Release);
                    set_hotkey_status(
                        spec,
                        false,
                        "macos-carbon",
                        Some(format!("InstallEventHandler failed (OSStatus {st})")),
                    );
                    return;
                }
            }
            let Some(vk) = hotkey.to_macos_keycode() else {
                warn!(key = %hotkey.key, "Unsupported macOS Carbon hotkey key");
                set_hotkey_status(
                    spec,
                    false,
                    "macos-carbon",
                    Some(format!("unsupported key '{}'", hotkey.key)),
                );
                return;
            };
            let mut mods = 0u32;
            if hotkey.super_key {
                mods |= CMD_KEY;
            }
            if hotkey.shift {
                mods |= SHIFT_KEY;
            }
            if hotkey.alt {
                mods |= OPTION_KEY;
            }
            if hotkey.ctrl {
                mods |= CONTROL_KEY;
            }
            let mut out_ref: EventHotKeyRef = std::ptr::null_mut();
            let id = EventHotKeyID {
                signature: PL_SIGNATURE,
                id: 1,
            };
            let st = RegisterEventHotKey(vk, mods, id, target, 0, &mut out_ref);
            if st == 0 && !out_ref.is_null() {
                HOTKEY_REF_ADDR.store(out_ref as usize, Ordering::Release);
                set_hotkey_status(spec, true, "macos-carbon", None);
                info!(hotkey = %hotkey.to_xdg_trigger(), "Registered macOS Carbon global clipboard hotkey");
            } else {
                set_hotkey_status(
                    spec,
                    false,
                    "macos-carbon",
                    Some(format!("RegisterEventHotKey failed (OSStatus {st})")),
                );
                warn!(status = st, "Carbon RegisterEventHotKey failed");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cross_platform_hotkey_chords() {
        let win = ParsedHotkey::parse("Ctrl+Alt+V").unwrap();
        assert!(win.ctrl && win.alt && !win.shift && !win.super_key);
        assert_eq!(win.to_xdg_trigger(), "CTRL+ALT+v");
        assert_eq!(win.to_win32_vk(), Some(b'V' as u32));
        assert_eq!(win.to_macos_keycode(), Some(0x09));

        let mac = ParsedHotkey::parse("Cmd+Shift+V").unwrap();
        assert!(mac.super_key && mac.shift && !mac.ctrl && !mac.alt);
        assert_eq!(mac.to_xdg_trigger(), "SHIFT+LOGO+v");

        assert!(ParsedHotkey::parse("V").is_err());
        assert!(ParsedHotkey::parse("Ctrl+Alt").is_err());
    }
}
