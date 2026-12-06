use std::sync::{Mutex, mpsc};

use prismlink_host_core::{HostError, PrivacyModeBackend};
use tracing::{info, warn};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::BlockInput;
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SC_MONITORPOWER, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SYSCOMMAND,
};

enum BlockInputCmd {
    Set(bool, mpsc::Sender<bool>),
    Shutdown,
}

#[derive(Default)]
struct WinPrivacyState {
    monitor_off: bool,
    input_blocked: bool,
    block_tx: Option<mpsc::Sender<BlockInputCmd>>,
}

/// Windows RAII privacy guard:
/// - Visual blanking: `WM_SYSCOMMAND` + `SC_MONITORPOWER` (2 = power off, -1 = power on)
/// - Optional physical input suppression: `BlockInput(TRUE/FALSE)` pinned to a single dedicated
///   Win32 thread (required by Win32 `BlockInput` thread-affinity so `BlockInput(FALSE)` never
///   silently fails across thread pools!). Unconditionally restored on `Drop`.
pub struct WindowsPrivacyGuard {
    state: Mutex<WinPrivacyState>,
}

impl Default for WindowsPrivacyGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsPrivacyGuard {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(WinPrivacyState::default()),
        }
    }

    fn ensure_block_thread(st: &mut WinPrivacyState) -> &mpsc::Sender<BlockInputCmd> {
        st.block_tx.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<BlockInputCmd>();
            let _ = std::thread::Builder::new()
                .name("prismlink-win32-blockinput".into())
                .spawn(move || {
                    let mut blocked = false;
                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            BlockInputCmd::Set(enable, reply) => {
                                let ok = unsafe { BlockInput(enable).is_ok() };
                                if ok {
                                    blocked = enable;
                                }
                                let _ = reply.send(ok);
                            }
                            BlockInputCmd::Shutdown => break,
                        }
                    }
                    if blocked {
                        let _ = unsafe { BlockInput(false) };
                    }
                });
            tx
        })
    }

    fn set_block_input(st: &mut WinPrivacyState, enable: bool) -> bool {
        let tx = Self::ensure_block_thread(st).clone();
        let (rtx, rrx) = mpsc::channel();
        if tx.send(BlockInputCmd::Set(enable, rtx)).is_err() {
            return false;
        }
        rrx.recv_timeout(std::time::Duration::from_secs(1))
            .unwrap_or(false)
    }

    fn set_monitor_power(off: bool) -> bool {
        let power_state = if off { 2isize } else { -1isize };
        let mut result: usize = 0;
        let rc = unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SYSCOMMAND,
                WPARAM(SC_MONITORPOWER as usize),
                LPARAM(power_state),
                SMTO_ABORTIFHUNG,
                1000,
                Some(&mut result),
            )
        };
        rc.0 != 0
    }
}

impl PrivacyModeBackend for WindowsPrivacyGuard {
    fn is_supported(&self) -> bool {
        true
    }

    fn set_privacy_mode(
        &self,
        black_screen: bool,
        lock_physical_input: bool,
    ) -> Result<String, HostError> {
        let mut st = self.state.lock().unwrap();
        let mut notes = Vec::new();
        if black_screen && !st.monitor_off {
            if Self::set_monitor_power(true) {
                st.monitor_off = true;
                notes.push("monitor=off".to_owned());
            } else {
                notes.push("monitor=degraded".to_owned());
            }
        } else if !black_screen && st.monitor_off {
            let _ = Self::set_monitor_power(false);
            st.monitor_off = false;
            notes.push("monitor=on".to_owned());
        }

        if lock_physical_input && !st.input_blocked {
            if Self::set_block_input(&mut st, true) {
                st.input_blocked = true;
                notes.push("block_input=on".to_owned());
            } else {
                warn!("Win32 BlockInput(TRUE) requires elevated/service privileges; continuing");
                notes.push("block_input=requires_admin".to_owned());
            }
        } else if !lock_physical_input && st.input_blocked {
            let _ = Self::set_block_input(&mut st, false);
            st.input_blocked = false;
            notes.push("block_input=off".to_owned());
        }

        let summary = if notes.is_empty() {
            "privacy unchanged".to_owned()
        } else {
            notes.join(", ")
        };
        info!(black_screen, lock_physical_input, %summary, "Updated Windows privacy guard");
        Ok(summary)
    }

    fn restore(&self) {
        let mut st = self.state.lock().unwrap();
        if st.input_blocked {
            let _ = Self::set_block_input(&mut st, false);
            st.input_blocked = false;
        }
        if st.monitor_off {
            let _ = Self::set_monitor_power(false);
            st.monitor_off = false;
        }
    }
}

impl Drop for WindowsPrivacyGuard {
    fn drop(&mut self) {
        self.restore();
        if let Some(tx) = self.state.lock().unwrap().block_tx.take() {
            let _ = tx.send(BlockInputCmd::Shutdown);
        }
    }
}
