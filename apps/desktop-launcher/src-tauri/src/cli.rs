//! Unified PrismLink PC CLI (`prismlink config|status|peers|clipboard|adb`).
//!
//! Runs directly inside the single `prismlink` binary BEFORE initializing GTK/WebKitGTK/Tauri,
//! supporting both human-readable output and `--json` for scripts and automation.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use prismlink_adb_wireless::{
    AdbRsaKeypair, build_privileged_daemon_launch_cmd, detect_external_adb_usb_devices,
    discover_adb_both_filtered, pair_wireless_adb, resolve_prismlink_apk_path_over_adb,
    run_wireless_adb_shell,
};
use prismlink_client_core::{ClientSettings, default_client_settings_path};
use prismlink_host_core::{
    PersistedHostSettings, default_host_data_dir, default_host_settings_path,
};
use prismlink_peer_daemon::{DaemonConfig, DaemonIpcRequest, default_daemon_config_path};
use serde_json::{Value, json};

#[derive(Debug, Parser)]
#[command(
    name = "prismlink",
    about = "PrismLink CLI for configuration, status, peers, clipboard, and ADB activation"
)]
struct PrismLinkCli {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: TopCommand,
}

#[derive(Debug, Subcommand)]
enum TopCommand {
    /// Inspect, initialize, edit, or validate client.toml, host.toml, and daemon.toml.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Show live Host and Collaboration Daemon status.
    Status,
    /// Manage paired collaboration peers.
    Peers {
        #[command(subcommand)]
        action: PeersAction,
    },
    /// Interact with unified clipboard history or toggle the standalone popup.
    Clipboard {
        #[command(subcommand)]
        action: Option<ClipboardAction>,
    },
    /// Wireless / USB ADB helper for activating Android Host from the terminal.
    Adb {
        #[command(subcommand)]
        action: AdbAction,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ConfigTarget {
    Client,
    Host,
    Daemon,
}

#[derive(Debug, Subcommand)]
enum ConfigAction {
    /// Print all configuration and data file paths.
    Path,
    /// Write default configuration templates (daemon.toml with comments, client.toml, host.toml).
    Init {
        /// Overwrite existing configuration files.
        #[arg(long)]
        force: bool,
    },
    /// Show effective configuration for one or all targets.
    Show {
        #[arg(long, value_enum)]
        target: Option<ConfigTarget>,
    },
    /// Read a configuration key using `<target>.<key>` (e.g. `daemon.clipboard_hotkey`, `client.video.fps`).
    Get { key: String },
    /// Update a configuration key using `<target>.<key> <value>` with validation and live reload.
    Set {
        key: String,
        value: String,
        /// Required when modifying privileged host fields (`global_prep_cmd`, `global_undo_cmd`,
        /// `apps`, `file_browser_root`, `web_tls_cert`, `web_tls_key`).
        #[arg(long)]
        allow_privileged: bool,
    },
    /// Set or clear the Host unattended access password securely via Argon2id (never via `config set`).
    SetPassword {
        /// Clear the unattended password instead of setting a new one.
        #[arg(long)]
        clear: bool,
        /// Read the password from stdin (first line) instead of an interactive prompt.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Validate syntax and ranges of client.toml, host.toml, and daemon.toml.
    Validate,
}

#[derive(Debug, Subcommand)]
enum PeersAction {
    /// List paired peers and their live connection status.
    List,
    /// Connect or pair with a peer (`host:port`).
    Connect {
        addr: String,
        #[arg(long)]
        pin: Option<String>,
        #[arg(long)]
        device_id: Option<String>,
    },
    /// Trigger immediate reconnection to all offline paired peers.
    Reconnect,
    /// Set or clear a custom display alias for a paired peer.
    Rename {
        device_id: String,
        alias: Option<String>,
        /// Clear the custom alias and restore the peer's advertised name.
        #[arg(long)]
        clear: bool,
    },
    /// Revoke trust and disconnect a paired peer.
    Revoke { device_id: String },
}

#[derive(Debug, Subcommand)]
enum ClipboardAction {
    /// Toggle the standalone clipboard history popup window.
    Toggle,
    /// List recent clipboard history items.
    List,
    /// Write text into the unified clipboard & broadcast to allowed peers.
    Push { text: String },
    /// Apply a specific clipboard history item ID back to the local clipboard.
    Apply { item_id: String },
    /// Clear unpinned clipboard history items.
    Clear,
}

#[derive(Debug, Subcommand)]
enum AdbAction {
    /// Discover Android Wireless Debugging pairing & connect services on LAN mDNS.
    Discover {
        #[arg(long, default_value_t = 2000)]
        timeout_ms: u64,
    },
    /// Pair with an Android device using Wireless Debugging pairing code.
    Pair {
        #[arg(long)]
        host: String,
        #[arg(long)]
        port: u16,
        #[arg(long)]
        code: String,
    },
    /// Launch PrismLink's privileged Android daemon via Wireless ADB using a Binder Token.
    Activate {
        #[arg(long)]
        host: String,
        #[arg(long)]
        port: u16,
        #[arg(long)]
        token: String,
        #[arg(long)]
        apk_path: Option<String>,
        #[arg(long, default_value = "com.crackrammer.prismlink")]
        package: String,
    },
    /// List USB-connected Android devices reported by system `adb` (optional fallback).
    Usb,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfigPaths {
    pub client_path: PathBuf,
    pub host_path: PathBuf,
    pub daemon_path: PathBuf,
    pub paired_devices_path: PathBuf,
    pub data_dir: PathBuf,
}

impl ConfigPaths {
    pub fn default_paths() -> Self {
        let data_dir = default_host_data_dir();
        Self {
            client_path: default_client_settings_path(),
            host_path: default_host_settings_path(),
            daemon_path: default_daemon_config_path(),
            paired_devices_path: data_dir.join("paired_devices.toml"),
            data_dir,
        }
    }

    #[cfg(test)]
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            client_path: dir.join("client.toml"),
            host_path: dir.join("host.toml"),
            daemon_path: dir.join("daemon.toml"),
            paired_devices_path: dir.join("paired_devices.toml"),
            data_dir: dir.to_path_buf(),
        }
    }
}

pub fn run_cli(args: Vec<OsString>) -> Result<(), String> {
    let cli = match PrismLinkCli::try_parse_from(args) {
        Ok(parsed) => parsed,
        Err(err) => {
            if err.use_stderr() {
                return Err(err.to_string());
            }
            print!("{err}");
            return Ok(());
        }
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to initialize async runtime: {e}"))?;

    let paths = ConfigPaths::default_paths();
    rt.block_on(execute_cli(cli, &paths))
}

async fn execute_cli(cli: PrismLinkCli, paths: &ConfigPaths) -> Result<(), String> {
    let json_mode = cli.json;
    match cli.command {
        TopCommand::Config { action } => execute_config(action, paths, json_mode).await,
        TopCommand::Status => execute_status(json_mode).await,
        TopCommand::Peers { action } => execute_peers(action, json_mode).await,
        TopCommand::Clipboard { action } => {
            execute_clipboard(action.unwrap_or(ClipboardAction::Toggle), json_mode).await
        }
        TopCommand::Adb { action } => execute_adb(action, json_mode).await,
    }
}

fn print_json(val: &Value) -> Result<(), String> {
    let s = serde_json::to_string_pretty(val).map_err(|e| e.to_string())?;
    println!("{s}");
    Ok(())
}

async fn execute_config(
    action: ConfigAction,
    paths: &ConfigPaths,
    json_mode: bool,
) -> Result<(), String> {
    match action {
        ConfigAction::Path => {
            let out = config_paths_json(paths);
            if json_mode {
                print_json(&out)?;
            } else {
                println!("client:         {}", paths.client_path.display());
                println!("host:           {}", paths.host_path.display());
                println!("daemon:         {}", paths.daemon_path.display());
                println!("paired_devices: {}", paths.paired_devices_path.display());
                println!("data_dir:       {}", paths.data_dir.display());
            }
            Ok(())
        }
        ConfigAction::Init { force } => {
            let summary = init_configs(paths, force)?;
            if json_mode {
                print_json(&summary)?;
            } else {
                for (name, status) in summary.as_object().into_iter().flatten() {
                    println!("{name}: {}", status.as_str().unwrap_or("ok"));
                }
            }
            Ok(())
        }
        ConfigAction::Show { target } => {
            let val = show_configs(paths, target)?;
            if json_mode {
                print_json(&val)?;
            } else if let Some(t) = target {
                let toml_str = match t {
                    ConfigTarget::Client => {
                        let cfg = load_client_settings(&paths.client_path)?;
                        toml::to_string_pretty(&cfg).map_err(|e| e.to_string())?
                    }
                    ConfigTarget::Host => {
                        let cfg = load_host_settings(&paths.host_path)?.redacted();
                        toml::to_string_pretty(&cfg).map_err(|e| e.to_string())?
                    }
                    ConfigTarget::Daemon => {
                        let cfg = DaemonConfig::load_from_path(&paths.daemon_path)
                            .map_err(|e| e.to_string())?;
                        toml::to_string_pretty(&cfg).map_err(|e| e.to_string())?
                    }
                };
                print!("{toml_str}");
            } else {
                let c = load_client_settings(&paths.client_path)?;
                let h = load_host_settings(&paths.host_path)?.redacted();
                let d =
                    DaemonConfig::load_from_path(&paths.daemon_path).map_err(|e| e.to_string())?;
                println!("# === daemon.toml ({}) ===", paths.daemon_path.display());
                println!("{}", toml::to_string_pretty(&d).map_err(|e| e.to_string())?);
                println!("# === host.toml ({}) ===", paths.host_path.display());
                println!("{}", toml::to_string_pretty(&h).map_err(|e| e.to_string())?);
                println!("# === client.toml ({}) ===", paths.client_path.display());
                println!("{}", toml::to_string_pretty(&c).map_err(|e| e.to_string())?);
            }
            Ok(())
        }
        ConfigAction::Get { key } => {
            let val = get_config_key(paths, &key)?;
            if json_mode {
                print_json(&json!({ "key": key, "value": val }))?;
            } else {
                match &val {
                    Value::String(s) => println!("{s}"),
                    _ => println!("{val}"),
                }
            }
            Ok(())
        }
        ConfigAction::Set {
            key,
            value,
            allow_privileged,
        } => {
            let (target, field_path, new_val, live_reloaded) =
                apply_config_set(paths, &key, &value, allow_privileged).await?;
            let _ = (target, field_path);
            if json_mode {
                print_json(&json!({
                    "key": key,
                    "value": new_val,
                    "live_reloaded": live_reloaded,
                }))?;
            } else {
                println!(
                    "Updated {key} = {new_val}{}",
                    if live_reloaded {
                        " (live-reloaded)"
                    } else {
                        ""
                    }
                );
            }
            Ok(())
        }
        ConfigAction::SetPassword {
            clear,
            password_stdin,
        } => {
            let new_password = if clear {
                None
            } else {
                let raw = read_cli_password(password_stdin)?;
                if raw.trim().len() < 8 {
                    return Err("unattended password must be at least 8 characters".into());
                }
                Some(raw)
            };
            let mut live_reloaded = false;
            if crate::local_host::live_host_session().await.is_some() {
                let body = serde_json::to_string(&json!({
                    "password": new_password,
                }))
                .map_err(|e| e.to_string())?;
                crate::local_host::proxy_admin_http("POST", "/admin/api/password", Some(&body))
                    .await?;
                live_reloaded = true;
            } else {
                let mut host = load_host_settings(&paths.host_path)?;
                host.unattended_password_hash = match new_password {
                    Some(pw) => Some(
                        prismlink_host_core::pairing::hash_unattended_password(&pw)
                            .map_err(|e| e.to_string())?,
                    ),
                    None => None,
                };
                host.validate()?;
                host.save_atomic(&paths.host_path)
                    .map_err(|e| e.to_string())?;
            }
            if json_mode {
                print_json(&json!({
                    "cleared": clear,
                    "live_reloaded": live_reloaded,
                }))?;
            } else if clear {
                println!(
                    "Cleared Host unattended password{}.",
                    if live_reloaded {
                        " (live-reloaded)"
                    } else {
                        ""
                    }
                );
            } else {
                println!(
                    "Updated Host unattended password (Argon2id){}.",
                    if live_reloaded {
                        " (live-reloaded)"
                    } else {
                        ""
                    }
                );
            }
            Ok(())
        }
        ConfigAction::Validate => {
            let (ok, report) = validate_configs(paths);
            if json_mode {
                print_json(&report)?;
            } else if let Some(items) = report.get("files").and_then(|v| v.as_array()) {
                for item in items {
                    let target = item["target"].as_str().unwrap_or("");
                    let path = item["path"].as_str().unwrap_or("");
                    let status = item["status"].as_str().unwrap_or("");
                    let err = item["error"].as_str();
                    if let Some(e) = err {
                        println!("[ERROR] {target} ({path}): {e}");
                    } else {
                        println!("[OK]    {target} ({path}): {status}");
                    }
                }
            }
            if ok {
                Ok(())
            } else {
                Err("configuration validation failed".into())
            }
        }
    }
}

fn config_paths_json(paths: &ConfigPaths) -> Value {
    json!({
        "client": paths.client_path.display().to_string(),
        "host": paths.host_path.display().to_string(),
        "daemon": paths.daemon_path.display().to_string(),
        "paired_devices": paths.paired_devices_path.display().to_string(),
        "data_dir": paths.data_dir.display().to_string(),
    })
}

fn load_client_settings(path: &Path) -> Result<ClientSettings, String> {
    if path.exists() {
        ClientSettings::load_from_path(path).map_err(|e| format!("client.toml: {e}"))
    } else {
        Ok(ClientSettings::default())
    }
}

fn load_host_settings(path: &Path) -> Result<PersistedHostSettings, String> {
    PersistedHostSettings::load_or_default(path)
        .map_err(|e| format!("host.toml: {e}"))
        .map(|opt| opt.unwrap_or_default())
}

fn init_configs(paths: &ConfigPaths, force: bool) -> Result<Value, String> {
    let mut results = serde_json::Map::new();

    if force || !paths.daemon_path.exists() {
        let rendered = DaemonConfig::default().render_commented_template();
        prismlink_plugin_core::atomic_write_secret_file(&paths.daemon_path, rendered.as_bytes())
            .map_err(|e| format!("write daemon.toml: {e}"))?;
        results.insert(
            "daemon".into(),
            Value::String(format!("wrote {}", paths.daemon_path.display())),
        );
    } else {
        results.insert(
            "daemon".into(),
            Value::String(format!("exists ({})", paths.daemon_path.display())),
        );
    }

    if force || !paths.host_path.exists() {
        PersistedHostSettings::default()
            .save_atomic(&paths.host_path)
            .map_err(|e| format!("write host.toml: {e}"))?;
        results.insert(
            "host".into(),
            Value::String(format!("wrote {}", paths.host_path.display())),
        );
    } else {
        results.insert(
            "host".into(),
            Value::String(format!("exists ({})", paths.host_path.display())),
        );
    }

    if force || !paths.client_path.exists() {
        ClientSettings::default()
            .save_atomic(&paths.client_path)
            .map_err(|e| format!("write client.toml: {e}"))?;
        results.insert(
            "client".into(),
            Value::String(format!("wrote {}", paths.client_path.display())),
        );
    } else {
        results.insert(
            "client".into(),
            Value::String(format!("exists ({})", paths.client_path.display())),
        );
    }

    Ok(Value::Object(results))
}

fn show_configs(paths: &ConfigPaths, target: Option<ConfigTarget>) -> Result<Value, String> {
    match target {
        Some(ConfigTarget::Client) => {
            let cfg = load_client_settings(&paths.client_path)?;
            serde_json::to_value(cfg).map_err(|e| e.to_string())
        }
        Some(ConfigTarget::Host) => {
            let cfg = load_host_settings(&paths.host_path)?.redacted();
            serde_json::to_value(cfg).map_err(|e| e.to_string())
        }
        Some(ConfigTarget::Daemon) => {
            let cfg =
                DaemonConfig::load_from_path(&paths.daemon_path).map_err(|e| e.to_string())?;
            serde_json::to_value(cfg).map_err(|e| e.to_string())
        }
        None => {
            let c = load_client_settings(&paths.client_path)?;
            let h = load_host_settings(&paths.host_path)?.redacted();
            let d = DaemonConfig::load_from_path(&paths.daemon_path).map_err(|e| e.to_string())?;
            Ok(json!({
                "daemon": d,
                "host": h,
                "client": c,
            }))
        }
    }
}

fn split_target_and_path(spec: &str) -> Result<(ConfigTarget, Vec<String>), String> {
    let parts: Vec<String> = spec
        .trim()
        .split('.')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if parts.len() < 2 {
        return Err(format!(
            "invalid config key '{spec}': expected `<client|host|daemon>.<field>[.<subfield>]`"
        ));
    }
    let target = match parts[0].as_str() {
        "client" => ConfigTarget::Client,
        "host" => ConfigTarget::Host,
        "daemon" => ConfigTarget::Daemon,
        other => {
            return Err(format!(
                "unknown config target '{other}': expected `client`, `host`, or `daemon`"
            ));
        }
    };
    Ok((target, parts[1..].to_vec()))
}

fn get_config_key(paths: &ConfigPaths, spec: &str) -> Result<Value, String> {
    let (target, path) = split_target_and_path(spec)?;
    let root = show_configs(paths, Some(target))?;
    let mut cursor = &root;
    for seg in &path {
        cursor = cursor
            .get(seg)
            .ok_or_else(|| format!("config key '{spec}' not found (missing segment '{seg}')"))?;
    }
    Ok(cursor.clone())
}

fn parse_typed_value(raw: &str, existing: &Value) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("null") || trimmed.eq_ignore_ascii_case("none") {
        return Ok(Value::Null);
    }
    match existing {
        Value::Bool(_) => match trimmed.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(Value::Bool(true)),
            "false" | "0" | "no" | "off" => Ok(Value::Bool(false)),
            _ => Err(format!("expected boolean (true/false), got '{raw}'")),
        },
        Value::Number(num) => {
            if num.is_i64() || num.is_u64() {
                let parsed: i64 = trimmed
                    .parse()
                    .map_err(|_| format!("expected integer, got '{raw}'"))?;
                Ok(Value::Number(parsed.into()))
            } else {
                let parsed: f64 = trimmed
                    .parse()
                    .map_err(|_| format!("expected number, got '{raw}'"))?;
                serde_json::Number::from_f64(parsed)
                    .map(Value::Number)
                    .ok_or_else(|| format!("invalid float '{raw}'"))
            }
        }
        Value::String(_) => Ok(Value::String(raw.to_owned())),
        Value::Null => {
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                Ok(v)
            } else {
                Ok(Value::String(raw.to_owned()))
            }
        }
        Value::Array(_) | Value::Object(_) => serde_json::from_str::<Value>(trimmed)
            .map_err(|e| format!("expected JSON array/object for structured field: {e}")),
    }
}

fn mutate_json_path(root: &mut Value, path: &[String], raw_value: &str) -> Result<Value, String> {
    let mut cursor = root;
    for seg in &path[..path.len() - 1] {
        cursor = cursor
            .get_mut(seg)
            .ok_or_else(|| format!("unknown config path segment '{seg}'"))?;
    }
    let leaf = path.last().unwrap();
    let obj = cursor
        .as_object_mut()
        .ok_or_else(|| format!("parent of '{leaf}' is not a table"))?;
    let existing = match obj.get(leaf) {
        Some(v) => v.clone(),
        None if leaf == "relay_key" => Value::Null,
        None => return Err(format!("unknown config key '{leaf}'")),
    };
    let parsed = parse_typed_value(raw_value, &existing)?;
    obj.insert(leaf.clone(), parsed.clone());
    Ok(parsed)
}

const PRIVILEGED_HOST_FIELDS: &[&str] = &[
    "global_prep_cmd",
    "global_undo_cmd",
    "apps",
    "file_browser_root",
    "web_tls_cert",
    "web_tls_key",
];

fn read_cli_password(password_stdin: bool) -> Result<String, String> {
    use std::io::{BufRead, Write};
    if password_stdin {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| format!("failed to read password from stdin: {e}"))?;
        return Ok(line.trim_end_matches(&['\r', '\n'][..]).to_owned());
    }
    eprint!("Enter Host unattended password (min 8 chars): ");
    let _ = std::io::stderr().flush();
    #[cfg(unix)]
    let raw = {
        use std::os::unix::io::AsRawFd;
        let fd = std::io::stdin().as_raw_fd();
        let mut orig: libc::termios = unsafe { std::mem::zeroed() };
        let tty = unsafe { libc::tcgetattr(fd, &mut orig) } == 0;
        if tty {
            let mut no_echo = orig;
            no_echo.c_lflag &= !libc::ECHO;
            unsafe { libc::tcsetattr(fd, libc::TCSANOW, &no_echo) };
        }
        let mut line = String::new();
        let res = std::io::stdin().lock().read_line(&mut line);
        if tty {
            unsafe { libc::tcsetattr(fd, libc::TCSANOW, &orig) };
            eprintln!();
        }
        res.map_err(|e| format!("failed to read password: {e}"))?;
        line
    };
    #[cfg(not(unix))]
    let raw = {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| format!("failed to read password: {e}"))?;
        line
    };
    Ok(raw.trim_end_matches(&['\r', '\n'][..]).to_owned())
}

fn check_host_key_guardrails(field_path: &[String], allow_privileged: bool) -> Result<(), String> {
    let Some(root_field) = field_path.first().map(String::as_str) else {
        return Ok(());
    };
    if root_field == "unattended_password_hash" {
        return Err(
            "direct mutation of `host.unattended_password_hash` is forbidden; use `prismlink config set-password` instead"
                .into(),
        );
    }
    if PRIVILEGED_HOST_FIELDS.contains(&root_field) && !allow_privileged {
        return Err(format!(
            "`host.{root_field}` is a privileged field; re-run with `--allow-privileged` to confirm"
        ));
    }
    Ok(())
}

fn mutate_and_deserialize<T: serde::de::DeserializeOwned>(
    base: &Value,
    path: &[String],
    raw_value: &str,
    label: &str,
) -> Result<(T, Value), String> {
    let mut val = base.clone();
    let updated_leaf = mutate_json_path(&mut val, path, raw_value)?;
    match serde_json::from_value::<T>(val) {
        Ok(parsed) => Ok((parsed, updated_leaf)),
        Err(first_err) => {
            // If an `Option<String>` field was previously `null`, `parse_typed_value` may have
            // parsed a numeric/boolean-looking string (e.g. `"123456"`) as JSON number/bool.
            // Retry explicitly as a UTF-8 `Value::String` before failing.
            let mut retry_val = base.clone();
            let mut cursor = &mut retry_val;
            for seg in &path[..path.len() - 1] {
                cursor = cursor
                    .get_mut(seg)
                    .ok_or_else(|| format!("unknown config path segment '{seg}'"))?;
            }
            let leaf = path.last().unwrap();
            if let Some(obj) = cursor.as_object_mut()
                && (obj.get(leaf).is_some_and(Value::is_null)
                    || (!obj.contains_key(leaf) && leaf == "relay_key"))
                && !raw_value.trim().eq_ignore_ascii_case("null")
                && !raw_value.trim().eq_ignore_ascii_case("none")
            {
                let as_str = Value::String(raw_value.to_owned());
                obj.insert(leaf.clone(), as_str.clone());
                if let Ok(parsed) = serde_json::from_value::<T>(retry_val) {
                    return Ok((parsed, as_str));
                }
            }
            Err(format!("invalid {label} value: {first_err}"))
        }
    }
}

async fn apply_config_set(
    paths: &ConfigPaths,
    spec: &str,
    raw_value: &str,
    allow_privileged: bool,
) -> Result<(ConfigTarget, Vec<String>, Value, bool), String> {
    let (target, field_path) = split_target_and_path(spec)?;
    if target == ConfigTarget::Host {
        check_host_key_guardrails(&field_path, allow_privileged)?;
        let current = load_host_settings(&paths.host_path)?;
        let base = serde_json::to_value(&current).map_err(|e| e.to_string())?;
        let (parsed, updated_leaf): (PersistedHostSettings, Value) =
            mutate_and_deserialize(&base, &field_path, raw_value, "host")?;
        parsed.validate()?;

        // When a live Host is running and the top-level field is patchable, validate & apply via
        // the live Host FIRST so rejected/conflicting settings never dirty `host.toml`.
        if field_path.len() == 1 && crate::local_host::live_host_session().await.is_some() {
            let mut patch = serde_json::Map::new();
            patch.insert(field_path[0].clone(), updated_leaf.clone());
            let body = serde_json::to_string(&Value::Object(patch)).map_err(|e| e.to_string())?;
            crate::local_host::proxy_admin_http("PATCH", "/admin/api/settings", Some(&body))
                .await?;
            return Ok((target, field_path, updated_leaf, true));
        }

        parsed
            .save_atomic(&paths.host_path)
            .map_err(|e| e.to_string())?;
        return Ok((target, field_path, updated_leaf, false));
    }

    let (target, field_path, new_val) =
        set_config_key_inner(paths, spec, raw_value, allow_privileged)?;
    let mut live_reloaded = false;
    if target == ConfigTarget::Daemon
        && crate::daemon_ipc::call_daemon(DaemonIpcRequest::ReloadConfig)
            .await
            .is_ok()
    {
        live_reloaded = true;
    }
    Ok((target, field_path, new_val, live_reloaded))
}

#[cfg_attr(not(test), allow(dead_code))]
fn set_config_key(
    paths: &ConfigPaths,
    spec: &str,
    raw_value: &str,
) -> Result<(ConfigTarget, Vec<String>, Value), String> {
    set_config_key_inner(paths, spec, raw_value, false)
}

fn set_config_key_inner(
    paths: &ConfigPaths,
    spec: &str,
    raw_value: &str,
    allow_privileged: bool,
) -> Result<(ConfigTarget, Vec<String>, Value), String> {
    let (target, field_path) = split_target_and_path(spec)?;
    match target {
        ConfigTarget::Daemon => {
            let _lock =
                DaemonConfig::lock_for_path(&paths.daemon_path).map_err(|e| e.to_string())?;
            let current =
                DaemonConfig::load_from_path(&paths.daemon_path).map_err(|e| e.to_string())?;
            let base = serde_json::to_value(&current).map_err(|e| e.to_string())?;
            let (parsed, updated_leaf): (DaemonConfig, Value) =
                mutate_and_deserialize(&base, &field_path, raw_value, "daemon")?;
            parsed.validate()?;
            parsed
                .save_to_path(&paths.daemon_path)
                .map_err(|e| e.to_string())?;
            Ok((target, field_path, updated_leaf))
        }
        ConfigTarget::Host => {
            check_host_key_guardrails(&field_path, allow_privileged)?;
            let current = load_host_settings(&paths.host_path)?;
            let base = serde_json::to_value(&current).map_err(|e| e.to_string())?;
            let (parsed, updated_leaf): (PersistedHostSettings, Value) =
                mutate_and_deserialize(&base, &field_path, raw_value, "host")?;
            parsed.validate()?;
            parsed
                .save_atomic(&paths.host_path)
                .map_err(|e| e.to_string())?;
            Ok((target, field_path, updated_leaf))
        }
        ConfigTarget::Client => {
            let current = load_client_settings(&paths.client_path)?;
            let base = serde_json::to_value(&current).map_err(|e| e.to_string())?;
            let (parsed, updated_leaf): (ClientSettings, Value) =
                mutate_and_deserialize(&base, &field_path, raw_value, "client")?;
            parsed
                .save_atomic(&paths.client_path)
                .map_err(|e| e.to_string())?;
            Ok((target, field_path, updated_leaf))
        }
    }
}

fn validate_configs(paths: &ConfigPaths) -> (bool, Value) {
    let mut all_ok = true;
    let mut files = Vec::new();

    // daemon.toml
    match if paths.daemon_path.exists() {
        std::fs::read_to_string(&paths.daemon_path)
            .map_err(|e| e.to_string())
            .and_then(|raw| toml::from_str::<DaemonConfig>(&raw).map_err(|e| e.to_string()))
            .and_then(|cfg| cfg.validate().map(|()| "valid"))
    } else {
        Ok("missing (defaults apply)")
    } {
        Ok(status) => files.push(json!({
            "target": "daemon",
            "path": paths.daemon_path.display().to_string(),
            "ok": true,
            "status": status,
        })),
        Err(err) => {
            all_ok = false;
            files.push(json!({
                "target": "daemon",
                "path": paths.daemon_path.display().to_string(),
                "ok": false,
                "status": "error",
                "error": err,
            }));
        }
    }

    // host.toml
    match if paths.host_path.exists() {
        PersistedHostSettings::load_or_default(&paths.host_path)
            .map_err(|e| e.to_string())
            .and_then(|opt| match opt {
                Some(cfg) => cfg.validate().map(|()| "valid"),
                None => Ok("missing (defaults apply)"),
            })
    } else {
        Ok("missing (defaults apply)")
    } {
        Ok(status) => files.push(json!({
            "target": "host",
            "path": paths.host_path.display().to_string(),
            "ok": true,
            "status": status,
        })),
        Err(err) => {
            all_ok = false;
            files.push(json!({
                "target": "host",
                "path": paths.host_path.display().to_string(),
                "ok": false,
                "status": "error",
                "error": err,
            }));
        }
    }

    // client.toml
    match if paths.client_path.exists() {
        ClientSettings::load_from_path(&paths.client_path)
            .map(|_| "valid")
            .map_err(|e| e.to_string())
    } else {
        Ok("missing (defaults apply)")
    } {
        Ok(status) => files.push(json!({
            "target": "client",
            "path": paths.client_path.display().to_string(),
            "ok": true,
            "status": status,
        })),
        Err(err) => {
            all_ok = false;
            files.push(json!({
                "target": "client",
                "path": paths.client_path.display().to_string(),
                "ok": false,
                "status": "error",
                "error": err,
            }));
        }
    }

    (all_ok, json!({ "ok": all_ok, "files": files }))
}

async fn execute_status(json_mode: bool) -> Result<(), String> {
    let (host_res, daemon_res) = tokio::join!(
        crate::local_host::proxy_admin_http("GET", "/admin/api/overview", None),
        crate::daemon_ipc::call_daemon(DaemonIpcRequest::GetStatus),
    );
    let host_json = match &host_res {
        Ok(ov) => json!({ "running": true, "overview": ov }),
        Err(err) => json!({ "running": false, "error": err }),
    };
    let daemon_json = match &daemon_res {
        Ok(st) => json!({ "running": true, "status": st }),
        Err(err) => json!({ "running": false, "error": err }),
    };
    if json_mode {
        print_json(&json!({
            "version": env!("CARGO_PKG_VERSION"),
            "host": host_json,
            "daemon": daemon_json,
        }))?;
    } else {
        println!("PrismLink v{}", env!("CARGO_PKG_VERSION"));
        match &host_res {
            Ok(ov) => {
                let name = ov["host_name"].as_str().unwrap_or("Host");
                let tcp = ov["tcp_port"].as_u64().unwrap_or(48989);
                let udp = ov["udp_port"].as_u64().unwrap_or(48990);
                let sessions = ov["active_sessions"]
                    .as_array()
                    .map(|a| a.len())
                    .unwrap_or(0);
                println!(
                    "Host:   RUNNING ({name} · TCP {tcp} / UDP {udp} · {sessions} active sessions)"
                );
            }
            Err(_) => println!("Host:   STOPPED"),
        }
        match &daemon_res {
            Ok(st) => {
                let name = st["device_name"].as_str().unwrap_or("Desktop");
                let addr = st["listen_addr"].as_str().unwrap_or("");
                let enabled = st["collaboration_enabled"].as_bool().unwrap_or(false);
                let peers = st["connected_peer_count"].as_u64().unwrap_or(0);
                println!(
                    "Daemon: RUNNING ({name} · {addr} · collab={} · {peers} peers online)",
                    if enabled { "on" } else { "paused" }
                );
            }
            Err(_) => println!("Daemon: STOPPED"),
        }
    }
    Ok(())
}

async fn execute_peers(action: PeersAction, json_mode: bool) -> Result<(), String> {
    match action {
        PeersAction::List => {
            let val = crate::daemon_ipc::call_daemon(DaemonIpcRequest::ListPairedDevices).await?;
            if json_mode {
                print_json(&val)?;
            } else if let Some(rows) = val.as_array() {
                if rows.is_empty() {
                    println!("No paired peers.");
                } else {
                    for row in rows {
                        let rec = &row["record"];
                        let id = rec["device_id"].as_str().unwrap_or("");
                        let alias = rec["custom_alias"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty());
                        let name = alias.or_else(|| rec["display_name"].as_str()).unwrap_or(id);
                        let connected = row["connected"].as_bool().unwrap_or(false);
                        let status = if connected { "ONLINE " } else { "OFFLINE" };
                        let addr = rec["addresses"]
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(|v| v.as_str())
                            .unwrap_or("-");
                        let err = row["last_dial_error"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(|s| format!(" ({s})"))
                            .unwrap_or_default();
                        println!("[{status}] {name}  id={id}  addr={addr}{err}");
                    }
                }
            }
            Ok(())
        }
        PeersAction::Connect {
            addr,
            pin,
            device_id,
        } => {
            let val = crate::daemon_ipc::call_daemon(DaemonIpcRequest::ConnectPeer {
                tcp_addr: addr,
                pairing_pin: pin,
                expected_device_id: device_id,
            })
            .await?;
            if json_mode {
                print_json(&val)?;
            } else {
                println!(
                    "Connected to peer {}",
                    val["device_id"].as_str().unwrap_or("ok")
                );
            }
            Ok(())
        }
        PeersAction::Reconnect => {
            let val = crate::daemon_ipc::call_daemon(DaemonIpcRequest::ReconnectAll).await?;
            if json_mode {
                print_json(&val)?;
            } else {
                println!("Triggered immediate reconnect for all paired peers.");
            }
            Ok(())
        }
        PeersAction::Rename {
            device_id,
            alias,
            clear,
        } => {
            let effective = if clear {
                None
            } else {
                alias.filter(|s| !s.trim().is_empty())
            };
            let val = crate::daemon_ipc::call_daemon(DaemonIpcRequest::RenamePeer {
                device_id: device_id.clone(),
                alias: effective.clone(),
            })
            .await?;
            if json_mode {
                print_json(&val)?;
            } else if let Some(name) = effective {
                println!("Renamed peer {device_id} -> {name}");
            } else {
                println!("Cleared custom alias for peer {device_id}");
            }
            Ok(())
        }
        PeersAction::Revoke { device_id } => {
            let val = crate::daemon_ipc::call_daemon(DaemonIpcRequest::RevokePeer {
                device_id: device_id.clone(),
            })
            .await?;
            if json_mode {
                print_json(&val)?;
            } else {
                println!("Revoked peer {device_id}");
            }
            Ok(())
        }
    }
}

async fn execute_clipboard(action: ClipboardAction, json_mode: bool) -> Result<(), String> {
    match action {
        ClipboardAction::Toggle => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            std::process::Command::new(exe)
                .arg("--clipboard")
                .spawn()
                .map_err(|e| format!("failed to launch clipboard popup: {e}"))?;
            if json_mode {
                print_json(&json!({ "toggled": true }))?;
            }
            Ok(())
        }
        ClipboardAction::List => {
            let val = crate::daemon_ipc::call_daemon(DaemonIpcRequest::PluginAction {
                plugin_id: "core.clipboard".into(),
                action: "list".into(),
                params: json!({}),
            })
            .await?;
            if json_mode {
                print_json(&val)?;
            } else if let Some(items) = val
                .as_array()
                .or_else(|| val.get("items").and_then(|v| v.as_array()))
            {
                if items.is_empty() {
                    println!("Clipboard history is empty.");
                } else {
                    for item in items {
                        let id = item["item_id"].as_str().unwrap_or("");
                        let kind = item["kind"].as_str().unwrap_or("text");
                        let pinned = if item["pinned"].as_bool().unwrap_or(false) {
                            "[PIN] "
                        } else {
                            ""
                        };
                        let preview = item["preview_text"]
                            .as_str()
                            .or_else(|| item["preview"].as_str())
                            .unwrap_or("");
                        println!("{id}  {pinned}({kind})  {preview}");
                    }
                }
            }
            Ok(())
        }
        ClipboardAction::Push { text } => {
            let val = crate::daemon_ipc::call_daemon(DaemonIpcRequest::PluginAction {
                plugin_id: "core.clipboard".into(),
                action: "push_text".into(),
                params: json!({ "text": text, "apply_to_os": true }),
            })
            .await?;
            if json_mode {
                print_json(&val)?;
            } else {
                println!("Pushed text to unified clipboard.");
            }
            Ok(())
        }
        ClipboardAction::Apply { item_id } => {
            let val = crate::daemon_ipc::call_daemon(DaemonIpcRequest::PluginAction {
                plugin_id: "core.clipboard".into(),
                action: "apply_item".into(),
                params: json!({ "item_id": item_id }),
            })
            .await?;
            if json_mode {
                print_json(&val)?;
            } else {
                println!("Applied clipboard item.");
            }
            Ok(())
        }
        ClipboardAction::Clear => {
            let val = crate::daemon_ipc::call_daemon(DaemonIpcRequest::PluginAction {
                plugin_id: "core.clipboard".into(),
                action: "clear_history".into(),
                params: json!({}),
            })
            .await?;
            if json_mode {
                print_json(&val)?;
            } else {
                println!("Cleared unpinned clipboard history.");
            }
            Ok(())
        }
    }
}

async fn execute_adb(action: AdbAction, json_mode: bool) -> Result<(), String> {
    match action {
        AdbAction::Discover { timeout_ms } => {
            let timeout = Duration::from_millis(timeout_ms.clamp(250, 10_000));
            let (pairing, connect) =
                tokio::task::spawn_blocking(move || discover_adb_both_filtered(timeout, false))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
            if json_mode {
                print_json(&json!({ "pairing": pairing, "connect": connect }))?;
            } else {
                println!("Pairing services ({}):", pairing.len());
                for s in &pairing {
                    let addrs: Vec<String> = s.addrs.iter().map(|a| a.to_string()).collect();
                    println!("  {} -> {}", s.instance_name, addrs.join(", "));
                }
                println!("Connect services ({}):", connect.len());
                for s in &connect {
                    let addrs: Vec<String> = s.addrs.iter().map(|a| a.to_string()).collect();
                    println!("  {} -> {}", s.instance_name, addrs.join(", "));
                }
            }
            Ok(())
        }
        AdbAction::Pair { host, port, code } => {
            let addr = crate::daemon_ipc::parse_lan_adb_host_port(&host, port)?;
            let key_path = crate::daemon_ipc::legacy_daemon_data_dir()
                .join("adb_wireless")
                .join("adbkey.pkcs8.pem");
            let kp = AdbRsaKeypair::load_or_create(&key_path).map_err(|e| e.to_string())?;
            let res = pair_wireless_adb(addr, code.trim(), &kp, "prismlink@desktop")
                .await
                .map_err(|e| e.to_string())?;
            if json_mode {
                print_json(&json!({ "peer_device_guid": res.peer_device_guid }))?;
            } else {
                println!("Paired with Android device GUID: {}", res.peer_device_guid);
            }
            Ok(())
        }
        AdbAction::Activate {
            host,
            port,
            token,
            apk_path,
            package,
        } => {
            let addr = crate::daemon_ipc::parse_lan_adb_host_port(&host, port)?;
            let key_path = crate::daemon_ipc::legacy_daemon_data_dir()
                .join("adb_wireless")
                .join("adbkey.pkcs8.pem");
            let kp = AdbRsaKeypair::load_or_create(&key_path).map_err(|e| e.to_string())?;
            let resolved_apk = match apk_path {
                Some(p) if !p.trim().is_empty() => p.trim().to_owned(),
                _ => resolve_prismlink_apk_path_over_adb(addr, &kp)
                    .await
                    .map_err(|e| e.to_string())?,
            };
            let cmd = build_privileged_daemon_launch_cmd(&resolved_apk, &package, token.trim())
                .map_err(|e| e.to_string())?;
            let output = run_wireless_adb_shell(addr, &kp, &cmd)
                .await
                .map_err(|e| e.to_string())?;
            if json_mode {
                print_json(
                    &json!({ "activated": true, "apk_path": resolved_apk, "output": output }),
                )?;
            } else {
                println!("Launched PrismLink privileged daemon on {addr} ({resolved_apk}).");
                if !output.trim().is_empty() {
                    println!("{output}");
                }
            }
            Ok(())
        }
        AdbAction::Usb => {
            let serials = tokio::task::spawn_blocking(detect_external_adb_usb_devices)
                .await
                .map_err(|e| e.to_string())?;
            if json_mode {
                print_json(&json!({ "devices": serials }))?;
            } else if serials.is_empty() {
                println!("No USB ADB devices detected (or external `adb` not installed).");
            } else {
                for s in serials {
                    println!("{s}");
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_init_show_get_set_validate_roundtrip_in_temp_dir() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("prismlink-cli-cfg-{}-{nanos}", std::process::id(),));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = ConfigPaths::in_dir(&dir);

        let init = init_configs(&paths, false).unwrap();
        assert!(paths.daemon_path.exists());
        assert!(paths.host_path.exists());
        assert!(paths.client_path.exists());
        assert!(init["daemon"].as_str().unwrap().starts_with("wrote "));

        // Verify daemon.toml contains helpful comments from render_commented_template.
        let daemon_raw = std::fs::read_to_string(&paths.daemon_path).unwrap();
        assert!(daemon_raw.contains("# PrismLink persistent collaboration daemon"));

        let (ok, report) = validate_configs(&paths);
        assert!(ok, "expected valid configs: {report}");

        // Set & get across all three config targets.
        set_config_key(&paths, "daemon.clipboard_hotkey", "Ctrl+Shift+V").unwrap();
        assert_eq!(
            get_config_key(&paths, "daemon.clipboard_hotkey").unwrap(),
            Value::String("Ctrl+Shift+V".into())
        );

        set_config_key(&paths, "host.tcp_port", "49123").unwrap();
        assert_eq!(
            get_config_key(&paths, "host.tcp_port").unwrap(),
            json!(49123)
        );

        set_config_key(&paths, "client.video.fps", "144").unwrap();
        assert_eq!(
            get_config_key(&paths, "client.video.fps").unwrap(),
            json!(144)
        );

        // Re-validate after mutations.
        let (ok_after, _) = validate_configs(&paths);
        assert!(ok_after);

        // Reject invalid target, unknown field, out-of-range daemon/host values,
        // direct unattended_password_hash writes, and privileged fields without --allow-privileged.
        assert!(set_config_key(&paths, "unknown.key", "1").is_err());
        assert!(set_config_key(&paths, "daemon.nonexistent_field", "1").is_err());
        assert!(set_config_key(&paths, "daemon.clipboard_cache_max_mb", "4").is_err());
        assert!(set_config_key(&paths, "host.unattended_password_hash", "raw").is_err());
        assert!(set_config_key(&paths, "host.global_prep_cmd", "echo hi").is_err());
        assert!(set_config_key_inner(&paths, "host.global_prep_cmd", "echo hi", true).is_ok());
        assert!(set_config_key(&paths, "host.tcp_port", "0").is_err());
        // Numeric-looking string into an `Option<String>` field (`null` or omitted `skip_serializing_if`)
        // must succeed as a UTF-8 string rather than failing as JSON integer.
        set_config_key(&paths, "host.relay_server", "123456").unwrap();
        assert_eq!(
            get_config_key(&paths, "host.relay_server").unwrap(),
            Value::String("123456".into())
        );
        set_config_key(&paths, "host.relay_key", "123456").unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cli_parser_handles_global_json_and_all_subcommands() {
        let parsed = PrismLinkCli::try_parse_from([
            "prismlink",
            "config",
            "get",
            "daemon.listen_port",
            "--json",
        ])
        .unwrap();
        assert!(parsed.json);
        assert!(matches!(
            parsed.command,
            TopCommand::Config {
                action: ConfigAction::Get { .. }
            }
        ));

        let adb = PrismLinkCli::try_parse_from([
            "prismlink",
            "adb",
            "activate",
            "--host",
            "192.168.1.50",
            "--port",
            "37891",
            "--token",
            "deadbeef",
        ])
        .unwrap();
        assert!(matches!(
            adb.command,
            TopCommand::Adb {
                action: AdbAction::Activate { .. }
            }
        ));
    }
}
