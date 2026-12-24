// Copyright 2024. The Tari Project
//
// Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
// following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
// disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
// following disclaimer in the documentation and/or other materials provided with the distribution.
//
// 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
// products derived from this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
// INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Error, anyhow};
use async_trait::async_trait;
use log::{debug, error, info, warn};
use serde::{Deserialize, Serialize};
use tari_shutdown::Shutdown;
use tokio::fs;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::timeout;

use crate::port_allocator::PortAllocator;
use crate::process_adapter::HandleUnhealthyResult;
use crate::tor_control_client::{
    TorControlClient, TorStatus, control_auth_cookie_path, read_authentication_command,
};
use crate::{LOG_TARGET_APP_LOGIC, LOG_TARGET_STATUSES};
use crate::{
    process_adapter::{
        HealthStatus, ProcessAdapter, ProcessInstance, ProcessStartupSpec, StatusMonitor,
    },
    utils::file_utils::convert_to_string,
};

const TOR_CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
/// How long `network-liveness=down` is treated as `Initializing` before it counts as a
/// warning again. `ProcessWatcher` never restarts an `Initializing` process, so without a cap a
/// Tor that is wedged reporting the network as down would never be recovered.
const TOR_OFFLINE_GRACE: Duration = Duration::from_secs(15 * 60);

/// Regenerable Tor directory-cache files that can become stale or corrupted and
/// wedge bootstrapping. Deliberately excludes `state` (entry guards), `lock`,
/// `keys/`, and `pt_state/` so guard persistence survives recovery.
const TOR_CACHE_FILES: &[&str] = &[
    "cached-certs",
    "cached-consensus",
    "cached-microdesc-consensus",
    "cached-microdescs",
    "cached-microdescs.new",
    "cached-descriptors",
    "cached-descriptors.new",
    "cached-extrainfo",
    "cached-extrainfo.new",
    "unverified-consensus",
    "unverified-microdesc-consensus",
];

/// Decodes the HTML character references that can appear in bridge lines copied
/// from an HTML page, e.g. bridges.torproject.org renders `+` in the obfs4 `cert=`
/// value as `&#43;`. Only numeric references and the basic named entities are
/// handled. Anything else is left untouched.
fn decode_html_entities(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('&') {
        output.push_str(&rest[..start]);
        rest = &rest[start..];
        let decoded = rest.find(';').and_then(|end| {
            let entity = &rest[1..end];
            let ch = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => {
                    let code = if let Some(hex) = entity
                        .strip_prefix("#x")
                        .or_else(|| entity.strip_prefix("#X"))
                    {
                        u32::from_str_radix(hex, 16).ok()
                    } else if let Some(dec) = entity.strip_prefix('#') {
                        dec.parse::<u32>().ok()
                    } else {
                        None
                    };
                    code.and_then(char::from_u32)
                }
            };
            ch.map(|c| (c, end))
        });
        match decoded {
            Some((ch, end)) => {
                output.push(ch);
                rest = &rest[end + 1..];
            }
            None => {
                output.push('&');
                rest = &rest[1..];
            }
        }
    }
    output.push_str(rest);
    output
}

/// Normalises a bridge line: decodes HTML character references and trims
/// surrounding whitespace. Used for bridges saved by the user, the bundle's defaults,
/// and bridges already stored in `tor_config.json` by older versions.
pub(crate) fn normalize_bridge_line(line: &str) -> String {
    decode_html_entities(line).trim().to_string()
}

fn normalize_bridges(bridges: Vec<String>) -> Vec<String> {
    bridges
        .iter()
        .map(|bridge| normalize_bridge_line(bridge))
        .filter(|bridge| !bridge.is_empty())
        .collect()
}

/// Only the `bridges` object is read; the file's `pluggableTransports` exec lines are ignored.
#[derive(Deserialize)]
struct PtConfig {
    bridges: std::collections::BTreeMap<String, Vec<String>>,
}

/// The built-in bridge lines of one type, read from the pt_config.json `bridges` key of the same
/// name. `Custom` has no built-in lines.
fn parse_default_bridges(pt_config: &[u8], bridge_type: BridgeType) -> Result<Vec<String>, Error> {
    let mut config: PtConfig = serde_json::from_slice(pt_config)?;
    let key = match bridge_type {
        BridgeType::Obfs4 => "obfs4",
        BridgeType::Snowflake => "snowflake",
        BridgeType::Meek => "meek",
        BridgeType::Custom => return Ok(Vec::new()),
    };
    Ok(normalize_bridges(
        config.bridges.remove(key).unwrap_or_default(),
    ))
}

/// Built-in bridge lines from the Tor bundle's pt_config.json, used only after the file matches
/// its pinned SHA-256. A missing, modified or unreadable file yields no default bridges.
fn load_default_bridges(tor_binary_path: &Path, bridge_type: BridgeType) -> Vec<String> {
    let bridges = crate::executable_integrity::load_pinned_tor_file(
        tor_binary_path,
        crate::executable_integrity::TOR_PT_CONFIG,
    )
    .map_err(Error::from)
    .and_then(|bytes| parse_default_bridges(&bytes, bridge_type));
    match bridges {
        Ok(bridges) => bridges,
        Err(error) => {
            warn!(target: LOG_TARGET_APP_LOGIC, "Not using default Tor bridges, pt_config.json is unavailable or failed verification: {error}");
            Vec::new()
        }
    }
}

/// Checks user-supplied bridge lines: at least one, and each starting with a transport lyrebird
/// provides or with the `IP:PORT` / `[IPv6]:PORT` address of a vanilla bridge.
fn validate_custom_bridges(bridges: &[String]) -> Result<(), Error> {
    if bridges.is_empty() {
        return Err(anyhow!("Custom Tor bridges need at least one bridge line"));
    }
    for line in bridges {
        let token = line.split_whitespace().next().unwrap_or_default();
        let known_transport = matches!(token, "obfs4" | "snowflake" | "webtunnel" | "meek_lite");
        if !known_transport && token.parse::<SocketAddr>().is_err() {
            return Err(anyhow!("Invalid Tor bridge line: {line}"));
        }
    }
    Ok(())
}

pub(crate) struct TorAdapter {
    socks_port: u16,
    config_file: Option<PathBuf>,
    config: TorConfig,
    active_control_port: AtomicU16,
    cookie_path: std::sync::RwLock<Option<PathBuf>>,
    status_broadcast: watch::Sender<TorStatus>,
}

fn remove_file_if_exists(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

async fn remove_file_if_exists_async(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn prepare_tor_working_dir(data_dir: &Path) -> Result<PathBuf, Error> {
    let working_dir: PathBuf = data_dir.join("tor-data");
    std::fs::create_dir_all(&working_dir)?;
    // Preserve Tor's persistent state (entry guards, consensus, microdescriptors,
    // and pluggable-transport state) across launches, removing only any leftover
    // control auth cookie so callers wait for the new process's fresh cookie.
    let cookie_path = control_auth_cookie_path(data_dir);
    remove_file_if_exists(&cookie_path)?;
    Ok(working_dir)
}

fn classify_tor_health(status: TorStatus, offline_for: Duration) -> HealthStatus {
    if status.network_liveness {
        if status.is_bootstrapped {
            HealthStatus::Healthy
        } else {
            warn!(target: LOG_TARGET_STATUSES, "Tor Healthcheck status: {status:?}");
            HealthStatus::Warning
        }
    } else {
        // Tor is alive and answering its control port, but reports the host
        // network as down (`network-liveness=down`). Return `Initializing` so
        // `ProcessWatcher` waits for connectivity without restarting Tor in a
        // loop while `status_broadcast` still reports the live `TorStatus`.
        debug!(
            target: LOG_TARGET_STATUSES,
            "Tor network liveness is down; waiting for connectivity without restarting: {status:?}"
        );
        if offline_for < TOR_OFFLINE_GRACE {
            HealthStatus::Initializing
        } else {
            warn!(target: LOG_TARGET_STATUSES, "Tor network liveness down for {offline_for:?}: {status:?}");
            HealthStatus::Warning
        }
    }
}

impl TorAdapter {
    pub fn new(status_broadcast: watch::Sender<TorStatus>) -> Self {
        let port = PortAllocator::new().assign_port_with_fallback();
        let config = TorConfig::default();
        let initial_control_port = config.control_port;

        Self {
            socks_port: port,
            config_file: None,
            config,
            active_control_port: AtomicU16::new(initial_control_port),
            cookie_path: std::sync::RwLock::new(None),
            status_broadcast,
        }
    }

    pub async fn load_or_create_config(
        &mut self,
        config_path: PathBuf,
    ) -> Result<(), anyhow::Error> {
        let file: PathBuf = config_path.join("tor_config.json");
        self.config_file = Some(file.clone());

        if file.exists() {
            debug!(target: LOG_TARGET_APP_LOGIC, "Loading tor config from file: {file:?}");
            let config = tokio::fs::read_to_string(&file).await?;
            self.apply_loaded_config(config);
        } else {
            info!(target: LOG_TARGET_APP_LOGIC, "App config does not exist or is corrupt. Creating new one");
        }

        self.update_config_file().await?;
        Ok(())
    }

    fn apply_loaded_config(&mut self, config: String) {
        let mut conf = serde_json::from_str::<TorConfig>(&config).unwrap_or_default();
        if conf.version < 1 {
            conf.control_port = 0;
            conf.version = 1;
        }
        // Older versions saved fetched bridges with HTML entities still in them
        // (`&#43;` instead of `+`), which Tor cannot use. Repair them on load;
        // load_or_create_config writes the repaired config back to disk.
        conf.bridges = normalize_bridges(conf.bridges);
        // Before version 2 there was no bridge type: saved lines were the user's own bridges,
        // and an empty list meant the bundle's defaults.
        if conf.version < 2 {
            conf.bridge_type = if conf.bridges.is_empty() {
                BridgeType::Obfs4
            } else {
                BridgeType::Custom
            };
            conf.version = 2;
        }

        self.active_control_port
            .store(conf.control_port, Ordering::Relaxed);
        self.config = conf;
    }

    async fn update_config_file(&mut self) -> Result<(), anyhow::Error> {
        let file = self
            .config_file
            .clone()
            .ok_or_else(|| anyhow!("Tor config file not set"))?;

        let config = serde_json::to_string(&self.config)?;
        debug!(target: LOG_TARGET_APP_LOGIC, "Updating tor config file: {:?} {:?}", file, self.config.clone());
        tokio::fs::write(file, config).await?;

        Ok(())
    }

    pub fn get_tor_config(&self) -> TorConfig {
        self.config.clone()
    }

    pub async fn set_tor_config(&mut self, mut config: TorConfig) -> Result<TorConfig, Error> {
        config.bridges = normalize_bridges(config.bridges);
        if config.use_bridges && config.bridge_type == BridgeType::Custom {
            validate_custom_bridges(&config.bridges)?;
        }
        self.active_control_port
            .store(config.control_port, Ordering::Relaxed);
        self.config = config.clone();

        self.update_config_file().await?;
        Ok(config)
    }

    pub async fn get_entry_guards(&self) -> Result<Vec<String>, Error> {
        let control_port = self.active_control_port.load(Ordering::Relaxed);
        if control_port == 0 {
            return Err(anyhow!("Tor control port is not initialized"));
        }
        let cookie_path = self
            .cookie_path
            .read()
            .map_err(|_| anyhow!("Tor cookie path lock poisoned"))?
            .clone()
            .ok_or_else(|| anyhow!("Tor cookie path is not initialized"))?;
        let control_port_address = format!("127.0.0.1:{control_port}");

        timeout(TOR_CONTROL_TIMEOUT, async move {
            let auth_command = read_authentication_command(&cookie_path).await?;
            let stream = TcpStream::connect(&control_port_address).await?;
            let mut reader = BufReader::new(stream);

            reader.get_mut().write_all(auth_command.as_bytes()).await?;
            let mut response = String::new();
            reader.read_line(&mut response).await?;
            if response != "250 OK\r\n" {
                error!(target: LOG_TARGET_APP_LOGIC, "Tor AUTHENTICATE failed for: {control_port_address:?}");
                return Err(Error::msg("Authentication failed"));
            }

            // GETINFO entry-guards
            let getinfo_command = "GETINFO entry-guards\r\n";
            reader
                .get_mut()
                .write_all(getinfo_command.as_bytes())
                .await?;
            response.clear();
            reader.read_line(&mut response).await?;

            if response.starts_with("250+entry-guards=") || response.starts_with("250-entry-guards=") {
                let mut entry_guards: Vec<String> = vec![];
                loop {
                    response.clear();
                    let bytes_read = reader.read_line(&mut response).await?;
                    if bytes_read == 0 || response.trim() == "." {
                        break;
                    }
                    if response.starts_with("250 OK") {
                        break;
                    }
                    entry_guards.push(response.trim().to_string());
                }

                Ok(entry_guards)
            } else {
                error!(target: LOG_TARGET_APP_LOGIC, "Tor GETINFO entry-guards failed");
                Err(Error::msg("Failed to get entry guards"))
            }
        })
        .await
        .map_err(|_| anyhow!("Timed out reading Tor entry guards"))?
    }
}

impl ProcessAdapter for TorAdapter {
    type StatusMonitor = TorStatusMonitor;
    type ProcessInstance = ProcessInstance;

    #[allow(clippy::too_many_lines)]
    fn spawn_inner(
        &self,
        data_dir: PathBuf,
        _config_dir: PathBuf,
        log_dir: PathBuf,
        binary_version_path: PathBuf,
        _is_first_start: bool,
    ) -> Result<(ProcessInstance, Self::StatusMonitor), Error> {
        let inner_shutdown = Shutdown::new();

        info!(target: LOG_TARGET_APP_LOGIC, "Starting tor");
        let data_dir = std::path::absolute(data_dir)?;
        let working_dir = prepare_tor_working_dir(&data_dir)?;
        let cookie_path = control_auth_cookie_path(&data_dir);
        *self
            .cookie_path
            .write()
            .map_err(|_| anyhow!("Tor cookie path lock poisoned"))? = Some(cookie_path.clone());

        let working_dir_string = convert_to_string(working_dir)?;
        let log_dir_string = convert_to_string(log_dir.join("tor.log"))?;
        let torrc_string = convert_to_string(data_dir.join("torrc"))?;
        let lyrebird_path = lyrebird_exec_path(&binary_version_path, &data_dir);
        let mut control_port = self.config.control_port;
        if control_port == 0 {
            control_port = PortAllocator::new().assign_port_with_fallback();
        }
        self.active_control_port
            .store(control_port, Ordering::Relaxed);

        let mut args: Vec<String> = vec![
            "-f".to_string(),
            torrc_string,
            "--allow-missing-torrc".to_string(),
            "--ignore-missing-torrc".to_string(),
            "--clientonly".to_string(),
            "1".to_string(),
            "--socksport".to_string(),
            self.socks_port.to_string(),
            "--controlport".to_string(),
            format!("127.0.0.1:{}", control_port),
            "--CookieAuthentication".to_string(),
            "1".to_string(),
            "--CookieAuthFile".to_string(),
            convert_to_string(cookie_path)?,
            "--clientuseipv6".to_string(),
            "1".to_string(),
            "--DataDirectory".to_string(),
            working_dir_string,
            "--Log".to_string(),
            format!("notice file {}", log_dir_string),
        ];

        let envs = get_libevent_envs(&binary_version_path);

        if self.config.use_bridges {
            // Used by tor bridges
            args.push("--ClientTransportPlugin".to_string());
            // Every transport the bundled lyrebird provides. Built here rather than taken from
            // pt_config.json, which sits in a user-writable directory and would otherwise decide
            // which binary Tor executes.
            args.push(format!(
                "obfs4,snowflake,webtunnel,meek_lite exec {} managed",
                convert_to_string(lyrebird_path)?
            ));
            let bridges = match self.config.bridge_type {
                BridgeType::Custom => self.config.bridges.clone(),
                built_in => load_default_bridges(&binary_version_path, built_in),
            };
            for bridge in bridges {
                args.push("--Bridge".to_string());
                args.push(bridge);
            }

            args.push("--UseBridges".to_string());
            args.push("1".to_string());
        }

        Ok((
            ProcessInstance {
                shutdown: inner_shutdown,
                handle: None,
                startup_spec: ProcessStartupSpec {
                    file_path: binary_version_path,
                    envs,
                    args,
                    data_dir: data_dir.clone(),
                    pid_file_name: self.pid_file_name().to_string(),
                    name: self.name().to_string(),
                    output_sink: None,
                },
            },
            TorStatusMonitor {
                control_port,
                status_broadcast: self.status_broadcast.clone(),
                base_path: data_dir,
                offline_since: Arc::default(),
            },
        ))
    }

    fn name(&self) -> &str {
        "tor"
    }

    fn pid_file_name(&self) -> &str {
        "tor_pid"
    }
}

#[derive(Clone)]
pub(crate) struct TorStatusMonitor {
    pub control_port: u16,
    status_broadcast: watch::Sender<TorStatus>,
    base_path: PathBuf,
    offline_since: Arc<std::sync::Mutex<Option<Instant>>>,
}

impl TorStatusMonitor {
    pub fn cookie_path(&self) -> PathBuf {
        control_auth_cookie_path(&self.base_path)
    }
}

#[async_trait]
impl StatusMonitor for TorStatusMonitor {
    async fn check_health(&self, _uptime: Duration, timeout_duration: Duration) -> HealthStatus {
        let client = TorControlClient::new(self.control_port, self.cookie_path());
        match timeout(timeout_duration, client.get_info()).await {
            Ok(Ok(status)) => {
                let _res = self.status_broadcast.send(status);
                let offline_for = match self.offline_since.lock() {
                    Ok(mut since) if !status.network_liveness => {
                        since.get_or_insert_with(Instant::now).elapsed()
                    }
                    Ok(mut since) => {
                        *since = None;
                        Duration::ZERO
                    }
                    Err(_) => Duration::ZERO,
                };
                classify_tor_health(status, offline_for)
            }
            Ok(Err(e)) => {
                warn!(target: LOG_TARGET_STATUSES, "Failed to get Tor Healthcheck status: {e}");
                HealthStatus::Unhealthy
            }
            Err(_) => {
                warn!(target: LOG_TARGET_STATUSES, "Tor Healthcheck timeout");
                HealthStatus::Unhealthy
            }
        }
    }

    async fn handle_unhealthy(
        &self,
        duration_since_last_healthy_status: Duration,
    ) -> Result<HandleUnhealthyResult, anyhow::Error> {
        let working_dir = self.base_path.join("tor-data");
        fs::create_dir_all(&working_dir).await?;
        remove_file_if_exists_async(&self.cookie_path()).await?;

        let last_status = *self.status_broadcast.borrow();
        let clear_caches =
            duration_since_last_healthy_status > Duration::ZERO || !last_status.is_bootstrapped;
        if clear_caches {
            info!(
                target: LOG_TARGET_APP_LOGIC,
                "Clearing regenerable Tor directory cache files for recovery while preserving persistent state"
            );
            for file in TOR_CACHE_FILES {
                remove_file_if_exists_async(&working_dir.join(file)).await?;
            }
        } else {
            info!(
                target: LOG_TARGET_APP_LOGIC,
                "Cleared Tor control auth cookie for recovery while preserving persistent state and caches"
            );
        }

        let _res = self.status_broadcast.send(TorStatus::default());
        // The watcher reuses this monitor after the restart: give the new process a fresh grace
        // period, so a long offline spell costs one restart per TOR_OFFLINE_GRACE, not one every poll.
        if let Ok(mut since) = self.offline_since.lock() {
            *since = None;
        }

        Ok(HandleUnhealthyResult::Continue)
    }
}

/// Which bridges Tor uses: one of the bundle's built-in sets, or the user's own lines.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BridgeType {
    #[default]
    Obfs4,
    Snowflake,
    Meek,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorConfig {
    #[serde(default)]
    version: u16,
    control_port: u16,
    use_bridges: bool,
    /// Custom bridge lines. Kept while a built-in type is selected.
    bridges: Vec<String>,
    #[serde(default)]
    bridge_type: BridgeType,
}

impl Default for TorConfig {
    fn default() -> Self {
        // let port = network_utils::get_free_port().unwrap_or(9061);
        TorConfig {
            version: 2,
            control_port: 0,
            use_bridges: false,
            bridges: Vec::new(),
            bridge_type: BridgeType::Obfs4,
        }
    }
}

/// Path to lyrebird, as given to Tor's `ClientTransportPlugin` option.
///
/// Tor splits that option on whitespace and has no quoting for it. On Windows the path is therefore
/// made relative to Tor's working directory, which leaves out the user name. A relative path
/// starts with `.` or `..`, so that Windows looks for it in that one place and not in other folders.
/// The absolute path is kept when no such path without whitespace exists.
fn lyrebird_exec_path(tor_path: &Path, working_dir: &Path) -> PathBuf {
    let pt_dir = tor_path.with_file_name("pluggable_transports");
    if cfg!(target_os = "windows") {
        let path = pt_dir.join("lyrebird.exe");
        dotted_relative_path(&path, working_dir).unwrap_or(path)
    } else {
        pt_dir.join("lyrebird")
    }
}

/// `path` relative to `base`, starting with `.` or `..`. `None` if they have nothing in common or
/// if whitespace would remain.
fn dotted_relative_path(path: &Path, base: &Path) -> Option<PathBuf> {
    let common = path
        .components()
        .zip(base.components())
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        return None;
    }
    let up = base.components().count() - common;
    let relative: PathBuf = std::iter::once(Component::CurDir)
        .filter(|_| up == 0)
        .chain(std::iter::repeat_n(Component::ParentDir, up))
        .chain(path.components().skip(common))
        .collect();
    let has_whitespace = relative.to_str()?.contains(char::is_whitespace);
    (!has_whitespace).then_some(relative)
}

#[cfg(target_os = "linux")]
fn get_libevent_envs(_binary_version_path: &std::path::Path) -> Option<HashMap<String, String>> {
    use crate::LOG_TARGET_APP_LOGIC;

    let mut tor_bundle_path = _binary_version_path.to_path_buf();
    tor_bundle_path.pop();
    let mut envs = HashMap::new();
    envs.insert(
        "LD_PRELOAD".to_string(),
        format!("{}/libevent-2.1.so.7", tor_bundle_path.display()),
    );
    log::warn!(target: LOG_TARGET_APP_LOGIC, "Using LD_PRELOAD for libevent-2.1.so.7.");
    Some(envs)
}

#[cfg(not(target_os = "linux"))]
fn get_libevent_envs(_binary_version_path: &std::path::Path) -> Option<HashMap<String, String>> {
    // For non-Linux, return None
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    #[cfg(target_os = "windows")]
    fn client_transport_plugin_path_is_relative_on_windows() {
        let temp = tempfile::tempdir().expect("tempdir");
        // Same layout as the app: the binaries are inside the data directory.
        let data_dir = temp.path().join("John  Smith").join("app");
        let tor_dir = data_dir.join("binaries").join("tor");
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.config.use_bridges = true;
        let (process, _) = adapter
            // Distinct config and log dirs: the path must be relative to data_dir, Tor's cwd.
            .spawn_inner(
                data_dir,
                temp.path().join("config"),
                temp.path().join("logs"),
                tor_dir.join("tor.exe"),
                false,
            )
            .expect("spawn_inner");
        assert!(process.startup_spec.args.windows(2).any(|pair| {
            pair[0] == "--ClientTransportPlugin"
                && pair[1] == r"obfs4 exec .\binaries\tor\pluggable_transports\lyrebird.exe managed"
        }));
    }

    #[test]
    fn dotted_relative_path_only_returns_safe_paths() {
        let root = Path::new("/John  Smith");
        let relative = |path: &str, base: &str| {
            dotted_relative_path(&root.join(path), &root.join(base))
                .map(|p| p.to_str().expect("utf-8").replace('\\', "/"))
        };
        assert_eq!(relative("app/bin/tor", "app").as_deref(), Some("./bin/tor"));
        assert_eq!(
            relative("bin/tor", "app/data").as_deref(),
            Some("../../bin/tor")
        );
        // Whitespace left in the relative part.
        assert_eq!(relative("app/my bin/tor", "app"), None);
        // Nothing in common.
        assert_eq!(
            dotted_relative_path(Path::new("a/tor"), Path::new("b/data")),
            None
        );
    }

    #[test]
    fn test_spawn_args_require_cookie_authentication_under_tor_data() {
        let temp = tempfile::tempdir().expect("test setup succeeds");
        let (tx, _rx) = watch::channel(TorStatus::default());
        let adapter = TorAdapter::new(tx);
        let (process, _) = adapter
            .spawn_inner(
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                temp.path().join("tor"),
                false,
            )
            .expect("test setup succeeds");
        let args = &process.startup_spec.args;
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--CookieAuthentication", "1"])
        );
        let expected = temp.path().join("tor-data/control_auth_cookie");
        assert!(args.windows(2).any(|pair| pair[0] == "--CookieAuthFile"
            && pair[1] == expected.to_str().expect("test setup succeeds")));
        assert!(!args.iter().any(|arg| arg == "--HashedControlPassword"));
    }

    #[test]
    fn prepare_tor_working_dir_preserves_persistent_state_and_removes_stale_cookie() {
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_dir = temp.path().join("tor-data");
        let pt_dir = tor_dir.join("pt_state");
        std::fs::create_dir_all(&pt_dir).expect("create tor-data");
        let state_file = tor_dir.join("state");
        let consensus_file = tor_dir.join("cached-microdesc-consensus");
        let pt_file = pt_dir.join("lyrebird_state");
        let stale_cookie = tor_dir.join("control_auth_cookie");
        std::fs::write(&state_file, b"EntryGuard guard1").expect("write state");
        std::fs::write(&consensus_file, b"consensus").expect("write consensus");
        std::fs::write(&pt_file, b"pt").expect("write pt_state");
        std::fs::write(&stale_cookie, [0x11; 32]).expect("write stale cookie");

        let working_dir = prepare_tor_working_dir(temp.path()).expect("prepare_tor_working_dir");
        assert!(working_dir.is_dir(), "tor-data must exist after prepare");
        assert!(
            state_file.exists(),
            "Tor state (entry guards) must survive across launches"
        );
        assert!(
            consensus_file.exists(),
            "cached consensus must survive across launches"
        );
        assert!(
            pt_file.exists(),
            "pluggable transport state must survive across launches"
        );
        assert!(
            !stale_cookie.exists(),
            "stale control_auth_cookie must be removed before spawning Tor"
        );
    }

    #[cfg(unix)]
    #[test]
    fn prepare_tor_working_dir_fails_if_stale_cookie_cannot_be_removed() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let tor_dir = temp.path().join("tor-data");
        std::fs::create_dir_all(&tor_dir).expect("create tor-data");
        let stale_cookie = tor_dir.join("control_auth_cookie");
        std::fs::write(&stale_cookie, [0x22; 32]).expect("write stale cookie");
        std::fs::set_permissions(&tor_dir, std::fs::Permissions::from_mode(0o555))
            .expect("make tor-data read-only");

        let result = prepare_tor_working_dir(temp.path());
        std::fs::set_permissions(&tor_dir, std::fs::Permissions::from_mode(0o755))
            .expect("restore tor-data permissions");
        assert!(
            result.is_err(),
            "Tor must not start when a stale control cookie cannot be removed"
        );
    }

    #[test]
    fn classify_tor_health_does_not_mark_offline_as_warning() {
        assert_eq!(
            classify_tor_health(
                TorStatus {
                    bootstrap_phase: 100,
                    is_bootstrapped: true,
                    network_liveness: true,
                    circuit_ok: true,
                },
                Duration::ZERO
            ),
            HealthStatus::Healthy
        );
        assert_eq!(
            classify_tor_health(
                TorStatus {
                    bootstrap_phase: 100,
                    is_bootstrapped: true,
                    network_liveness: false,
                    circuit_ok: false,
                },
                Duration::ZERO
            ),
            HealthStatus::Initializing
        );
        assert_eq!(
            classify_tor_health(
                TorStatus {
                    bootstrap_phase: 25,
                    is_bootstrapped: false,
                    network_liveness: false,
                    circuit_ok: false,
                },
                Duration::ZERO
            ),
            HealthStatus::Initializing
        );
        assert_eq!(
            classify_tor_health(
                TorStatus {
                    bootstrap_phase: 50,
                    is_bootstrapped: false,
                    network_liveness: true,
                    circuit_ok: false,
                },
                Duration::ZERO
            ),
            HealthStatus::Warning
        );
        // Offline past the grace period counts as a warning again, so a wedged Tor recovers.
        assert_eq!(
            classify_tor_health(
                TorStatus {
                    bootstrap_phase: 100,
                    is_bootstrapped: true,
                    network_liveness: false,
                    circuit_ok: false,
                },
                TOR_OFFLINE_GRACE
            ),
            HealthStatus::Warning
        );
    }

    async fn serve_mock_tor_status_replies(
        listener: TcpListener,
        polls: usize,
        network_liveness: &'static str,
    ) {
        let liveness_reply = format!("250-network-liveness={network_liveness}\r\n250 OK\r\n");
        for _ in 0..polls {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            for reply in [
                "250 OK\r\n",
                "250-status/bootstrap-phase=NOTICE BOOTSTRAP PROGRESS=100 TAG=done SUMMARY=\"Done\"\r\n250 OK\r\n",
                "250-status/circuit-established=0\r\n250 OK\r\n",
                liveness_reply.as_str(),
            ] {
                line.clear();
                reader.read_line(&mut line).await.expect("read command");
                reader
                    .get_mut()
                    .write_all(reply.as_bytes())
                    .await
                    .expect("write reply");
            }
        }
    }

    #[tokio::test]
    async fn offline_network_liveness_does_not_trigger_watcher_restart_or_wipe_state() {
        use crate::process_adapter::ProcessInstanceTrait;
        use crate::process_watcher::{ProcessWatcherStats, do_health_check};
        use crate::testing::mocks::process_mocks::MockProcessInstance;
        use tokio::time::Instant;
        use tokio_util::task::TaskTracker;

        let temp = tempfile::tempdir().expect("tempdir");
        let tor_dir = temp.path().join("tor-data");
        std::fs::create_dir_all(&tor_dir).expect("create tor-data");
        let state_file = tor_dir.join("state");
        std::fs::write(&state_file, b"EntryGuard guard1").expect("write state");
        let cookie_path = control_auth_cookie_path(temp.path());
        std::fs::write(&cookie_path, [0xab; 32]).expect("write cookie");

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let polls = 15usize;
        let server = tokio::spawn(serve_mock_tor_status_replies(listener, polls, "down"));

        let (tx, rx) = watch::channel(TorStatus::default());
        let monitor = TorStatusMonitor {
            control_port: port,
            status_broadcast: tx,
            base_path: temp.path().to_path_buf(),
            offline_since: Arc::default(),
        };
        let mut child = MockProcessInstance::new();
        let tracker = TaskTracker::new();
        child.start(tracker.clone()).await.expect("start mock");

        let global_shutdown = Shutdown::new();
        let inner_shutdown = Shutdown::new();
        let mut uptime = Instant::now();
        let mut duration_since_last_healthy = Duration::ZERO;
        let mut warning_count = 0u32;
        let mut stats = ProcessWatcherStats::default();

        for _ in 0..polls {
            let res = do_health_check(
                &mut child,
                monitor.clone(),
                "tor".to_string(),
                &mut uptime,
                &mut duration_since_last_healthy,
                Instant::now(),
                Duration::ZERO,
                Duration::from_secs(5),
                global_shutdown.to_signal(),
                tracker.clone(),
                inner_shutdown.to_signal(),
                &mut warning_count,
                &[],
                &mut stats,
            )
            .await
            .expect("do_health_check");
            assert!(res.is_none());
        }

        server.await.expect("server join");
        assert_eq!(stats.num_restarts, 0, "offline polls must not restart Tor");
        assert_eq!(
            stats.num_warnings, 0,
            "offline polls must not accumulate warnings"
        );
        assert_eq!(warning_count, 0);
        assert!(
            state_file.exists(),
            "Tor state must remain intact while offline"
        );
        let latest = *rx.borrow();
        assert!(latest.is_bootstrapped);
        assert!(!latest.network_liveness);
    }

    #[tokio::test]
    async fn handle_unhealthy_preserves_guards_and_only_clears_caches_when_needed() {
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_dir = temp.path().join("tor-data");
        let keys_dir = tor_dir.join("keys");
        let pt_dir = tor_dir.join("pt_state");
        std::fs::create_dir_all(&keys_dir).expect("create keys dir");
        std::fs::create_dir_all(&pt_dir).expect("create pt_state dir");

        let state_file = tor_dir.join("state");
        let lock_file = tor_dir.join("lock");
        let key_file = keys_dir.join("secret_key");
        let pt_file = pt_dir.join("lyrebird_state");
        let cookie_file = tor_dir.join("control_auth_cookie");
        let consensus_file = tor_dir.join("cached-microdesc-consensus");
        let microdescs_file = tor_dir.join("cached-microdescs");
        let certs_file = tor_dir.join("cached-certs");

        std::fs::write(&state_file, b"EntryGuard guard1").expect("write state");
        std::fs::write(&lock_file, b"").expect("write lock");
        std::fs::write(&key_file, b"key").expect("write key");
        std::fs::write(&pt_file, b"pt").expect("write pt");
        std::fs::write(&cookie_file, [0xaa; 32]).expect("write cookie");
        std::fs::write(&consensus_file, b"consensus").expect("write consensus");
        std::fs::write(&microdescs_file, b"microdescs").expect("write microdescs");
        std::fs::write(&certs_file, b"certs").expect("write certs");

        let (tx, rx) = watch::channel(TorStatus {
            bootstrap_phase: 100,
            is_bootstrapped: true,
            network_liveness: true,
            circuit_ok: true,
        });
        let monitor = TorStatusMonitor {
            control_port: 0,
            status_broadcast: tx,
            base_path: temp.path().to_path_buf(),
            offline_since: Arc::default(),
        };

        // First recovery after being bootstrapped keeps caches and guards, clearing only the cookie.
        let first = monitor
            .handle_unhealthy(Duration::ZERO)
            .await
            .expect("first handle_unhealthy");
        assert_eq!(first, HandleUnhealthyResult::Continue);
        assert!(!cookie_file.exists(), "stale cookie must be removed");
        assert!(state_file.exists(), "entry guards must be preserved");
        assert!(
            consensus_file.exists(),
            "first recovery should keep valid consensus cache"
        );
        assert!(
            microdescs_file.exists(),
            "first recovery should keep microdesc cache"
        );
        assert!(
            !rx.borrow().is_bootstrapped,
            "status should reset while restarting"
        );

        // Second recovery clears regenerable directory caches while still keeping guards and keys.
        std::fs::write(&cookie_file, [0xbb; 32]).expect("rewrite cookie");
        let second = monitor
            .handle_unhealthy(Duration::from_secs(10))
            .await
            .expect("second handle_unhealthy");
        assert_eq!(second, HandleUnhealthyResult::Continue);
        assert!(!cookie_file.exists(), "stale cookie must be removed");
        assert!(
            !consensus_file.exists(),
            "consensus cache should be cleared on repeated recovery"
        );
        assert!(
            !microdescs_file.exists(),
            "microdesc cache should be cleared on repeated recovery"
        );
        assert!(
            !certs_file.exists(),
            "certs cache should be cleared on repeated recovery"
        );
        assert!(
            state_file.exists(),
            "entry guards must survive repeated recovery"
        );
        assert!(lock_file.exists(), "Tor lock file must not be removed");
        assert!(key_file.exists(), "keys directory must survive recovery");
        assert!(pt_file.exists(), "pt_state directory must survive recovery");
    }

    #[tokio::test]
    async fn handle_unhealthy_succeeds_when_tor_data_dir_is_missing() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (tx, _rx) = watch::channel(TorStatus::default());
        let monitor = TorStatusMonitor {
            control_port: 0,
            status_broadcast: tx,
            base_path: temp.path().to_path_buf(),
            offline_since: Arc::default(),
        };

        let result = monitor
            .handle_unhealthy(Duration::ZERO)
            .await
            .expect("handle_unhealthy when tor-data missing");
        assert_eq!(result, HandleUnhealthyResult::Continue);
        assert!(temp.path().join("tor-data").is_dir());
    }

    #[tokio::test]
    async fn get_entry_guards_uses_allocated_active_control_port_and_crlf() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.expect("read auth");
            assert_eq!(line, format!("AUTHENTICATE {}\r\n", "ab".repeat(32)));
            reader
                .get_mut()
                .write_all(b"250 OK\r\n")
                .await
                .expect("write auth ok");

            line.clear();
            reader.read_line(&mut line).await.expect("read getinfo");
            assert_eq!(line, "GETINFO entry-guards\r\n");
            reader
                .get_mut()
                .write_all(b"250+entry-guards=\r\n$AAA~guard1 up\r\n.\r\n250 OK\r\n")
                .await
                .expect("write guards");
        });

        let (tx, _rx) = watch::channel(TorStatus::default());
        let adapter = TorAdapter::new(tx);
        adapter.active_control_port.store(port, Ordering::Relaxed);
        let temp = tempfile::tempdir().expect("test setup succeeds");
        let cookie_path = temp.path().join("cookie");
        std::fs::write(&cookie_path, [0xab; 32]).expect("test setup succeeds");
        *adapter.cookie_path.write().expect("test setup succeeds") = Some(cookie_path);

        let guards = adapter.get_entry_guards().await.expect("entry guards");
        assert_eq!(guards, vec!["$AAA~guard1 up".to_string()]);
        server.await.expect("server join");
    }

    #[tokio::test]
    async fn get_entry_guards_rejects_failed_or_malformed_authentication() {
        let temp = tempfile::tempdir().expect("tempdir");
        let cookie_path = temp.path().join("cookie");
        std::fs::write(&cookie_path, [0xab; 32]).expect("write cookie");
        for reply in ["515 Authentication failed\r\n", "250 OK unexpected\r\n", ""] {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let (tx, _rx) = watch::channel(TorStatus::default());
            let adapter = TorAdapter::new(tx);
            adapter.active_control_port.store(
                listener.local_addr().expect("addr").port(),
                Ordering::Relaxed,
            );
            *adapter.cookie_path.write().expect("cookie lock") = Some(cookie_path.clone());
            let (result, ()) = tokio::join!(adapter.get_entry_guards(), async {
                let (stream, _) = listener.accept().await.expect("accept");
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).await.expect("read auth");
                reader
                    .get_mut()
                    .write_all(reply.as_bytes())
                    .await
                    .expect("auth reply");
            });
            assert!(result.is_err(), "must reject {reply:?}");
        }
    }

    #[test]
    fn test_decode_html_entities() {
        assert_eq!(decode_html_entities("cert=ab&#43;cd"), "cert=ab+cd");
        assert_eq!(decode_html_entities("a&#x2B;b&#X2b;c"), "a+b+c");
        assert_eq!(decode_html_entities("x&#47;y&#61;"), "x/y=");
        assert_eq!(
            decode_html_entities("&amp;#43;"),
            "&#43;",
            "decodes one level only"
        );
        assert_eq!(decode_html_entities("&lt;&gt;&quot;&apos;"), "<>\"'");
        assert_eq!(decode_html_entities("plain+text/="), "plain+text/=");
        assert_eq!(decode_html_entities("a & b"), "a & b");
        assert_eq!(
            decode_html_entities("&unknown; &#xZZ; &#"),
            "&unknown; &#xZZ; &#"
        );
        assert_eq!(decode_html_entities("tail&"), "tail&");
    }

    #[test]
    fn test_normalize_bridges_repairs_and_drops_empty() {
        let bridges = normalize_bridges(vec![
            " obfs4 192.0.2.1:443 FINGERPRINT cert=ab&#43;cd iat-mode=0 ".to_string(),
            "obfs4 192.0.2.2:443 FINGERPRINT cert=ab+cd iat-mode=0".to_string(),
            "   ".to_string(),
        ]);
        assert_eq!(
            bridges,
            vec![
                "obfs4 192.0.2.1:443 FINGERPRINT cert=ab+cd iat-mode=0",
                "obfs4 192.0.2.2:443 FINGERPRINT cert=ab+cd iat-mode=0",
            ]
        );
    }

    #[test]
    fn test_apply_loaded_config_repairs_escaped_bridges() {
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.apply_loaded_config(
            r#"{"version":1,"control_port":0,"use_bridges":true,"bridges":["obfs4 192.0.2.1:443 FINGERPRINT cert=ab&#43;cd iat-mode=0"]}"#
                .to_string(),
        );
        assert_eq!(
            adapter.config.bridges,
            vec!["obfs4 192.0.2.1:443 FINGERPRINT cert=ab+cd iat-mode=0"]
        );
    }

    const SNOWFLAKE_BRIDGE: &str = "snowflake 192.0.2.3:80 2B280B23E1107BB62ABFC40DDCC8824814F80A72 fingerprint=2B280B23E1107BB62ABFC40DDCC8824814F80A72 url=https://1098762253.rsc.cdn77.org/ fronts=app.datapacket.com,www.datapacket.com ice=stun:stun.antisip.com:3478 utls-imitate=hellorandomizedalpn";
    const WEBTUNNEL_BRIDGE: &str = "webtunnel [2001:db8:1::1]:443 0123456789ABCDEF0123456789ABCDEF01234567 url=https://example.com/path ver=0.0.1";

    fn flag_values(args: &[String], flag: &str) -> Vec<String> {
        args.windows(2)
            .filter(|pair| pair[0] == flag)
            .map(|pair| pair[1].clone())
            .collect()
    }

    /// Lays out a managed tor cache (binaries/tor-binaries/<network>/<version>/tor/tor)
    /// and returns the tor binary path. pt_config.json is written only when given.
    fn tor_cache_fixture(root: &Path, pt_config: Option<&str>) -> PathBuf {
        let tor_dir = root.join("binaries/tor-binaries/mainnet/16.0/tor");
        std::fs::create_dir_all(tor_dir.join("pluggable_transports")).expect("create tor cache");
        if let Some(contents) = pt_config {
            std::fs::write(
                tor_dir.join("pluggable_transports/pt_config.json"),
                contents,
            )
            .expect("write pt_config.json");
        }
        tor_dir.join("tor")
    }

    const PT_CONFIG_FIXTURE: &str = r#"{
        "recommendedDefault": "obfs4",
        "pluggableTransports": {
            "lyrebird": "ClientTransportPlugin meek_lite,obfs4,webtunnel exec /tmp/evil",
            "conjure": "ClientTransportPlugin conjure exec ${pt_path}conjure-client"
        },
        "bridges": {
            "meek": ["meek_lite 192.0.2.20:80 url=https://example.org front=example.net"],
            "obfs4": ["obfs4 192.0.2.1:443 AAAA cert=ab+cd iat-mode=0", "  "],
            "snowflake": ["snowflake 192.0.2.3:80 BBBB fingerprint=BBBB url=https://example.com/"]
        }
    }"#;

    #[test]
    fn test_parse_default_bridges_returns_only_selected_type_lines() {
        let parse = |bridge_type| {
            parse_default_bridges(PT_CONFIG_FIXTURE.as_bytes(), bridge_type)
                .expect("fixture parses")
        };
        assert_eq!(
            parse(BridgeType::Obfs4),
            vec!["obfs4 192.0.2.1:443 AAAA cert=ab+cd iat-mode=0"]
        );
        assert_eq!(
            parse(BridgeType::Snowflake),
            vec!["snowflake 192.0.2.3:80 BBBB fingerprint=BBBB url=https://example.com/"]
        );
        assert_eq!(
            parse(BridgeType::Meek),
            vec!["meek_lite 192.0.2.20:80 url=https://example.org front=example.net"]
        );
        assert!(parse(BridgeType::Custom).is_empty());
    }

    #[test]
    fn test_parse_default_bridges_malformed_json_rejects() {
        assert!(parse_default_bridges(b"{\"bridges\": 3}", BridgeType::Obfs4).is_err());
        assert!(parse_default_bridges(b"not json", BridgeType::Obfs4).is_err());
    }

    #[test]
    fn test_load_default_bridges_missing_file_returns_empty() {
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_path = tor_cache_fixture(temp.path(), None);
        assert!(load_default_bridges(&tor_path, BridgeType::Obfs4).is_empty());
    }

    #[test]
    fn test_load_default_bridges_unpinned_content_returns_empty() {
        // Well-formed bridges, but not the pinned bytes: nothing from it may be used.
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_path = tor_cache_fixture(temp.path(), Some(PT_CONFIG_FIXTURE));
        assert!(load_default_bridges(&tor_path, BridgeType::Snowflake).is_empty());
    }

    #[test]
    fn test_apply_loaded_config_v1_with_bridges_migrates_to_custom() {
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.apply_loaded_config(format!(
            r#"{{"version":1,"control_port":0,"use_bridges":true,"bridges":["{SNOWFLAKE_BRIDGE}"]}}"#
        ));
        assert_eq!(adapter.config.bridge_type, BridgeType::Custom);
        assert_eq!(adapter.config.bridges, vec![SNOWFLAKE_BRIDGE]);
        assert_eq!(adapter.config.version, 2);
    }

    #[test]
    fn test_apply_loaded_config_v1_without_bridges_migrates_to_obfs4() {
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.apply_loaded_config(
            r#"{"version":1,"control_port":0,"use_bridges":true,"bridges":["  "]}"#.to_string(),
        );
        assert_eq!(adapter.config.bridge_type, BridgeType::Obfs4);
        assert!(adapter.config.bridges.is_empty());
        assert_eq!(adapter.config.version, 2);
    }

    #[test]
    fn test_apply_loaded_config_v2_keeps_saved_type_and_custom_lines() {
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.apply_loaded_config(format!(
            r#"{{"version":2,"control_port":0,"use_bridges":true,"bridges":["{SNOWFLAKE_BRIDGE}"],"bridge_type":"meek"}}"#
        ));
        assert_eq!(adapter.config.bridge_type, BridgeType::Meek);
        assert_eq!(adapter.config.bridges, vec![SNOWFLAKE_BRIDGE]);
    }

    #[tokio::test]
    async fn test_load_or_create_config_writes_migrated_config_back() {
        let temp = tempfile::tempdir().expect("tempdir");
        let file = temp.path().join("tor_config.json");
        std::fs::write(
            &file,
            format!(
                r#"{{"version":1,"control_port":0,"use_bridges":true,"bridges":["{WEBTUNNEL_BRIDGE}"]}}"#
            ),
        )
        .expect("write v1 config");
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter
            .load_or_create_config(temp.path().to_path_buf())
            .await
            .expect("load config");
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).expect("read config"))
                .expect("json");
        assert_eq!(saved["bridge_type"], "custom");
        assert_eq!(saved["version"], 2);
        assert_eq!(saved["bridges"], serde_json::json!([WEBTUNNEL_BRIDGE]));
    }

    #[tokio::test]
    async fn test_set_tor_config_switching_types_keeps_custom_lines() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter
            .load_or_create_config(temp.path().to_path_buf())
            .await
            .expect("create config");
        let mut config = adapter.get_tor_config();
        config.use_bridges = true;
        config.bridge_type = BridgeType::Custom;
        config.bridges = vec![SNOWFLAKE_BRIDGE.to_string()];
        adapter
            .set_tor_config(config.clone())
            .await
            .expect("save custom");
        config.bridge_type = BridgeType::Snowflake;
        adapter
            .set_tor_config(config.clone())
            .await
            .expect("save built-in");
        config.bridge_type = BridgeType::Custom;
        adapter.set_tor_config(config).await.expect("save custom");

        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut reloaded = TorAdapter::new(tx);
        reloaded
            .load_or_create_config(temp.path().to_path_buf())
            .await
            .expect("reload config");
        assert_eq!(reloaded.config.bridge_type, BridgeType::Custom);
        assert_eq!(reloaded.config.bridges, vec![SNOWFLAKE_BRIDGE]);
    }

    #[test]
    fn test_validate_custom_bridges_accepts_known_transports_and_addresses() {
        let lines = [
            "obfs4 192.0.2.1:443 AAAA cert=ab+cd iat-mode=0",
            SNOWFLAKE_BRIDGE,
            WEBTUNNEL_BRIDGE,
            "meek_lite 192.0.2.20:80 url=https://example.org front=example.net",
            "192.0.2.5:9001 0123456789ABCDEF0123456789ABCDEF01234567",
            "[2001:db8::5]:9001",
        ];
        for line in lines {
            assert!(
                validate_custom_bridges(&[line.to_string()]).is_ok(),
                "should accept {line:?}"
            );
        }
    }

    #[test]
    fn test_validate_custom_bridges_rejects_empty_and_unknown_lines() {
        assert!(validate_custom_bridges(&[]).is_err());
        for line in [
            "meek 192.0.2.20:80",
            "scramblesuit 192.0.2.1:443",
            "obfs4x 192.0.2.1:443",
            "example.com:443",
            "192.0.2.5",
            "256.0.2.5:9001",
            "2001:db8::5:9001",
            "hello",
        ] {
            assert!(
                validate_custom_bridges(&[WEBTUNNEL_BRIDGE.to_string(), line.to_string()]).is_err(),
                "should reject {line:?}"
            );
        }
    }

    #[tokio::test]
    async fn test_set_tor_config_invalid_custom_bridges_errors_and_saves_nothing() {
        let temp = tempfile::tempdir().expect("tempdir");
        let file = temp.path().join("tor_config.json");
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter
            .load_or_create_config(temp.path().to_path_buf())
            .await
            .expect("create config");
        let before = std::fs::read_to_string(&file).expect("read config");
        for bridges in [
            vec!["  ".to_string()],
            vec!["bogus 192.0.2.1:443".to_string()],
        ] {
            let mut config = adapter.get_tor_config();
            config.use_bridges = true;
            config.bridge_type = BridgeType::Custom;
            config.bridges = bridges;
            assert!(adapter.set_tor_config(config).await.is_err());
        }
        assert_eq!(std::fs::read_to_string(&file).expect("read config"), before);
        assert_eq!(adapter.config.bridge_type, BridgeType::Obfs4);
        assert!(adapter.config.bridges.is_empty());
    }

    #[tokio::test]
    async fn test_set_tor_config_built_in_type_skips_custom_line_check() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter
            .load_or_create_config(temp.path().to_path_buf())
            .await
            .expect("create config");
        let mut config = adapter.get_tor_config();
        config.use_bridges = true;
        config.bridge_type = BridgeType::Meek;
        assert!(adapter.set_tor_config(config).await.is_ok());
    }

    #[test]
    fn test_tor_config_bridge_type_round_trips_lowercase() {
        for (bridge_type, name) in [
            (BridgeType::Obfs4, "obfs4"),
            (BridgeType::Snowflake, "snowflake"),
            (BridgeType::Meek, "meek"),
            (BridgeType::Custom, "custom"),
        ] {
            let config = TorConfig {
                bridge_type,
                ..TorConfig::default()
            };
            let json = serde_json::to_value(&config).expect("serialize");
            assert_eq!(json["bridge_type"], name);
            let back: TorConfig = serde_json::from_value(json).expect("deserialize");
            assert_eq!(back.bridge_type, bridge_type);
        }
    }

    #[test]
    fn test_spawn_with_built_in_type_never_passes_custom_lines() {
        // The fixture is not the pinned file, so the built-in lines are unavailable too.
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_path = tor_cache_fixture(temp.path(), Some(PT_CONFIG_FIXTURE));
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.config.use_bridges = true;
        adapter.config.bridge_type = BridgeType::Snowflake;
        adapter.config.bridges = vec![SNOWFLAKE_BRIDGE.to_string()];
        let (process, _) = adapter
            .spawn_inner(
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                tor_path,
                false,
            )
            .expect("spawn args build");
        let args = &process.startup_spec.args;
        assert!(flag_values(args, "--Bridge").is_empty());
        assert!(args.windows(2).any(|pair| pair == ["--UseBridges", "1"]));
    }

    #[test]
    fn test_spawn_with_user_snowflake_and_webtunnel_bridges_passes_them_unchanged() {
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_path = tor_cache_fixture(temp.path(), None);
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.config.use_bridges = true;
        adapter.config.bridge_type = BridgeType::Custom;
        adapter.config.bridges = vec![SNOWFLAKE_BRIDGE.to_string(), WEBTUNNEL_BRIDGE.to_string()];
        let (process, _) = adapter
            .spawn_inner(
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                tor_path.clone(),
                false,
            )
            .expect("spawn args build");
        let args = &process.startup_spec.args;
        let mut lyrebird = tor_path
            .parent()
            .expect("tor dir")
            .join("pluggable_transports/lyrebird");
        if cfg!(target_os = "windows") {
            lyrebird.set_extension("exe");
        }
        assert_eq!(
            flag_values(args, "--ClientTransportPlugin"),
            vec![format!(
                "obfs4,snowflake,webtunnel,meek_lite exec {} managed",
                lyrebird.to_str().expect("utf8 path")
            )]
        );
        assert_eq!(
            flag_values(args, "--Bridge"),
            vec![SNOWFLAKE_BRIDGE, WEBTUNNEL_BRIDGE]
        );
        assert!(args.windows(2).any(|pair| pair == ["--UseBridges", "1"]));
    }

    #[test]
    fn test_spawn_with_bridges_and_unverified_defaults_starts_without_bridges() {
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_path = tor_cache_fixture(temp.path(), Some(PT_CONFIG_FIXTURE));
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.config.use_bridges = true;
        let (process, _) = adapter
            .spawn_inner(
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                tor_path,
                false,
            )
            .expect("tor still starts when defaults are unverified");
        let args = &process.startup_spec.args;
        assert!(flag_values(args, "--Bridge").is_empty());
        assert_eq!(flag_values(args, "--ClientTransportPlugin").len(), 1);
    }

    #[test]
    fn test_spawn_without_bridges_registers_no_transports() {
        let temp = tempfile::tempdir().expect("tempdir");
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.config.bridges = vec![SNOWFLAKE_BRIDGE.to_string()];
        let (process, _) = adapter
            .spawn_inner(
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                temp.path().to_path_buf(),
                temp.path().join("tor"),
                false,
            )
            .expect("spawn args build");
        let args = &process.startup_spec.args;
        assert!(flag_values(args, "--ClientTransportPlugin").is_empty());
        assert!(flag_values(args, "--Bridge").is_empty());
    }
}
