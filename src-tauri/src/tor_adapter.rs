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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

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
/// surrounding whitespace. Used for fetched bridges, bridges saved by the user,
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

fn parse_default_bridges(pt_config: &[u8]) -> Result<Vec<String>, Error> {
    let config: PtConfig = serde_json::from_slice(pt_config)?;
    Ok(normalize_bridges(
        config.bridges.into_values().flatten().collect(),
    ))
}

/// Default bridge lines from the Tor bundle's pt_config.json, used only after the file matches
/// its pinned SHA-256. A missing, modified or unreadable file yields no default bridges.
fn load_default_bridges(tor_binary_path: &Path) -> Vec<String> {
    let bridges = crate::executable_integrity::load_pinned_tor_file(
        tor_binary_path,
        crate::executable_integrity::TOR_PT_CONFIG,
    )
    .map_err(Error::from)
    .and_then(|bytes| parse_default_bridges(&bytes));
    match bridges {
        Ok(bridges) => bridges,
        Err(error) => {
            warn!(target: LOG_TARGET_APP_LOGIC, "Not using default Tor bridges, pt_config.json is unavailable or failed verification: {error}");
            Vec::new()
        }
    }
}

pub(crate) struct TorAdapter {
    socks_port: u16,
    config_file: Option<PathBuf>,
    config: TorConfig,
    active_control_port: AtomicU16,
    cookie_path: std::sync::RwLock<Option<PathBuf>>,
    status_broadcast: watch::Sender<TorStatus>,
}

fn prepare_tor_working_dir(data_dir: &Path, is_first_start: bool) -> Result<PathBuf, Error> {
    let working_dir: PathBuf = data_dir.join("tor-data");
    if is_first_start {
        info!(target: LOG_TARGET_APP_LOGIC, "Clearing tor data directory on first start");
        if std::fs::exists(&working_dir)? {
            std::fs::remove_dir_all(&working_dir)?;
            info!(target: LOG_TARGET_APP_LOGIC, "Removed tor data directory");
        }
    }
    std::fs::create_dir_all(&working_dir)?;
    Ok(working_dir)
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
        is_first_start: bool,
    ) -> Result<(ProcessInstance, Self::StatusMonitor), Error> {
        let inner_shutdown = Shutdown::new();

        info!(target: LOG_TARGET_APP_LOGIC, "Starting tor");
        let data_dir = std::path::absolute(data_dir)?;
        let working_dir = prepare_tor_working_dir(&data_dir, is_first_start)?;
        let cookie_path = control_auth_cookie_path(&data_dir);
        *self
            .cookie_path
            .write()
            .map_err(|_| anyhow!("Tor cookie path lock poisoned"))? = Some(cookie_path.clone());

        let working_dir_string = convert_to_string(working_dir)?;
        let log_dir_string = convert_to_string(log_dir.join("tor.log"))?;
        let torrc_string = convert_to_string(data_dir.join("torrc"))?;
        let mut lyrebird_path = binary_version_path.clone();
        lyrebird_path.pop();
        lyrebird_path.push("pluggable_transports");
        lyrebird_path.push("lyrebird");
        if cfg!(target_os = "windows") {
            lyrebird_path.set_extension("exe");
        }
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
            // TODO: This does not work when path has space on windows.
            // Consider running lyrebird binary manually
            args.push("--ClientTransportPlugin".to_string());
            // Every transport the bundled lyrebird provides. Built here rather than taken from
            // pt_config.json, which sits in a user-writable directory and would otherwise decide
            // which binary Tor executes.
            args.push(format!(
                "obfs4,snowflake,webtunnel,meek_lite exec {} managed",
                convert_to_string(lyrebird_path)?
            ));
            // The user's bridges when they configured any, otherwise the bundle's defaults.
            let bridges = if self.config.bridges.is_empty() {
                load_default_bridges(&binary_version_path)
            } else {
                self.config.bridges.clone()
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
                if status.is_bootstrapped && status.network_liveness {
                    HealthStatus::Healthy
                } else {
                    warn!(target: LOG_TARGET_STATUSES, "Tor Healthcheck status: {status:?}");
                    HealthStatus::Warning
                }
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
        _duration_since_last_healthy_status: Duration,
    ) -> Result<HandleUnhealthyResult, anyhow::Error> {
        fs::remove_dir_all(self.base_path.join("tor-data")).await?;

        Ok(HandleUnhealthyResult::Continue)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TorConfig {
    #[serde(default)]
    version: u16,
    control_port: u16,
    use_bridges: bool,
    bridges: Vec<String>,
}

impl Default for TorConfig {
    fn default() -> Self {
        // let port = network_utils::get_free_port().unwrap_or(9061);
        TorConfig {
            version: 1,
            control_port: 0,
            use_bridges: false,
            bridges: Vec::new(),
        }
    }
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
    fn prepare_tor_working_dir_clears_stale_files_and_recreates_dir_on_first_start() {
        let temp = tempfile::tempdir().expect("tempdir");
        let stale_dir = temp.path().join("tor-data");
        std::fs::create_dir_all(&stale_dir).expect("create stale dir");
        let stale_file = stale_dir.join("stale_state");
        std::fs::write(&stale_file, b"old").expect("write stale file");

        let working_dir =
            prepare_tor_working_dir(temp.path(), true).expect("prepare_tor_working_dir");
        assert!(
            working_dir.is_dir(),
            "tor-data must exist after first-start reset"
        );
        assert!(
            !stale_file.exists(),
            "stale files inside tor-data must be cleared"
        );
    }

    #[cfg(unix)]
    #[test]
    fn first_start_fails_if_stale_tor_directory_cannot_be_removed() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let stale_dir = temp.path().join("tor-data");
        std::fs::create_dir_all(&stale_dir).expect("create stale dir");
        let stale_file = stale_dir.join("stale_state");
        std::fs::write(&stale_file, b"old").expect("write stale file");
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o555))
            .expect("make parent read-only");

        let result = prepare_tor_working_dir(temp.path(), true);
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o755))
            .expect("restore parent permissions");
        assert!(result.is_err(), "Tor must not start with stale state");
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
    fn test_parse_default_bridges_reads_only_bridge_lines() {
        let mut bridges =
            parse_default_bridges(PT_CONFIG_FIXTURE.as_bytes()).expect("fixture parses");
        bridges.sort();
        assert_eq!(
            bridges,
            vec![
                "meek_lite 192.0.2.20:80 url=https://example.org front=example.net",
                "obfs4 192.0.2.1:443 AAAA cert=ab+cd iat-mode=0",
                "snowflake 192.0.2.3:80 BBBB fingerprint=BBBB url=https://example.com/",
            ]
        );
        assert!(
            !bridges
                .iter()
                .any(|line| line.contains("exec") || line.contains("ClientTransportPlugin"))
        );
    }

    #[test]
    fn test_parse_default_bridges_malformed_json_rejects() {
        assert!(parse_default_bridges(b"{\"bridges\": 3}").is_err());
        assert!(parse_default_bridges(b"not json").is_err());
    }

    #[test]
    fn test_load_default_bridges_missing_file_returns_empty() {
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_path = tor_cache_fixture(temp.path(), None);
        assert!(load_default_bridges(&tor_path).is_empty());
    }

    #[test]
    fn test_load_default_bridges_unpinned_content_returns_empty() {
        // Well-formed bridges, but not the pinned bytes: nothing from it may be used.
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_path = tor_cache_fixture(temp.path(), Some(PT_CONFIG_FIXTURE));
        assert!(load_default_bridges(&tor_path).is_empty());
    }

    #[test]
    fn test_spawn_with_user_snowflake_and_webtunnel_bridges_passes_them_unchanged() {
        let temp = tempfile::tempdir().expect("tempdir");
        let tor_path = tor_cache_fixture(temp.path(), None);
        let (tx, _rx) = watch::channel(TorStatus::default());
        let mut adapter = TorAdapter::new(tx);
        adapter.config.use_bridges = true;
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
