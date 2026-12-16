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

use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use crate::LOG_TARGET_STATUSES;
use crate::process_adapter::{
    HealthStatus, ProcessAdapter, ProcessInstance, ProcessStartupSpec, StatusMonitor,
};
use crate::utils::file_utils::convert_to_string;
use crate::utils::logging_utils::setup_logging;
use anyhow::{Error, anyhow};
use async_trait::async_trait;
use log::warn;
use rand::rng;
use rand::seq::SliceRandom;
use reqwest::Client;
use serde_json::json;
use tari_common_types::tari_address::TariAddress;
use tari_shutdown::Shutdown;

// Shared HTTP client without automatic gzip/brotli/deflate to prevent mmproxy from
// forwarding compressed encodings to monerod endpoints whose responses mmproxy cannot decompress.
static MMPROXY_HTTP_CLIENT: LazyLock<Client> = LazyLock::new(|| {
    Client::builder()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("Failed to build mmproxy HTTP client")
});

#[derive(Clone, PartialEq, Default)]
pub(crate) struct MergeMiningProxyConfig {
    pub port: u16,
    pub base_node_grpc_address: String,
    pub coinbase_extra: String,
    pub tari_address: TariAddress,
    pub use_monero_fail: bool,
    pub monero_nodes: Vec<String>,
}

#[allow(dead_code)]
impl MergeMiningProxyConfig {
    pub fn set_to_use_base_node(&mut self, grpc_address: String) {
        self.base_node_grpc_address = grpc_address;
    }
}

pub struct MergeMiningProxyAdapter {
    pub config: Option<MergeMiningProxyConfig>,
}

impl MergeMiningProxyAdapter {
    pub fn new() -> Self {
        Self { config: None }
    }
}

impl ProcessAdapter for MergeMiningProxyAdapter {
    type StatusMonitor = MergeMiningProxyStatusMonitor;
    type ProcessInstance = ProcessInstance;

    #[allow(clippy::too_many_lines)]
    fn spawn_inner(
        &self,
        data_dir: PathBuf,
        _config_dir: PathBuf,
        log_dir: PathBuf,
        binary_verison_path: PathBuf,
        _is_first_start: bool,
    ) -> Result<(ProcessInstance, Self::StatusMonitor), Error> {
        let inner_shutdown = Shutdown::new();

        let config = self
            .config
            .as_ref()
            .ok_or_else(|| anyhow!("MergeMiningProxyAdapter config is None"))?;
        if config.port == 0 {
            return Err(anyhow!("MergeMiningProxyAdapter port must be non-zero"));
        }

        let working_dir = data_dir.join("mmproxy");
        std::fs::create_dir_all(&working_dir)?;

        let config_dir = log_dir
            .join("proxy")
            .join("configs")
            .join("log4rs_config_proxy.yml");
        setup_logging(
            &config_dir,
            &log_dir,
            include_str!("../log4rs/proxy_sample.yml"),
        )?;

        let working_dir_string = convert_to_string(working_dir)?;
        let config_dir_string = convert_to_string(config_dir)?;

        let mut args: Vec<String> = vec![
            "-b".to_string(),
            working_dir_string,
            "--non-interactive-mode".to_string(),
            format!("--log-config={config_dir_string}"),
            "-p".to_string(),
            format!(
                "merge_mining_proxy.base_node_grpc_address={}",
                config.base_node_grpc_address
            ),
            "-p".to_string(),
            format!(
                "merge_mining_proxy.listener_address=/ip4/127.0.0.1/tcp/{}",
                config.port
            ),
            "-p".to_string(),
            format!(
                "merge_mining_proxy.coinbase_extra={}",
                config.coinbase_extra
            ),
            "-p".to_string(),
            // TODO: If you leave this out, it does not start. It just halts. Probably an error on the mmproxy noninteractive
            format!(
                "merge_mining_proxy.wallet_payment_address={}",
                config.tari_address.to_base58()
            ),
            "-p".to_string(),
            "merge_mining_proxy.wait_for_initial_sync_at_startup=false".to_string(),
            // Difficulty is checked in p2pool; no need to check it in the merge mining proxy as well.
            "-p".to_string(),
            "merge_mining_proxy.check_tari_difficulty_before_submit=false".to_string(),
            "-p".to_string(),
            format!(
                "merge_mining_proxy.use_dynamic_fail_data={}",
                config.use_monero_fail
            ),
        ];

        let mut shuffled_nodes: Vec<String> = config
            .monero_nodes
            .iter()
            .map(|node| node.trim())
            .filter(|node| !node.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if !shuffled_nodes.is_empty() {
            shuffled_nodes.shuffle(&mut rng());
            args.push("-p".to_string());
            args.push(format!(
                "merge_mining_proxy.monerod_url={}",
                shuffled_nodes.join(",")
            ));
        }

        Ok((
            ProcessInstance {
                shutdown: inner_shutdown,
                handle: None,
                startup_spec: ProcessStartupSpec {
                    file_path: binary_verison_path,
                    envs: None,
                    args,
                    data_dir,
                    pid_file_name: self.pid_file_name().to_string(),
                    name: self.name().to_string(),
                    output_sink: None,
                },
            },
            MergeMiningProxyStatusMonitor {
                json_rpc_port: config.port,
            },
        ))
    }

    fn name(&self) -> &str {
        "minotari_merge_mining_proxy"
    }

    fn pid_file_name(&self) -> &str {
        "mmproxy_pid"
    }
}

#[derive(Clone)]
pub struct MergeMiningProxyStatusMonitor {
    pub(crate) json_rpc_port: u16,
}

#[async_trait]
impl StatusMonitor for MergeMiningProxyStatusMonitor {
    async fn check_health(&self, _uptime: Duration, timeout_duration: Duration) -> HealthStatus {
        match tokio::time::timeout(timeout_duration, self.get_version()).await {
            Ok(result) => match result {
                Ok(_) => HealthStatus::Healthy,
                Err(e) => {
                    warn!(
                        target: LOG_TARGET_STATUSES,
                        "Failed to get version during health check: {e}"
                    );
                    HealthStatus::Warning
                }
            },
            Err(_) => {
                warn!(
                    target: LOG_TARGET_STATUSES,
                    "Mmproxy Version check timed out after {timeout_duration:?}"
                );
                HealthStatus::Warning
            }
        }
    }
}

impl MergeMiningProxyStatusMonitor {
    #[allow(dead_code)]
    pub async fn get_version(&self) -> Result<String, Error> {
        let rpc_url = format!("http://127.0.0.1:{}/json_rpc", self.json_rpc_port);
        let request_body = json!({
            "jsonrpc": "2.0",
            "id": "0",
            "method": "get_version",
            "params": {}
        });

        let response = MMPROXY_HTTP_CLIENT
            .post(rpc_url)
            .json(&request_body)
            .send()
            .await?;

        if response.status().is_success() {
            let response_text = response.text().await?;
            validate_version_json_rpc(&response_text)?;
            Ok(response_text)
        } else {
            Err(anyhow!("Failed to get version: {}", response.status()))
        }
    }
}

fn validate_version_json_rpc(response_text: &str) -> Result<(), Error> {
    let response_json: serde_json::Value = serde_json::from_str(response_text)?;
    if response_json.get("error").is_some_and(|err| !err.is_null()) {
        return Err(anyhow!(
            "Failed to get version Jsonrpc error: {response_text}"
        ));
    }
    if response_json
        .get("result")
        .is_none_or(serde_json::Value::is_null)
    {
        return Err(anyhow!("Failed to get version: {response_text}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    use super::*;

    #[tokio::test]
    async fn mm_proxy_get_version_accepts_null_error_and_rejects_null_result() {
        let ok_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/json_rpc"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"jsonrpc":"2.0","id":"0","result":{"version":"1.6.0"},"error":null}"#,
            ))
            .mount(&ok_server)
            .await;

        let ok_monitor = MergeMiningProxyStatusMonitor {
            json_rpc_port: ok_server.address().port(),
        };
        ok_monitor
            .get_version()
            .await
            .expect("JSON-RPC 2.0 response with error:null and non-null result must succeed");

        let null_result_server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/json_rpc"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"jsonrpc":"2.0","id":"0","result":null}"#),
            )
            .mount(&null_result_server)
            .await;

        let null_monitor = MergeMiningProxyStatusMonitor {
            json_rpc_port: null_result_server.address().port(),
        };
        assert!(
            null_monitor.get_version().await.is_err(),
            "JSON-RPC response with result:null must fail health check"
        );
    }

    #[test]
    fn mm_proxy_spawn_rejects_zero_port_and_omits_empty_monerod_url() {
        let dir = tempfile::tempdir().expect("tempdir");
        let zero_port_adapter = MergeMiningProxyAdapter {
            config: Some(MergeMiningProxyConfig {
                port: 0,
                base_node_grpc_address: "127.0.0.1:18142".to_string(),
                coinbase_extra: "extra".to_string(),
                tari_address: TariAddress::default(),
                use_monero_fail: true,
                monero_nodes: vec![],
            }),
        };
        assert!(
            zero_port_adapter
                .spawn_inner(
                    dir.path().join("data"),
                    dir.path().join("cfg"),
                    dir.path().join("logs"),
                    dir.path().join("mmproxy"),
                    true,
                )
                .is_err(),
            "spawn_inner must reject port 0"
        );

        let empty_nodes_adapter = MergeMiningProxyAdapter {
            config: Some(MergeMiningProxyConfig {
                port: 18081,
                base_node_grpc_address: "127.0.0.1:18142".to_string(),
                coinbase_extra: "extra".to_string(),
                tari_address: TariAddress::default(),
                use_monero_fail: true,
                monero_nodes: vec!["   ".to_string()],
            }),
        };
        let (instance, _) = empty_nodes_adapter
            .spawn_inner(
                dir.path().join("data2"),
                dir.path().join("cfg2"),
                dir.path().join("logs2"),
                dir.path().join("mmproxy"),
                true,
            )
            .expect("valid port should build ProcessInstance");
        assert!(
            !instance
                .startup_spec
                .args
                .iter()
                .any(|arg| arg.starts_with("merge_mining_proxy.monerod_url=")),
            "blank monero_nodes must not pass empty merge_mining_proxy.monerod_url="
        );
    }
}
