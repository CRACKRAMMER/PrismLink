//! Keep access notices alive while the WebView is in the tray. This is a read-only
//! observer. A request is never an instruction to issue a PIN or approve a session.
use std::collections::HashSet;
use std::time::{Duration, Instant};

use prismlink_host_core::{default_admin_session_path, tray::TrayLocale};
use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::{collaboration_inbox::notify_desktop, local_host::local_admin_request};

const ATTEMPT_COOLDOWN: Duration = Duration::from_secs(15);

#[derive(Deserialize, Default)]
#[serde(default)]
struct Access {
    pairing_attempts: Vec<Entry>,
    pending_approvals: Vec<Entry>,
    active_sessions: Vec<Entry>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Entry {
    request_id: String,
    session_id: String,
    client_id: String,
    client_name: String,
    peer_addr: String,
    requested_at_unix: u64,
    remaining_secs: u64,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Pair,
    Approve,
    Connected,
}

#[derive(Clone, Serialize)]
struct Notice {
    kind: Kind,
    name: String,
    address: String,
    remaining_secs: u64,
}

impl Notice {
    fn new(kind: Kind, entry: &Entry) -> Self {
        // A client-supplied display name must not obscure the observed address.
        let name = entry
            .client_name
            .chars()
            .filter(|c| {
                !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            .take(64)
            .collect();
        Self {
            kind,
            name,
            address: entry.peer_addr.clone(),
            remaining_secs: entry.remaining_secs,
        }
    }
}

#[derive(Default)]
struct Observer {
    attempts: HashSet<(String, u64)>,
    requests: HashSet<String>,
    sessions: HashSet<String>,
    last_attempt: Option<Instant>,
}

impl Observer {
    fn collect(&mut self, data: Access, now: Instant) -> Vec<Notice> {
        // Coalesce a burst into one notice per action. Never throttle an approval
        // because an unauthenticated peer previously asked to pair.
        let mut changes = Vec::new();
        let waiting = data
            .pending_approvals
            .iter()
            .filter(|e| e.remaining_secs > 0 && !e.request_id.is_empty())
            .collect::<Vec<_>>();
        if let Some(approval) = waiting
            .iter()
            .find(|e| !self.requests.contains(&e.request_id))
        {
            changes.push(Notice::new(Kind::Approve, approval));
        }
        if let Some(session) = data
            .active_sessions
            .iter()
            .find(|e| !e.session_id.is_empty() && !self.sessions.contains(&e.session_id))
        {
            changes.push(Notice::new(Kind::Connected, session));
        }
        if self
            .last_attempt
            .is_none_or(|t| now.duration_since(t) >= ATTEMPT_COOLDOWN)
            && let Some(attempt) = data.pairing_attempts.iter().find(|e| {
                !e.client_id.is_empty()
                    && !self
                        .attempts
                        .contains(&(e.client_id.clone(), e.requested_at_unix))
                    && !waiting.iter().any(|a| a.client_id == e.client_id)
                    && !data
                        .active_sessions
                        .iter()
                        .any(|s| !e.peer_addr.is_empty() && e.peer_addr == s.peer_addr)
            })
        {
            self.last_attempt = Some(now);
            changes.push(Notice::new(Kind::Pair, attempt));
        }
        self.requests = waiting.iter().map(|e| e.request_id.clone()).collect();
        self.attempts = data
            .pairing_attempts
            .into_iter()
            .map(|e| (e.client_id, e.requested_at_unix))
            .collect();
        self.sessions = data
            .active_sessions
            .into_iter()
            .map(|e| e.session_id)
            .collect();
        changes
    }
}

async fn native(notice: Notice) {
    // The Host itself already notifies about connected sessions on every
    // desktop and sends an actionable approval notification on Linux.
    let settings = crate::settings::get_client_settings();
    let locale = TrayLocale::resolve(settings.as_ref().map_or("system", |s| s.ui.locale.as_str()));
    let (title, body) = match notice.kind {
        Kind::Pair => (
            locale.text("Remote pairing requested", "收到远控配对请求"),
            locale.text(
                "Verify the device in PrismLink before generating a one-time PIN.",
                "请在 PrismLink 核对设备，再决定是否生成一次性配对码。",
            ),
        ),
        Kind::Approve if !cfg!(target_os = "linux") => (
            locale.text("Remote access requested", "远控连接等待审批"),
            locale.text(
                "Open This Device in PrismLink to review the request.",
                "请在 PrismLink「本机接入」中审批。",
            ),
        ),
        _ => return,
    };
    // Keep untrusted device names out of the system notification.
    let body = match notice.address.parse::<std::net::SocketAddr>() {
        Ok(addr) => format!("{} · {body}", addr.ip()),
        Err(_) => body.to_owned(),
    };
    notify_desktop(title, &body).await;
}

async fn sync_access_snapshot(app: &tauri::AppHandle, monitor: &mut Observer) {
    let response = local_admin_request("GET".into(), "/admin/api/access".into(), None).await;
    let value = match response {
        Ok(value) => value,
        Err(e) if e.starts_with("HTTP 404") => {
            let Ok(value) =
                local_admin_request("GET".into(), "/admin/api/overview".into(), None).await
            else {
                return;
            };
            value
        }
        Err(_) => return,
    };
    let Ok(snapshot) = serde_json::from_value::<Access>(value) else {
        return;
    };
    for notice in monitor.collect(snapshot, Instant::now()) {
        let _ = app.emit("prismlink://host-access", &notice);
        tokio::spawn(native(notice));
    }
}

pub async fn watch(app: tauri::AppHandle) {
    use tokio::io::AsyncBufReadExt;
    let mut monitor = Observer::default();
    let path = default_admin_session_path();
    loop {
        if !path.is_file() {
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }
        match crate::local_host::connect_admin_sse().await {
            Ok(mut reader) => {
                sync_access_snapshot(&app, &mut monitor).await;
                let mut current_event = String::new();
                loop {
                    let mut line = String::new();
                    let read_res =
                        tokio::time::timeout(Duration::from_secs(45), reader.read_line(&mut line))
                            .await;
                    let Ok(Ok(n)) = read_res else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                    if let Some(ev_name) = trimmed.strip_prefix("event:") {
                        current_event = ev_name.trim().to_owned();
                    } else if trimmed.is_empty() && !current_event.is_empty() {
                        let kind = std::mem::take(&mut current_event);
                        let _ = app.emit(
                            "prismlink://host-event",
                            &serde_json::json!({ "kind": kind }),
                        );
                        if matches!(kind.as_str(), "overview" | "approvals" | "ready") {
                            sync_access_snapshot(&app, &mut monitor).await;
                        }
                    }
                }
            }
            Err(err) if err.starts_with("HTTP 404") => {
                // Compatibility with an older running Host without `/admin/api/events`: gentle 5s poll.
                sync_access_snapshot(&app, &mut monitor).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn coalesces_attempts_without_losing_an_approval_or_a_session() {
        let mut observer = Observer::default();
        let now = Instant::now();
        let test = |id: &str| {
            serde_json::from_value::<Access>(json!({
                "pairing_attempts": [{
                    "client_id": id,
                    "requested_at_unix": 15,
                    "client_name": "Phone\n\u{202e}X",
                    "peer_addr": "127.0.0.1:1"
                }]
            }))
            .unwrap()
        };
        let first = observer.collect(test("a"), now);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].name, "PhoneX");
        assert_eq!(first[0].kind, Kind::Pair);
        assert!(observer.collect(test("b"), now).is_empty());
        assert!(
            observer
                .collect(test("b"), now + ATTEMPT_COOLDOWN)
                .is_empty()
        );
        let newer = now + ATTEMPT_COOLDOWN;
        let data = || {
            serde_json::from_value::<Access>(json!({
                "pairing_attempts": [{"client_id": "c", "requested_at_unix": 16}],
                "pending_approvals": [{"client_id": "c", "request_id": "request-1", "remaining_secs": 26}],
                "active_sessions": [{"session_id": "session-1"}]
            }))
            .unwrap()
        };
        let kinds = observer
            .collect(data(), newer)
            .into_iter()
            .map(|n| n.kind)
            .collect::<Vec<_>>();
        assert_eq!(kinds, [Kind::Approve, Kind::Connected]);
        assert!(observer.collect(data(), newer).is_empty());
        assert_eq!(observer.collect(test("d"), newer)[0].kind, Kind::Pair);
    }

    #[test]
    fn ignores_expired_approvals_and_superseded_pairing_attempts() {
        let data = serde_json::from_value::<Access>(json!({
            "pending_approvals": [{"request_id": "expired", "remaining_secs": 0}],
            "pairing_attempts": [{"client_id": "client", "peer_addr": "192.168.1.5:34780"}],
            "active_sessions": [{"session_id": "session", "peer_addr": "192.168.1.5:34780"}]
        }))
        .unwrap();
        let mut observer = Observer::default();
        let notices = observer.collect(data, Instant::now());
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].kind, Kind::Connected);
    }
}
