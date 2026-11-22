use std::io::{self, BufRead, Write};
use std::sync::mpsc;

use prismlink_client_core::ClientSettings;
use serde::{Deserialize, Serialize};

/// Commands sent from `apps/desktop-launcher` (Tauri v2) to `prismlink-client --session-ipc` via stdin JSON-Lines.
/// Sensitive fields such as `pin` travel ONLY over stdin (never in CLI arguments / `/proc/<pid>/cmdline`).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcCommand {
    Connect {
        /// Primary `ip:tcp_port` address (or first candidate).
        target: String,
        #[serde(default)]
        candidate_addrs: Vec<String>,
        #[serde(default = "default_udp_port")]
        udp_port: u16,
        #[serde(default)]
        host_id: Option<String>,
        #[serde(default)]
        host_name: Option<String>,
        /// `"fps_competitive"` | `"sharp_office"` | `"mobile_saver"`
        #[serde(default = "default_preset")]
        preset: String,
        #[serde(default)]
        pin: Option<String>,
        /// `"dark"` | `"light"`
        #[serde(default = "default_theme")]
        theme: String,
        /// `"zh-CN"` | `"en"`
        #[serde(default = "default_locale")]
        locale: String,
        /// `"micro_pill"` | `"hidden"`
        #[serde(default = "default_hud")]
        hud_mode: String,
        /// Full resolved client settings (global + per-host override) passed from Launcher.
        #[serde(default)]
        settings: Option<Box<ClientSettings>>,
    },
    SubmitPin {
        pin: String,
    },
    SendFile {
        path: String,
        #[serde(default)]
        rate_limit_mbps: Option<u32>,
    },
    CancelFile {
        transfer_id: u64,
    },
    ToggleCamera {
        enabled: bool,
    },
    Cancel,
    Disconnect,
    #[serde(skip)]
    StdinEof,
}

fn default_udp_port() -> u16 {
    48990
}

fn default_preset() -> String {
    "fps_competitive".to_owned()
}

fn default_theme() -> String {
    "dark".to_owned()
}

fn default_locale() -> String {
    "zh-CN".to_owned()
}

fn default_hud() -> String {
    "micro_pill".to_owned()
}

/// Structured events emitted by `prismlink-client --session-ipc` to stdout JSON-Lines.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum IpcEvent {
    Ready,
    Connecting {
        target: String,
    },
    PinRequired {
        host_name: String,
        fingerprint: String,
    },
    PinRejected {
        reason: String,
        retry_after_secs: Option<u32>,
    },
    /// Emitted IMMEDIATELY after TLS 1.3 + NegotiatedSession succeeds (before SDL3 window map)
    /// so Wayland compositors never deadlock waiting for a hidden window's swapchain configure.
    HandshakeAccepted {
        host_name: String,
        link_profile: String,
        rtt_ms: f32,
        derp_region: Option<String>,
    },
    StreamStarted {
        width: u32,
        height: u32,
        codec: String,
    },
    FileProgress {
        transfer_id: u64,
        direction: String,
        filename: String,
        transferred_bytes: u64,
        total_bytes: u64,
    },
    FileCompleted {
        transfer_id: u64,
        direction: String,
        filename: String,
        saved_path: String,
        sha256_hex: String,
    },
    FileFailed {
        transfer_id: u64,
        direction: String,
        filename: String,
        reason: String,
    },
    CameraState {
        active: bool,
        frames_sent: u64,
    },
    PowerResult {
        accepted: bool,
        detail: String,
    },
    Error {
        code: String,
        message: String,
    },
    Disconnected {
        reason: String,
    },
}

/// Non-blocking stdin JSON-Lines reader + stdout JSON-Lines emitter.
pub struct IpcBridge {
    rx: mpsc::Receiver<IpcCommand>,
}

impl IpcBridge {
    /// Start reading JSON-Lines commands on a background thread.
    /// When parent closes stdin (EOF), automatically delivers `IpcCommand::StdinEof` so this process
    /// exits cleanly without ever becoming a zombie.
    pub fn start_stdio() -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("prismlink-ipc-stdin".into())
            .spawn(move || {
                let stdin = io::stdin();
                let mut reader = stdin.lock();
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let _ = tx.send(IpcCommand::StdinEof);
                            break;
                        }
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Ok(cmd) = serde_json::from_str::<IpcCommand>(trimmed)
                                && tx.send(cmd).is_err()
                            {
                                break;
                            }
                        }
                        Err(_) => {
                            let _ = tx.send(IpcCommand::StdinEof);
                            break;
                        }
                    }
                }
            })
            .expect("spawn ipc stdin thread");
        Self { rx }
    }

    pub fn recv_blocking(&self) -> IpcCommand {
        self.rx.recv().unwrap_or(IpcCommand::StdinEof)
    }

    pub fn try_recv(&self) -> Option<IpcCommand> {
        match self.rx.try_recv() {
            Ok(cmd) => Some(cmd),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(IpcCommand::StdinEof),
        }
    }

    pub fn emit(ev: &IpcEvent) {
        if let Ok(line) = serde_json::to_string(ev) {
            let mut out = io::stdout().lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_json_lines_roundtrip_and_pin_retry_events() {
        let cmd_json = r#"{"cmd":"connect","target":"192.168.1.100:48989","preset":"sharp_office","theme":"light","locale":"zh-CN","pin":"482910"}"#;
        let parsed: IpcCommand = serde_json::from_str(cmd_json).unwrap();
        match parsed {
            IpcCommand::Connect {
                target,
                preset,
                theme,
                locale,
                pin,
                ..
            } => {
                assert_eq!(target, "192.168.1.100:48989");
                assert_eq!(preset, "sharp_office");
                assert_eq!(theme, "light");
                assert_eq!(locale, "zh-CN");
                assert_eq!(pin.as_deref(), Some("482910"));
            }
            _ => panic!("expected Connect"),
        }

        let ev = IpcEvent::PinRejected {
            reason: "invalid_pin".into(),
            retry_after_secs: None,
        };
        let encoded = serde_json::to_string(&ev).unwrap();
        let decoded: IpcEvent = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, ev);

        let hs = IpcEvent::HandshakeAccepted {
            host_name: "Linux-Desktop".into(),
            link_profile: "LanDirect".into(),
            rtt_ms: 0.25,
            derp_region: None,
        };
        let encoded_hs = serde_json::to_string(&hs).unwrap();
        assert!(encoded_hs.contains(r#""ev":"handshake_accepted""#));
    }
}
