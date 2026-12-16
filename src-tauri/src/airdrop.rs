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

use anyhow::anyhow;
use der::Encode;
use der::asn1::{BitString, ObjectIdentifier};
use jsonwebtoken::dangerous::insecure_decode;
use log::{error, info, warn};
use ring::signature::{Ed25519KeyPair, KeyPair};
use ring_compat::pkcs8::SubjectPublicKeyInfo;
use ring_compat::pkcs8::spki::AlgorithmIdentifier;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use tari_common::configuration::Network;
use tauri::{AppHandle, Manager};

use crate::LOG_TARGET_APP_LOGIC;
use crate::{
    UniverseAppState,
    app_in_memory_config::AppInMemoryConfig,
    configs::{config_core::ConfigCore, trait_config::ConfigImpl},
    internal_wallet::InternalWallet,
    tasks_tracker::TasksTrackers,
};

const AIRDROP_WEBSOCKET_CRYPTO_KEY: &str = env!("AIRDROP_WEBSOCKET_CRYPTO_KEY");

#[derive(Debug, Deserialize, Serialize)]
pub struct AirdropAccessToken {
    pub exp: u64,
    pub iat: i32,
    pub id: String,
    pub provider: String,
    pub role: String,
    pub scope: String,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AirdropMinedBlockMessage {
    pub wallet_view_key_hashed: String,
    pub app_id: String,
    pub block_height: u64,
}

pub fn decode_jwt_claims(t: &str) -> Option<AirdropAccessToken> {
    match insecure_decode::<AirdropAccessToken>(t) {
        Ok(data) => Some(data.claims),
        Err(e) => {
            warn!(target: LOG_TARGET_APP_LOGIC,"Error decoding access token: {e:?}");
            None
        }
    }
}

pub fn decode_jwt_claims_without_exp(t: &str) -> Option<AirdropAccessToken> {
    match insecure_decode::<AirdropAccessToken>(t) {
        Ok(data) => Some(data.claims),
        Err(e) => {
            warn!(target: LOG_TARGET_APP_LOGIC,"Error decoding access token without exp: {e:?}");
            None
        }
    }
}

pub async fn validate_jwt(airdrop_access_token: Option<String>) -> Option<String> {
    airdrop_access_token.and_then(|t| {
        let claims = decode_jwt_claims(&t);

        let now = std::time::SystemTime::now();
        let now_unix = now
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        if let Some(claims) = claims {
            if claims.exp < now_unix {
                warn!(target: LOG_TARGET_APP_LOGIC,"Access token has expired");
                None
            } else {
                Some(t)
            }
        } else {
            None
        }
    })
}

pub async fn get_wallet_view_key_hashed() -> String {
    let view_private_key = InternalWallet::tari_wallet_details()
        .await
        .map(|details| details.view_private_key_hex.reveal().to_string())
        .unwrap_or_default();
    hex::encode(Sha256::digest(view_private_key))
}

pub async fn send_new_block_mined(app: AppHandle, block_height: u64) {
    TasksTrackers::current().wallet_phase.get_task_tracker().await.spawn(async move {
        let app_in_config_memory = app.state::<UniverseAppState>().in_memory_config.clone();
        let base_url = app_in_config_memory.read().await.airdrop_api_url.clone();
        drop(app_in_config_memory);
        let config = ConfigCore::content().await;
        let app_id = config.anon_id().to_string();

        let hashed_view_private_key = get_wallet_view_key_hashed().await;

        let client = reqwest::Client::new();
        let url = format!("{base_url}/miner/mined-block");
        let message = AirdropMinedBlockMessage {
            wallet_view_key_hashed: hashed_view_private_key,
            app_id,
            block_height
        };
        if let Ok(response) = client
            .post(url)
            .json(&message)
            .send()
            .await
            .inspect_err(|e| {
                error!(target: LOG_TARGET_APP_LOGIC,"error at sending newly mined block to /miner/mined-block {e}");
            })
        {
            let status = response.status();
            if status.is_success() {
                info!(target:LOG_TARGET_APP_LOGIC," successfully sent newly mined block data to /miner/mined-block");
            } else {
                error!(target:LOG_TARGET_APP_LOGIC,"error at sending to /miner/mined-block {:?}",response.text().await);
            }
        }
    });
}

pub fn get_websocket_key() -> anyhow::Result<Ed25519KeyPair> {
    let decoded_str = hex::decode(AIRDROP_WEBSOCKET_CRYPTO_KEY)?;
    match Ed25519KeyPair::from_pkcs8_maybe_unchecked(&decoded_str) {
        Ok(key) => Ok(key),
        Err(e) => Err(anyhow!(e.to_string())),
    }
}

pub fn get_der_encode_pub_key(key_pair: &Ed25519KeyPair) -> anyhow::Result<String> {
    let pub_key_bytes = key_pair.public_key().as_ref();

    let algorithm_identifier: AlgorithmIdentifier<()> = AlgorithmIdentifier {
        oid: ObjectIdentifier::new("1.3.101.112").map_err(|e| anyhow::anyhow!(e.to_string()))?,
        parameters: None, // No parameters for Ed25519
    };

    let subject_public_key =
        BitString::from_bytes(pub_key_bytes).map_err(|e| anyhow::anyhow!(e.to_string()))?;

    let spki = SubjectPublicKeyInfo {
        algorithm: algorithm_identifier,
        subject_public_key,
    };

    let der_encoded = spki.to_der().map_err(|e| anyhow::anyhow!(e.to_string()))?;
    Ok(hex::encode(der_encoded))
}

pub struct CachedWsKey {
    pub key: Ed25519KeyPair,
    pub pub_key: String,
}

static CACHED_WS_KEY: LazyLock<Result<CachedWsKey, String>> = LazyLock::new(|| {
    let key = get_websocket_key().map_err(|e| format!("Failed to load Ed25519 key: {e}"))?;
    let pub_key = get_der_encode_pub_key(&key)
        .map_err(|e| format!("Failed to encode DER SPKI public key: {e}"))?;
    Ok(CachedWsKey { key, pub_key })
});

pub fn get_cached_ws_key() -> Result<&'static CachedWsKey, &'static str> {
    match &*CACHED_WS_KEY {
        Ok(cached) => Ok(cached),
        Err(e) => {
            warn!(target: LOG_TARGET_APP_LOGIC, "error ws key handling: {e}");
            Err("sign_ws_data: error ws key handling")
        }
    }
}

/// Fire-and-forget report of a node-accepted burn so pre-launch burns can be counted; advisory, the backend verifies on chain.
pub async fn report_burn(mut body: serde_json::Value) {
    // Untracked on purpose: wallet-phase shutdown waits for tracked tasks, and this advisory
    // report must never delay the user.
    tauri::async_runtime::spawn(async move {
        let config = ConfigCore::content().await;
        if !*config.allow_telemetry() {
            return;
        }
        body["appId"] = config.anon_id().clone().into();
        body["version"] = env!("CARGO_PKG_VERSION").into();
        body["network"] = Network::get_current_or_user_setting_or_default()
            .as_key_str()
            .into();
        let url = format!(
            "{}/miner/burns",
            AppInMemoryConfig::default().airdrop_api_url
        );
        let mut request = reqwest::Client::new()
            .post(url)
            .timeout(std::time::Duration::from_secs(10))
            .json(&body);
        if let Some(token) = validate_jwt(config.airdrop_tokens().clone().map(|t| t.token)).await {
            request = request.bearer_auth(token);
        }
        match request.send().await.and_then(|r| r.error_for_status()) {
            Ok(_) => info!(target: LOG_TARGET_APP_LOGIC, "Burn reported"),
            Err(e) => warn!(target: LOG_TARGET_APP_LOGIC, "Burn report failed: {e}"),
        }
    });
}

/// Enabled feature flags from the public `GET {airdrop_api_url}/features`, the same
/// request and response (`{ "features": [..] }`) the frontend's `fetchFeatures` reads.
/// Any transport error, timeout, non-2xx status or body without a `features` list is an
/// error, never an empty list.
pub async fn fetch_enabled_features(timeout: std::time::Duration) -> anyhow::Result<Vec<String>> {
    #[derive(Deserialize)]
    struct FeaturesResponse {
        features: Vec<String>,
    }

    let url = format!("{}/features", AppInMemoryConfig::default().airdrop_api_url);
    let response = reqwest::Client::new()
        .get(url)
        .timeout(timeout)
        .header(
            "X-Requested-With",
            concat!("TariUniverse/", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await?
        .error_for_status()?;
    Ok(response.json::<FeaturesResponse>().await?.features)
}
