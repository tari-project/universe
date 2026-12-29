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

use crate::{
    LOG_TARGET_STATUSES,
    mining::pools::{PoolStatus, adapters::PoolApiAdapter},
    requests::clients::http_client::HttpClient,
};
use log::info;
use serde::{Deserialize, Serialize};

const MICRO_XTM_PER_XTM: f64 = 1_000_000.0;

#[derive(Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct KryptexPoolStatusResponseBody {
    #[serde(deserialize_with = "deserialize_f64_or_zero")]
    pub total: f64,
    #[serde(deserialize_with = "deserialize_f64_or_zero")]
    pub unconfirmed: f64,
    #[serde(deserialize_with = "deserialize_f64_or_zero")]
    pub confirmed: f64,
    #[serde(deserialize_with = "deserialize_f64_or_zero")]
    pub threshold: f64,
    #[serde(deserialize_with = "deserialize_f64_or_zero")]
    pub reached_pct: f64,
    pub last_active: Option<u64>,
}

fn deserialize_f64_or_zero<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or(0.0))
}

fn xtm_to_micro_f64(xtm: f64) -> f64 {
    if xtm.is_finite() && xtm > 0.0 {
        (xtm * MICRO_XTM_PER_XTM).round()
    } else {
        0.0
    }
}

#[allow(clippy::cast_possible_truncation)]
fn xtm_to_micro_u64(xtm: f64) -> u64 {
    let micro = xtm_to_micro_f64(xtm);
    if micro >= u64::MAX as f64 {
        u64::MAX
    } else {
        micro as u64
    }
}

#[derive(Clone, Debug)]
pub struct KryptexPoolAdapter {
    name: String,
    stats_url: String,
}

impl KryptexPoolAdapter {
    pub fn new(name: String, stats_url: String) -> Self {
        Self { name, stats_url }
    }
}

impl PoolApiAdapter for KryptexPoolAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    fn convert_api_data(&self, data: &str) -> Result<PoolStatus, anyhow::Error> {
        let response: KryptexPoolStatusResponseBody = serde_json::from_str(data)?;
        let pool_status = PoolStatus {
            accepted_shares: 0, // Kryptex API does not provide this info
            unpaid: xtm_to_micro_f64(response.total),
            balance: 0.0, // Kryptex API does not provide this info
            min_payout: xtm_to_micro_u64(response.threshold),
        };
        Ok(pool_status)
    }

    async fn request_pool_status(&self, address: String) -> Result<PoolStatus, anyhow::Error> {
        let url = self
            .stats_url
            .replace("%TARI_ADDRESS%", &urlencoding::encode(&address));
        info!(target: LOG_TARGET_STATUSES, "Requesting Kryptex pool status from: {url}");
        let pool_status_response = HttpClient::with_retries(3).send_get_request(&url).await?;
        let response_text = pool_status_response.text().await?;
        let pool_status = self.convert_api_data(response_text.as_str())?;
        Ok(pool_status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kryptex_handles_null_last_active_and_rounds_micro_xtm_without_truncation() {
        let adapter = KryptexPoolAdapter::new(
            "KryptexPoolRANDOMX".to_string(),
            "http://127.0.0.1/balance/%TARI_ADDRESS%".to_string(),
        );

        let new_miner = r#"{
            "total": 0.0,
            "unconfirmed": 0.0,
            "confirmed": 0.0,
            "threshold": 20.0,
            "reached_pct": 0.0,
            "last_active": null
        }"#;
        let initial = adapter
            .convert_api_data(new_miner)
            .expect("new Kryptex miner with null last_active should deserialize");
        assert_eq!(initial.min_payout, 20_000_000);
        assert!((initial.unpaid - 0.0).abs() < f64::EPSILON);

        // In IEEE-754 f64, 0.29 * 1_000_000.0 == 289_999.99999999994; raw `as u64` truncates to 289_999.
        let fractional = r#"{
            "total": 0.29,
            "unconfirmed": 0.09,
            "confirmed": 0.20,
            "threshold": 0.29,
            "reached_pct": 100.0,
            "last_active": 1700000000
        }"#;
        let rounded = adapter
            .convert_api_data(fractional)
            .expect("fractional XTM response should deserialize");
        assert_eq!(rounded.min_payout, 290_000);
        assert!((rounded.unpaid - 290_000.0).abs() < f64::EPSILON);

        let negative = r#"{"total": -0.5, "threshold": -1.0}"#;
        let clamped = adapter
            .convert_api_data(negative)
            .expect("partial negative response should clamp cleanly");
        assert_eq!(clamped.min_payout, 0);
        assert!((clamped.unpaid - 0.0).abs() < f64::EPSILON);
    }
}
