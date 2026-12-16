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

use tari_common::configuration::Network;
use tari_crypto::ristretto::RistrettoPublicKey;
use tari_shutdown::Shutdown;
use tokio::sync::watch;
use tokio_util::task::TaskTracker;
use tonic::async_trait;

use crate::{
    BaseNodeStatus, LOG_TARGET_APP_LOGIC,
    ab_test_selector::ABTestSelector,
    node::{
        node_adapter::{NodeAdapter, NodeAdapterService, NodeStatusMonitor},
        node_manager::NodeType,
    },
    process_adapter::{ProcessAdapter, ProcessInstanceTrait},
};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicU64},
};
use tari_transaction_components::consensus::ConsensusManager;

#[derive(Clone)]
pub(crate) struct RemoteNodeAdapter {
    pub grpc_address: Option<(String, u16)>,
    pub(crate) use_tor: bool,
    ab_group: ABTestSelector,
    status_broadcast: watch::Sender<BaseNodeStatus>,
    consensus_manager: ConsensusManager,
}

impl RemoteNodeAdapter {
    pub fn new(
        status_broadcast: watch::Sender<BaseNodeStatus>,
        consensus_manager: ConsensusManager,
    ) -> Self {
        Self {
            grpc_address: None,
            status_broadcast,
            use_tor: false,
            ab_group: ABTestSelector::GroupA,
            consensus_manager,
        }
    }

    pub fn get_grpc_address(&self) -> Option<(String, u16)> {
        self.grpc_address.clone()
    }

    pub fn get_service(&self, consensus_manager: ConsensusManager) -> Option<NodeAdapterService> {
        if let Some(grpc_address) = self.get_grpc_address() {
            let address = if grpc_address.0.starts_with("http") {
                format!("{}:{}", grpc_address.0, grpc_address.1)
            } else {
                format!("http://{}:{}", grpc_address.0, grpc_address.1)
            };
            let network = Network::get_current_or_user_setting_or_default();
            Some(NodeAdapterService::new(
                address,
                self.get_http_api_url(),
                network,
                1,
                consensus_manager,
            ))
        } else {
            None
        }
    }

    // Expected format currently: https://grpc.<network>.tari.com:443
    pub fn set_grpc_address(&mut self, grpc_address: String) -> Result<(), anyhow::Error> {
        let parsed = parse_grpc_endpoint(&grpc_address)?;
        self.grpc_address = Some(parsed);
        Ok(())
    }
}

fn parse_grpc_endpoint(raw: &str) -> Result<(String, u16), anyhow::Error> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Remote base node gRPC address cannot be empty");
    }

    if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed)
            .map_err(|e| anyhow::anyhow!("Invalid remote base node gRPC URL: {e}"))?;
        let scheme = parsed.scheme();
        if scheme != "http" && scheme != "https" {
            anyhow::bail!("Unsupported gRPC URL scheme {scheme:?}; expected http or https");
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            anyhow::bail!("User credentials are not permitted in remote base node gRPC address");
        }
        if !matches!(parsed.path(), "" | "/") {
            anyhow::bail!("Path segments are not permitted in remote base node gRPC address");
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            anyhow::bail!(
                "Query strings and fragments are not permitted in remote base node gRPC address"
            );
        }
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Missing host in remote base node gRPC address"))?;
        let port = parsed
            .port_or_known_default()
            .filter(|p| *p != 0)
            .ok_or_else(|| {
                anyhow::anyhow!("Invalid or missing port in remote base node gRPC address")
            })?;
        return Ok((format!("{scheme}://{host}"), port));
    }

    let authority = trimmed.strip_suffix('/').unwrap_or(trimmed);
    let port_str = if let Some(rest) = authority.strip_prefix('[') {
        let (_, after_bracket) = rest.split_once(']').ok_or_else(|| {
            anyhow::anyhow!("Unclosed IPv6 bracket in remote base node gRPC address")
        })?;
        after_bracket
            .strip_prefix(':')
            .ok_or_else(|| anyhow::anyhow!("Explicit port is required when scheme is omitted"))?
    } else {
        let (host_part, port_part) = authority
            .rsplit_once(':')
            .ok_or_else(|| anyhow::anyhow!("Explicit port is required when scheme is omitted"))?;
        if host_part.is_empty() || host_part.contains(':') {
            anyhow::bail!(
                "Invalid host or unbracketed IPv6 literal in remote base node gRPC address"
            );
        }
        port_part
    };

    let explicit_port = port_str
        .parse::<u16>()
        .map_err(|e| anyhow::anyhow!("Invalid port in remote base node gRPC address: {e}"))?;
    if explicit_port == 0 {
        anyhow::bail!("Port 0 is not valid for a remote base node gRPC address");
    }
    let inferred_scheme = if explicit_port == 443 {
        "https"
    } else {
        "http"
    };
    parse_grpc_endpoint(&format!("{inferred_scheme}://{authority}"))
}

#[async_trait]
impl NodeAdapter for RemoteNodeAdapter {
    fn get_grpc_address(&self) -> Option<(String, u16)> {
        self.get_grpc_address()
    }

    fn set_grpc_address(&mut self, grpc_address: String) -> Result<(), anyhow::Error> {
        self.set_grpc_address(grpc_address)
    }

    fn get_service(&self) -> Option<NodeAdapterService> {
        self.get_service(self.consensus_manager.clone())
    }

    fn get_http_api_url(&self) -> String {
        let network = Network::get_current_or_user_setting_or_default();
        let http_api_url = match network {
            Network::MainNet => "https://rpc.tari.com",
            Network::StageNet => "https://rpc.stagenet.tari.com",
            Network::NextNet => "https://rpc.nextnet.tari.com",
            Network::LocalNet => "http://127.0.0.1:18142",
            Network::Igor => "https://rpc.igor.tari.com",
            Network::Esmeralda => "https://rpc.esmeralda.tari.com",
        };
        http_api_url.to_string()
    }

    fn use_tor(&mut self, use_tor: bool) {
        self.use_tor = use_tor;
    }

    fn set_ab_group(&mut self, ab_group: ABTestSelector) {
        self.ab_group = ab_group;
    }

    fn set_tor_control_port(
        &mut self,
        _tor_control_port: Option<u16>,
        _cookie_path: Option<PathBuf>,
    ) {
        log::info!(target: LOG_TARGET_APP_LOGIC, "RemoteNodeAdapter doesn't use tor_control_port");
    }

    async fn get_connection_details(
        &self,
    ) -> Result<(Option<RistrettoPublicKey>, String), anyhow::Error> {
        Ok((None, self.get_http_api_url()))
    }
}

impl ProcessAdapter for RemoteNodeAdapter {
    type StatusMonitor = NodeStatusMonitor;
    type ProcessInstance = NullProcessInstance;

    fn spawn_inner(
        &self,
        _base_folder: PathBuf,
        _config_folder: PathBuf,
        _log_folder: PathBuf,
        _binary_version_path: PathBuf,
        _is_first_start: bool,
    ) -> Result<(Self::ProcessInstance, Self::StatusMonitor), anyhow::Error> {
        let inner_shutdown = Shutdown::new();
        let grpc_address = self
            .get_grpc_address()
            .ok_or_else(|| anyhow::anyhow!("GRPC address not set"))?;
        let address = if grpc_address.0.starts_with("http") {
            format!("{}:{}", grpc_address.0, grpc_address.1)
        } else {
            format!("http://{}:{}", grpc_address.0, grpc_address.1)
        };
        Ok((
            NullProcessInstance {
                shutdown: inner_shutdown,
            },
            NodeStatusMonitor::new(
                NodeType::Remote,
                NodeAdapterService::new(
                    address,
                    self.get_http_api_url(),
                    Network::get_current_or_user_setting_or_default(),
                    1,
                    self.consensus_manager.clone(),
                ),
                self.status_broadcast.clone(),
                Arc::new(AtomicU64::new(0)),
                None, // Used only by Local Node
            ),
        ))
    }

    fn name(&self) -> &str {
        "remote_minotari_node"
    }

    fn pid_file_name(&self) -> &str {
        "remote_node_pid"
    }
}

pub struct NullProcessInstance {
    shutdown: Shutdown,
}

#[async_trait]
impl ProcessInstanceTrait for NullProcessInstance {
    fn ping(&self) -> bool {
        true
    }
    async fn start(&mut self, _task_trakcer: TaskTracker) -> Result<(), anyhow::Error> {
        // Reset like a real process instance, or the watcher treats the node as shutting down
        // after its first restart and never handles another unhealthy streak.
        self.shutdown = Shutdown::new();
        Ok(())
    }

    async fn stop(&mut self) -> Result<i32, anyhow::Error> {
        self.shutdown.trigger();
        Ok(0)
    }

    fn is_shutdown_triggered(&self) -> bool {
        self.shutdown.is_triggered()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tari_transaction_components::consensus::ConsensusManagerBuilder;

    fn test_adapter() -> RemoteNodeAdapter {
        let (tx, _rx) = watch::channel(BaseNodeStatus::default());
        let consensus = ConsensusManagerBuilder::new(Network::Esmeralda).build();
        RemoteNodeAdapter::new(tx, consensus)
    }

    #[tokio::test]
    async fn start_after_stop_clears_the_shutdown_latch() {
        let mut instance = NullProcessInstance {
            shutdown: Shutdown::new(),
        };
        instance.stop().await.expect("stop succeeds");
        assert!(instance.is_shutdown_triggered());
        instance
            .start(TaskTracker::new())
            .await
            .expect("start succeeds");
        assert!(!instance.is_shutdown_triggered());
    }

    #[test]
    fn unschemed_host_and_port_preserves_custom_and_tls_ports() {
        let mut adapter = test_adapter();
        adapter
            .set_grpc_address("192.168.1.50:18142".to_string())
            .expect("custom port should parse");
        assert_eq!(
            adapter.get_grpc_address(),
            Some(("http://192.168.1.50".to_string(), 18142))
        );

        adapter
            .set_grpc_address("grpc.tari.com:443".to_string())
            .expect("tls port should parse");
        assert_eq!(
            adapter.get_grpc_address(),
            Some(("https://grpc.tari.com".to_string(), 443))
        );

        adapter
            .set_grpc_address("example.com:80".to_string())
            .expect("port 80 should parse");
        assert_eq!(
            adapter.get_grpc_address(),
            Some(("http://example.com".to_string(), 80))
        );

        adapter
            .set_grpc_address("[::1]:18142".to_string())
            .expect("unschemed bracketed ipv6 should parse");
        assert_eq!(
            adapter.get_grpc_address(),
            Some(("http://[::1]".to_string(), 18142))
        );
    }

    #[test]
    fn schemed_default_port_uppercase_trailing_slash_and_ipv6_parse_cleanly() {
        let mut adapter = test_adapter();
        adapter
            .set_grpc_address("https://grpc.tari.com".to_string())
            .expect("https default port should resolve to 443");
        assert_eq!(
            adapter.get_grpc_address(),
            Some(("https://grpc.tari.com".to_string(), 443))
        );

        adapter
            .set_grpc_address("  HTTPS://Example.COM:443/  ".to_string())
            .expect("uppercase scheme and trailing slash should parse");
        assert_eq!(
            adapter.get_grpc_address(),
            Some(("https://example.com".to_string(), 443))
        );

        adapter
            .set_grpc_address("http://[::1]:18142".to_string())
            .expect("bracketed ipv6 endpoint should parse");
        assert_eq!(
            adapter.get_grpc_address(),
            Some(("http://[::1]".to_string(), 18142))
        );
    }

    #[test]
    fn malformed_or_unsupported_grpc_addresses_fail_without_panicking_or_mutating() {
        let mut adapter = test_adapter();
        adapter
            .set_grpc_address("https://grpc.tari.com:443".to_string())
            .expect("valid baseline");

        for invalid in [
            "",
            "   ",
            "grpc.tari.com",
            "httpx://grpc.tari.com:443",
            "ftp://grpc.tari.com:21",
            "http://127.0.0.1:0",
            "127.0.0.1:0",
            "https://user:pass@grpc.tari.com:443",
            "https://grpc.tari.com:443/v1",
            "https://grpc.tari.com:443?foo=bar",
            "https://grpc.tari.com:443#frag",
        ] {
            assert!(
                adapter.set_grpc_address(invalid.to_string()).is_err(),
                "expected {invalid:?} to be rejected"
            );
            assert_eq!(
                adapter.get_grpc_address(),
                Some(("https://grpc.tari.com".to_string(), 443)),
                "rejected input {invalid:?} must not clobber existing endpoint"
            );
        }
    }
}
