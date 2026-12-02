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

use getset::{Getters, Setters};
use log::{error, warn};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::{sync::LazyLock, time::SystemTime};
use tari_common::configuration::Network;
use tauri::{AppHandle, Manager};
use tokio::sync::RwLock;
use url::Url;

use crate::LOG_TARGET_APP_LOGIC;
use crate::ab_test_selector::ABTestSelector;
use crate::app_in_memory_config::{DEFAULT_EXCHANGE_ID, MinerType};
use crate::event_scheduler::ScheduledEventInfo;
use crate::network_utils::NetworkExt;
use crate::node::node_manager::NodeType;
use crate::shutdown_manager::ShutdownMode;
use crate::utils::rand_utils;

use super::trait_config::{ConfigContentImpl, ConfigImpl};

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct AirdropTokens {
    pub token: String,
    pub refresh_token: String,
}

/// Manual `Debug` so the credentials can never be written to a log line or a
/// telemetry payload through a `{:?}` formatter. `Serialize`/`Deserialize` are
/// intentionally left untouched: the tokens still have to round-trip through
/// the config file and the frontend.
impl std::fmt::Debug for AirdropTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AirdropTokens")
            .field("token", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .finish()
    }
}

pub const CORE_CONFIG_VERSION: u32 = 0;
static INSTANCE: LazyLock<RwLock<ConfigCore>> = LazyLock::new(|| RwLock::new(ConfigCore::new()));
#[allow(clippy::struct_excessive_bools)]
#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
#[serde(default)]
#[derive(Getters, Setters)]
#[getset(get = "pub", set = "pub")]
pub struct ConfigCoreContent {
    version_counter: u32,
    created_at: SystemTime,
    use_tor: bool,
    allow_telemetry: bool,
    allow_notifications: bool,
    last_binaries_update_timestamp: SystemTime,
    anon_id: String,
    ab_group: ABTestSelector,
    should_auto_launch: bool,
    mmproxy_use_monero_failover: bool,
    mmproxy_monero_nodes: Vec<String>,
    auto_update: bool,
    pre_release: bool,
    last_changelog_version: Version,
    airdrop_tokens: Option<AirdropTokens>,
    remote_base_node_address: String,
    node_type: NodeType,
    exchange_id: String,
    scheduler_events: HashMap<String, ScheduledEventInfo>,
    shutdown_mode: ShutdownMode,
    show_window_on_startup: bool,
    node_data_directory: Option<PathBuf>,
    /// User override for the indexers the Ootle (L2) wallet talks to; empty means the
    /// network default. The default is not persisted; `ootle_indexer_urls()` resolves it
    /// at read time so a changed default reaches existing installs. Configs written with
    /// a single `ootle_indexer_url` load as a list of one.
    #[getset(skip)]
    #[serde(
        alias = "ootle_indexer_url",
        deserialize_with = "deserialize_http_urls"
    )]
    ootle_indexer_urls: Vec<Url>,
}

fn default_ootle_indexer_urls(network: Network) -> Vec<Url> {
    let urls: &[&str] = match network {
        Network::Esmeralda => &[
            "https://esme-indexer-a.ootle.tari.com/",
            "https://esme-indexer-b.ootle.tari.com/",
        ],
        Network::MainNet => &[
            "https://indexer-a.ootle.tari.com/",
            "https://indexer-b.ootle.tari.com/",
        ],
        _ => &[],
    };
    urls.iter().filter_map(|url| Url::parse(url).ok()).collect()
}

/// Only http(s) reaches the SDK's REST client; anything else counts as unset.
fn http_only(url: Option<Url>) -> Option<Url> {
    url.filter(|u| {
        let ok = matches!(u.scheme(), "http" | "https");
        if !ok {
            warn!(target: LOG_TARGET_APP_LOGIC, "Ignoring ootle_indexer_url with scheme {:?}: only http and https are accepted", u.scheme());
        }
        ok
    })
}

fn resolve_ootle_indexer_urls(stored: Vec<Url>, network: Network) -> Vec<Url> {
    let stored: Vec<Url> = stored
        .into_iter()
        .filter_map(|url| http_only(Some(url)))
        .collect();
    if stored.is_empty() {
        default_ootle_indexer_urls(network)
    } else {
        stored
    }
}

/// What to store for a list the user saved. The settings panel shows the defaults as
/// rows, so a save can hand back the defaults themselves. Storing that copy would pin the
/// install to today's defaults, so it is stored as no override and keeps following them.
fn ootle_indexer_override(urls: Vec<Url>, network: Network) -> Vec<Url> {
    let defaults = default_ootle_indexer_urls(network);
    let is_default =
        urls.len() == defaults.len() && defaults.iter().all(|default| urls.contains(default));
    if is_default { Vec::new() } else { urls }
}

/// Checks a user-entered indexer URL and returns the form the SDK needs: http(s) with
/// a host, no credentials, query or fragment, and a path ending in `/` because the
/// indexer client appends its routes to it as text. Any host goes, localhost included.
pub fn canonicalise_ootle_indexer_url(input: &str) -> Result<Url, anyhow::Error> {
    let mut url = Url::parse(input.trim()).map_err(|e| anyhow::anyhow!("{e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        anyhow::bail!(
            "scheme {:?} is not supported; use http or https",
            url.scheme()
        );
    }
    if url.host_str().is_none_or(str::is_empty) {
        anyhow::bail!("missing host");
    }
    if !url.username().is_empty() || url.password().is_some() {
        anyhow::bail!("userinfo (user:pass@) is not permitted");
    }
    if url.query().is_some() {
        anyhow::bail!("query strings are not permitted");
    }
    if url.fragment().is_some() {
        anyhow::bail!("fragments are not permitted");
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

/// Refuse an indexer serving another network before opening a wallet or saving an override.
pub async fn check_ootle_indexer_network(
    indexer: &Url,
    network: Network,
) -> Result<(), anyhow::Error> {
    #[derive(Deserialize)]
    struct IndexerNetwork {
        network: String,
    }

    let indexer = canonicalise_ootle_indexer_url(indexer.as_str())?;
    // Check this endpoint itself; a redirect could report another indexer's network.
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()?;
    let mut response = client
        .get(indexer.join("network")?)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| {
            anyhow::anyhow!(
                "indexer could not be reached at {indexer}: {}",
                e.without_url()
            )
        })?;
    if !response.status().is_success() {
        anyhow::bail!(
            "Indexer network endpoint must return a successful response without redirects"
        );
    }
    // The identity is tiny; stop a hostile indexer from buffering an unlimited body.
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| {
        anyhow::anyhow!(
            "Invalid network response from indexer at {indexer}: {}",
            e.without_url()
        )
    })? {
        if chunk.len() > 4096 - body.len() {
            anyhow::bail!("Network response from indexer at {indexer} exceeds 4096 bytes");
        }
        body.extend_from_slice(&chunk);
    }
    let identity: IndexerNetwork = serde_json::from_slice(&body)
        .map_err(|_| anyhow::anyhow!("Invalid network response from indexer at {indexer}"))?;
    if identity.network != network.as_key_str() {
        return Err(OotleIndexerNetworkMismatch {
            indexer,
            served: identity.network.escape_default().to_string(),
            expected: network.as_key_str(),
        }
        .into());
    }
    Ok(())
}

/// The indexer answered with a valid identity for another network: a misconfiguration,
/// told apart from an indexer that is down or answering garbage.
#[derive(Debug, thiserror::Error)]
#[error("indexer at {indexer} serves {served}, this wallet is on {expected}")]
struct OotleIndexerNetworkMismatch {
    indexer: Url,
    served: String,
    expected: &'static str,
}

/// Like [`check_ootle_indexer_network`], but only an indexer reporting another network
/// or a malformed URL refuses; one that can't be reached or gives an unusable answer is
/// logged and let through.
pub async fn check_ootle_indexer_network_lenient(
    indexer: &Url,
    network: Network,
) -> Result<(), anyhow::Error> {
    canonicalise_ootle_indexer_url(indexer.as_str())?;
    match check_ootle_indexer_network(indexer, network).await {
        Err(e) if !e.is::<OotleIndexerNetworkMismatch>() => {
            // Opening only needs the local store; the services that use the indexer
            // wait for it themselves.
            warn!(target: LOG_TARGET_APP_LOGIC, "Opening the L2 wallet without checking the indexer network: {e}");
            Ok(())
        }
        result => result,
    }
}

/// [`check_ootle_indexer_network_lenient`] for each of `indexers`, all at once.
pub async fn check_ootle_indexers_network_lenient(
    indexers: &[Url],
    network: Network,
) -> Result<(), anyhow::Error> {
    futures::future::try_join_all(
        indexers
            .iter()
            .map(|indexer| check_ootle_indexer_network_lenient(indexer, network)),
    )
    .await?;
    Ok(())
}

/// [`check_ootle_indexer_network`] for each of `indexers`, all at once.
pub async fn check_ootle_indexers_network(
    indexers: &[Url],
    network: Network,
) -> Result<(), anyhow::Error> {
    futures::future::try_join_all(
        indexers
            .iter()
            .map(|indexer| check_ootle_indexer_network(indexer, network)),
    )
    .await?;
    Ok(())
}

/// Defaults that have since been taken down. A copy of one in a config file is stale, not
/// a choice the user made, so it loads as unset and the current default applies.
const RETIRED_OOTLE_INDEXER_URLS: &[&str] = &["http://54.38.0.31:50124/"];

fn deserialize_http_urls<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Url>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(Option<Url>),
        Many(Vec<Url>),
    }

    let urls = match OneOrMany::deserialize(d)? {
        OneOrMany::One(url) => url.into_iter().collect(),
        OneOrMany::Many(urls) => urls,
    };
    Ok(urls
        .into_iter()
        .filter_map(|url| http_only(Some(url)))
        .filter(|u| !RETIRED_OOTLE_INDEXER_URLS.contains(&u.as_str()))
        .collect())
}

fn default_monero_nodes() -> Vec<String> {
    vec![
        "https://xmr-01.tari.com".to_string(),
        "https://xmr-lim.tari.com".to_string(),
        "https://xmr-gra.tari.com".to_string(),
        "https://xmr-bhs.tari.com".to_string(),
    ]
}

impl Default for ConfigCoreContent {
    fn default() -> Self {
        let network = Network::get_current_or_user_setting_or_default();
        let remote_base_node_address = match network {
            Network::MainNet => "https://grpc.tari.com:443".to_string(),
            Network::LocalNet => "http://127.0.0.1:18142".to_string(),
            _ => {
                format!("https://grpc.{}.tari.com:443", network.as_key_str())
            }
        };
        let anon_id = rand_utils::get_rand_string(20);
        let ab_test_selector = anon_id
            .chars()
            .nth(0)
            .map(|c| {
                if (c as u32).is_multiple_of(2) {
                    ABTestSelector::GroupA
                } else {
                    ABTestSelector::GroupB
                }
            })
            .unwrap_or(ABTestSelector::GroupA);

        Self {
            version_counter: CORE_CONFIG_VERSION,
            created_at: SystemTime::now(),
            use_tor: true,
            allow_telemetry: true,
            allow_notifications: false,
            last_binaries_update_timestamp: SystemTime::now(),
            anon_id,
            ab_group: ab_test_selector,
            should_auto_launch: false,
            mmproxy_use_monero_failover: false,
            mmproxy_monero_nodes: default_monero_nodes(),
            auto_update: true,
            pre_release: false,
            last_changelog_version: Version::new(0, 0, 0),
            airdrop_tokens: None,
            remote_base_node_address,
            node_type: if network.is_solo_network() {
                NodeType::Local
            } else {
                NodeType::default()
            },
            exchange_id: DEFAULT_EXCHANGE_ID.to_string(),
            scheduler_events: HashMap::new(),
            shutdown_mode: ShutdownMode::Tasktray,
            show_window_on_startup: true,
            node_data_directory: None,
            ootle_indexer_urls: Vec::new(),
        }
    }
}
impl ConfigContentImpl for ConfigCoreContent {}
impl ConfigCoreContent {
    pub fn is_on_exchange_specific_variant(&self) -> bool {
        MinerType::from_str(&self.exchange_id).is_exchange_mode()
    }

    /// Sets the user override; an empty list goes back to the network default.
    pub fn set_ootle_indexer_urls(&mut self, urls: Vec<Url>) -> &mut Self {
        self.ootle_indexer_urls =
            ootle_indexer_override(urls, Network::get_current_or_user_setting_or_default());
        self
    }

    /// The stored override's http(s) URLs, else the network default.
    pub fn ootle_indexer_urls(&self) -> Vec<Url> {
        resolve_ootle_indexer_urls(
            self.ootle_indexer_urls.clone(),
            Network::get_current_or_user_setting_or_default(),
        )
    }
}

pub struct ConfigCore {
    content: ConfigCoreContent,
    app_handle: RwLock<Option<AppHandle>>,
}

impl ConfigCore {
    pub async fn initialize(app_handle: AppHandle) {
        let mut config = Self::current().write().await;
        config.load_app_handle(app_handle.clone()).await;

        if config.content.version_counter.eq(&0) && config.content.node_type.eq(&NodeType::Local) {
            config.content.node_type = NodeType::RemoteUntilLocal;
            config.content.version_counter = 1;
            let _unused = Self::_save_config(config._get_content().clone());
        };

        if config.content.node_data_directory.is_none()
            && let Ok(app_data_dir) = app_handle.path().app_local_data_dir().inspect_err(|e| {
                error!(target: LOG_TARGET_APP_LOGIC, "Could not load data dir {e}");
            })
        {
            config.content.node_data_directory = Some(app_data_dir);
            let _unused = Self::_save_config(config._get_content().clone());
        }
    }
    pub async fn update_node_data_directory(
        path: PathBuf,
    ) -> Result<Option<PathBuf>, anyhow::Error> {
        let previous_path = Self::content().await.node_data_directory;
        Self::update_field(ConfigCoreContent::set_node_data_directory, Some(path)).await?;
        Ok(previous_path)
    }
}

impl ConfigImpl for ConfigCore {
    type Config = ConfigCoreContent;

    fn current() -> &'static RwLock<Self> {
        &INSTANCE
    }

    fn new() -> Self {
        Self {
            content: ConfigCore::_load_or_create(),
            app_handle: RwLock::new(None),
        }
    }

    async fn _get_app_handle(&self) -> Option<AppHandle> {
        self.app_handle.read().await.clone()
    }

    async fn load_app_handle(&mut self, app_handle: AppHandle) {
        *self.app_handle.write().await = Some(app_handle);
    }

    fn _get_name() -> String {
        "config_core".to_string()
    }

    fn _get_content(&self) -> &Self::Config {
        &self.content
    }

    fn _get_content_mut(&mut self) -> &mut Self::Config {
        &mut self.content
    }

    /// The copy handed out (and emitted to the frontend) carries the resolved
    /// indexer URLs; the stored content keeps only the user override.
    async fn content() -> Self::Config {
        let mut content = Self::current().read().await.content.clone();
        content.ootle_indexer_urls = content.ootle_indexer_urls();
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn stub_indexer(body: &str) -> Url {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/proxy/", listener.local_addr().unwrap())).unwrap();
        let body = body.to_string();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let count = stream.read(&mut request).await.unwrap();
            assert!(String::from_utf8_lossy(&request[..count]).starts_with("GET /proxy/network "));
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        url
    }

    #[tokio::test]
    async fn test_indexer_network_rejects_credentials_without_exposing_them() {
        let secret = ["fixture", "password"].concat();
        for url in [
            format!("https://user:{secret}@indexer.example/"),
            format!("https://indexer.example/?token={secret}"),
            format!("https://indexer.example/#{secret}"),
        ] {
            let error = check_ootle_indexer_network(&Url::parse(&url).unwrap(), Network::MainNet)
                .await
                .unwrap_err();
            let output = format!("{error:?}");
            assert!(!output.contains(&secret), "validation exposed a secret");
        }
    }

    #[tokio::test]
    async fn test_indexer_network_rejects_redirects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let _ = stream.read(&mut request).await.unwrap();
            stream.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: https://indexer.example/network\r\nContent-Length: 21\r\nConnection: close\r\n\r\n{\"network\":\"mainnet\"}",
            ).await.unwrap();
        });
        let error = check_ootle_indexer_network(&url, Network::MainNet)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("without redirects"), "{error}");
    }

    #[tokio::test]
    async fn test_indexer_network_matching_returns_ok() {
        for network in [Network::MainNet, Network::Esmeralda] {
            let url = stub_indexer(&format!(r#"{{"network":"{}"}}"#, network.as_key_str())).await;
            check_ootle_indexer_network(&url, network).await.unwrap();
        }
    }

    #[tokio::test]
    async fn test_indexer_network_mismatch_names_both_networks() {
        let url = stub_indexer(r#"{"network":"esmeralda"}"#).await;
        let error = check_ootle_indexer_network(&url, Network::MainNet)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("serves esmeralda"), "{error}");
        assert!(error.contains("wallet is on mainnet"), "{error}");
    }

    #[tokio::test]
    async fn test_indexer_network_invalid_response_returns_err() {
        for body in ["not JSON", "{}", r#"{"network":0}"#] {
            let url = stub_indexer(body).await;
            assert!(
                check_ootle_indexer_network(&url, Network::MainNet)
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn test_indexer_network_rejects_oversized_response() {
        let body = format!(
            r#"{{"network":"mainnet","padding":"{}"}}"#,
            "x".repeat(4096)
        );
        let url = stub_indexer(&body).await;
        let error = check_ootle_indexer_network(&url, Network::MainNet)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("exceeds 4096 bytes"), "{error}");
    }

    #[tokio::test]
    async fn test_indexer_network_unreachable_returns_readable_error() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        drop(listener);
        let error = check_ootle_indexer_network(&url, Network::MainNet)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("indexer could not be reached"), "{error}");
    }

    #[tokio::test]
    async fn test_lenient_indexer_network_unreachable_returns_ok() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        drop(listener);
        check_ootle_indexer_network_lenient(&url, Network::MainNet)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn test_lenient_indexer_network_invalid_response_returns_ok() {
        for body in ["not JSON", "{}", r#"{"network":0}"#] {
            let url = stub_indexer(body).await;
            check_ootle_indexer_network_lenient(&url, Network::MainNet)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn test_lenient_indexer_network_matching_returns_ok() {
        let url = stub_indexer(r#"{"network":"mainnet"}"#).await;
        check_ootle_indexer_network_lenient(&url, Network::MainNet)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn test_lenient_indexer_network_malformed_url_returns_err() {
        for bad in ["http://user:pass@localhost:1/", "http://localhost:1/?q=1"] {
            check_ootle_indexer_network_lenient(&Url::parse(bad).unwrap(), Network::MainNet)
                .await
                .unwrap_err();
        }
    }

    #[tokio::test]
    async fn test_lenient_indexer_network_mismatch_returns_err() {
        let url = stub_indexer(r#"{"network":"esmeralda"}"#).await;
        let error = check_ootle_indexer_network_lenient(&url, Network::MainNet)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("serves esmeralda"), "{error}");
        assert!(error.contains("wallet is on mainnet"), "{error}");
    }

    fn strings(urls: Vec<Url>) -> Vec<String> {
        urls.into_iter().map(String::from).collect()
    }

    #[test]
    fn test_supported_networks_have_their_own_default_ootle_indexers() {
        assert_eq!(
            strings(default_ootle_indexer_urls(Network::Esmeralda)),
            [
                "https://esme-indexer-a.ootle.tari.com/",
                "https://esme-indexer-b.ootle.tari.com/"
            ]
        );
        assert_eq!(
            strings(default_ootle_indexer_urls(Network::MainNet)),
            [
                "https://indexer-a.ootle.tari.com/",
                "https://indexer-b.ootle.tari.com/"
            ]
        );
        for network in [
            Network::StageNet,
            Network::NextNet,
            Network::LocalNet,
            Network::Igor,
        ] {
            assert!(default_ootle_indexer_urls(network).is_empty(), "{network}");
        }
    }

    #[test]
    fn the_default_indexers_are_resolved_at_read_time_not_persisted() {
        let persisted = serde_json::to_value(ConfigCoreContent::default()).expect("json");
        assert_eq!(persisted["ootle_indexer_urls"], serde_json::json!([]));
        assert_eq!(
            resolve_ootle_indexer_urls(Vec::new(), Network::Esmeralda),
            default_ootle_indexer_urls(Network::Esmeralda)
        );
        let loaded: ConfigCoreContent = serde_json::from_str(
            r#"{"ootle_indexer_urls":["https://a.example/","https://b.example/"]}"#,
        )
        .expect("json");
        assert_eq!(
            strings(loaded.ootle_indexer_urls.clone()),
            ["https://a.example/", "https://b.example/"]
        );
        assert_eq!(
            resolve_ootle_indexer_urls(loaded.ootle_indexer_urls.clone(), Network::Esmeralda),
            loaded.ootle_indexer_urls
        );
    }

    #[test]
    fn saving_the_default_indexers_stores_no_override() {
        let [a, b] = default_ootle_indexer_urls(Network::MainNet)
            .try_into()
            .expect("two mainnet defaults");
        let custom = Url::parse("https://indexer.example/").expect("url");

        for defaults in [vec![a.clone(), b.clone()], vec![b.clone(), a.clone()]] {
            assert!(ootle_indexer_override(defaults, Network::MainNet).is_empty());
        }
        // Anything the user changed is kept as written.
        for changed in [
            vec![a.clone()],
            vec![a.clone(), b.clone(), custom.clone()],
            vec![a.clone(), custom.clone()],
        ] {
            assert_eq!(
                ootle_indexer_override(changed.clone(), Network::MainNet),
                changed
            );
        }
        // Mainnet's defaults are an override on another network.
        assert_eq!(
            ootle_indexer_override(vec![a.clone(), b.clone()], Network::Esmeralda),
            [a, b]
        );
        // A network with no defaults keeps an empty list empty.
        assert!(ootle_indexer_override(Vec::new(), Network::LocalNet).is_empty());
    }

    #[test]
    fn a_single_stored_indexer_url_loads_as_a_list_of_one() {
        let loaded: ConfigCoreContent =
            serde_json::from_str(r#"{"ootle_indexer_url":"https://ootle-indexer-a.tari.com/"}"#)
                .expect("json");
        assert_eq!(
            strings(loaded.ootle_indexer_urls.clone()),
            ["https://ootle-indexer-a.tari.com/"]
        );
        let persisted = serde_json::to_value(&loaded).expect("json");
        assert_eq!(
            persisted["ootle_indexer_urls"],
            serde_json::json!(["https://ootle-indexer-a.tari.com/"])
        );
        let loaded: ConfigCoreContent =
            serde_json::from_str(r#"{"ootle_indexer_url":null}"#).expect("json");
        assert!(loaded.ootle_indexer_urls.is_empty());
    }

    #[test]
    fn indexer_urls_are_canonicalised() {
        let ok = |input: &str| {
            canonicalise_ootle_indexer_url(input)
                .map(String::from)
                .expect(input)
        };
        assert_eq!(ok("http://localhost:18300"), "http://localhost:18300/");
        assert_eq!(ok(" http://127.0.0.1:18300/ "), "http://127.0.0.1:18300/");
        assert_eq!(ok("https://indexer.example"), "https://indexer.example/");
        assert_eq!(ok("http://[::1]:18300"), "http://[::1]:18300/");
        assert_eq!(
            ok("https://proxy.example/ootle/indexer"),
            "https://proxy.example/ootle/indexer/"
        );
        for bad in [
            "",
            "localhost:18300",
            "ftp://indexer.example",
            "file:///etc/passwd",
            "http://user:pass@indexer.example",
            "http://indexer.example/?a=b",
            "http://indexer.example/#x",
        ] {
            assert!(canonicalise_ootle_indexer_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_non_http_indexer_url_is_treated_as_unset() {
        let file_url = Url::parse("file:///etc/passwd").unwrap();
        assert_eq!(
            resolve_ootle_indexer_urls(vec![file_url.clone()], Network::Esmeralda),
            default_ootle_indexer_urls(Network::Esmeralda)
        );
        assert_eq!(
            resolve_ootle_indexer_urls(vec![file_url], Network::MainNet),
            default_ootle_indexer_urls(Network::MainNet)
        );

        let loaded: ConfigCoreContent =
            serde_json::from_str(r#"{"ootle_indexer_url":"file:///etc/passwd"}"#).expect("json");
        assert!(loaded.ootle_indexer_urls.is_empty());
        let loaded: ConfigCoreContent = serde_json::from_str(
            r#"{"ootle_indexer_urls":["file:///etc/passwd","http://localhost:18300"]}"#,
        )
        .expect("json");
        assert_eq!(
            strings(loaded.ootle_indexer_urls),
            ["http://localhost:18300/"]
        );
    }

    #[test]
    fn a_retired_default_indexer_loads_as_unset() {
        let loaded: ConfigCoreContent =
            serde_json::from_str(r#"{"ootle_indexer_url":"http://54.38.0.31:50124/"}"#)
                .expect("json");
        assert!(loaded.ootle_indexer_urls.is_empty());
    }
}
