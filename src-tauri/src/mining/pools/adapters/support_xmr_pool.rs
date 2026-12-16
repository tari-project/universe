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

#[derive(Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct SupportXmrPoolStatusResponseBody {
    #[serde(deserialize_with = "deserialize_f64_or_zero")]
    pub hash: f64,
    #[serde(deserialize_with = "deserialize_string_or_empty")]
    pub identifier: String,
    #[serde(rename = "lastHash", deserialize_with = "deserialize_u64_or_zero")]
    pub last_hash: u64,
    #[serde(rename = "totalHashes", deserialize_with = "deserialize_u64_or_zero")]
    pub total_hashes: u64,
    #[serde(rename = "validShares", deserialize_with = "deserialize_u64_or_zero")]
    pub valid_shares: u64,
    #[serde(rename = "invalidShares", deserialize_with = "deserialize_u64_or_zero")]
    pub invalid_shares: u64,
    #[serde(deserialize_with = "deserialize_u64_or_zero")]
    pub expiry: u64,
    #[serde(rename = "amtPaid", deserialize_with = "deserialize_u64_or_zero")]
    pub amt_paid: u64,
    #[serde(rename = "amtDue", deserialize_with = "deserialize_u64_or_zero")]
    pub amt_due: u64,
    #[serde(rename = "txnCount", deserialize_with = "deserialize_u32_or_zero")]
    pub txn_count: u32,
}

#[allow(clippy::cast_possible_truncation)]
fn f64_to_u64_clamped(value: f64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        0
    } else if value >= u64::MAX as f64 {
        u64::MAX
    } else {
        value.round() as u64
    }
}

fn deserialize_f64_or_zero<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    let parsed = match val {
        serde_json::Value::Number(num) => num.as_f64().unwrap_or(0.0),
        serde_json::Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    if parsed.is_finite() && parsed > 0.0 {
        Ok(parsed)
    } else {
        Ok(0.0)
    }
}

fn deserialize_u64_or_zero<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    let parsed = match val {
        serde_json::Value::Number(num) => num
            .as_u64()
            .or_else(|| num.as_f64().map(f64_to_u64_clamped))
            .unwrap_or(0),
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            trimmed
                .parse::<u64>()
                .ok()
                .or_else(|| trimmed.parse::<f64>().ok().map(f64_to_u64_clamped))
                .unwrap_or(0)
        }
        _ => 0,
    };
    Ok(parsed)
}

fn deserialize_u32_or_zero<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let n = deserialize_u64_or_zero(deserializer)?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

fn deserialize_string_or_empty<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug)]
pub struct SupportXmrPoolAdapter {
    name: String,
    stats_url: String,
}

impl SupportXmrPoolAdapter {
    pub fn new(name: String, stats_url: String) -> Self {
        Self { name, stats_url }
    }
}

impl PoolApiAdapter for SupportXmrPoolAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    fn convert_api_data(&self, data: &str) -> Result<PoolStatus, anyhow::Error> {
        let response: SupportXmrPoolStatusResponseBody = serde_json::from_str(data)?;
        let total_balance = u128::from(response.amt_paid) + u128::from(response.amt_due);
        let pool_status = PoolStatus {
            accepted_shares: response.valid_shares,
            unpaid: response.amt_due as f64,
            balance: total_balance as f64,
            min_payout: 0,
        };
        Ok(pool_status)
    }

    async fn request_pool_status(&self, address: String) -> Result<PoolStatus, anyhow::Error> {
        let url = self
            .stats_url
            .replace("%TARI_ADDRESS%", &urlencoding::encode(&address));
        info!(target: LOG_TARGET_STATUSES, "Requesting SupportXMR pool status from: {url}");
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
    fn support_xmr_accepts_float_hashrate_null_last_hash_and_partial_new_miner_stats() {
        let adapter = SupportXmrPoolAdapter::new(
            "SupportXTMPoolRANDOMX".to_string(),
            "http://127.0.0.1/api/miner/%TARI_ADDRESS%/stats".to_string(),
        );

        let active_miner = r#"{
            "hash": 512.75,
            "identifier": "global",
            "lastHash": 1700000100,
            "totalHashes": 987654,
            "validShares": 19,
            "invalidShares": 1,
            "expiry": 1700000900,
            "amtPaid": 2500000,
            "amtDue": 1500000,
            "txnCount": 2
        }"#;
        let status = adapter
            .convert_api_data(active_miner)
            .expect("fractional nodejs-pool hashrate must deserialize");
        assert_eq!(status.accepted_shares, 19);
        assert!((status.unpaid - 1_500_000.0).abs() < f64::EPSILON);
        assert!((status.balance - 4_000_000.0).abs() < f64::EPSILON);

        let new_miner = r#"{
            "amtDue": 0,
            "amtPaid": 0,
            "hash": 0,
            "invalidShares": 0,
            "lastHash": null,
            "totalHashes": 0,
            "txnCount": 0,
            "validShares": 0
        }"#;
        let empty_status = adapter
            .convert_api_data(new_miner)
            .expect("new miner payload without identifier/expiry and null lastHash must parse");
        assert_eq!(empty_status.accepted_shares, 0);
        assert!((empty_status.unpaid - 0.0).abs() < f64::EPSILON);
        assert!((empty_status.balance - 0.0).abs() < f64::EPSILON);

        let empty_obj = adapter
            .convert_api_data("{}")
            .expect("empty JSON object for unknown miner must parse");
        assert_eq!(empty_obj.accepted_shares, 0);
    }
}
