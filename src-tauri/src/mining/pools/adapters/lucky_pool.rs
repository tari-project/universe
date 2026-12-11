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

// LuckyPool API can return field values as strings, integers, floats, or null.
#[derive(Serialize, Deserialize, Debug)]
pub enum LuckyPoolNumber {
    String(String),
    Number(u64),
}

impl Default for LuckyPoolNumber {
    fn default() -> Self {
        LuckyPoolNumber::Number(0)
    }
}

impl std::fmt::Display for LuckyPoolNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LuckyPoolNumber::String(s) => write!(f, "{s}"),
            LuckyPoolNumber::Number(n) => write!(f, "{n}"),
        }
    }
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

fn parse_numeric_str(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if let Ok(n) = trimmed.parse::<u64>() {
        return Some(n);
    }
    trimmed.parse::<f64>().ok().map(f64_to_u64_clamped)
}

impl LuckyPoolNumber {
    pub fn get_number(&self) -> u64 {
        match self {
            LuckyPoolNumber::String(s) => parse_numeric_str(s).unwrap_or(0),
            LuckyPoolNumber::Number(n) => *n,
        }
    }
}

fn parse_lucky_pool_number<'de, D>(deserializer: D) -> Result<LuckyPoolNumber, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::{self, Visitor};
    use std::fmt;

    struct LuckyPoolNumberVisitor;

    impl Visitor<'_> for LuckyPoolNumberVisitor {
        type Value = LuckyPoolNumber;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a string, number, or null")
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            if let Some(n) = parse_numeric_str(value) {
                Ok(LuckyPoolNumber::Number(n))
            } else {
                Ok(LuckyPoolNumber::String(value.to_string()))
            }
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(LuckyPoolNumber::Number(value))
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(LuckyPoolNumber::Number(u64::try_from(value).unwrap_or(0)))
        }

        fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(LuckyPoolNumber::Number(f64_to_u64_clamped(value)))
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(LuckyPoolNumber::Number(0))
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(LuckyPoolNumber::Number(0))
        }
    }

    deserializer.deserialize_any(LuckyPoolNumberVisitor)
}

#[derive(Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct LuckyPoolStats {
    #[serde(
        rename = "rejectedShares",
        deserialize_with = "parse_lucky_pool_number"
    )]
    pub rejected_shares: LuckyPoolNumber,
    #[serde(
        rename = "acceptedShares",
        deserialize_with = "parse_lucky_pool_number"
    )]
    pub accepted_shares: LuckyPoolNumber,
    #[serde(deserialize_with = "parse_lucky_pool_number")]
    pub paid: LuckyPoolNumber,
    #[serde(
        rename = "paymentThreshold",
        deserialize_with = "parse_lucky_pool_number"
    )]
    pub payment_threshold: LuckyPoolNumber,
    #[serde(deserialize_with = "parse_lucky_pool_number")]
    pub unlocked: LuckyPoolNumber,
    #[serde(deserialize_with = "parse_lucky_pool_number")]
    pub locked: LuckyPoolNumber,
}

#[derive(Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct LuckyPoolStatusResponseBody {
    pub stats: LuckyPoolStats,
}

#[derive(Clone, Debug)]
pub struct LuckyPoolAdapter {
    name: String,
    stats_url: String,
}

impl LuckyPoolAdapter {
    pub fn new(name: String, stats_url: String) -> Self {
        Self { stats_url, name }
    }
}

impl PoolApiAdapter for LuckyPoolAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    fn convert_api_data(&self, data: &str) -> Result<PoolStatus, anyhow::Error> {
        // For first time users, LuckyPool may return "Address not found" if the address has no mining history.
        // In this case, we return a default PoolStatus with all fields set to zero.
        if data.to_ascii_lowercase().contains("address not found") {
            return Ok(PoolStatus::default());
        }

        let converted_data: LuckyPoolStatusResponseBody = serde_json::from_str(data)?;
        let unpaid_micro = u128::from(converted_data.stats.unlocked.get_number())
            + u128::from(converted_data.stats.locked.get_number());
        let pool_status = PoolStatus {
            accepted_shares: converted_data.stats.accepted_shares.get_number(),
            unpaid: unpaid_micro as f64,
            balance: converted_data.stats.paid.get_number() as f64,
            min_payout: converted_data.stats.payment_threshold.get_number(),
        };
        Ok(pool_status)
    }

    async fn request_pool_status(&self, address: String) -> Result<PoolStatus, anyhow::Error> {
        let url = self
            .stats_url
            .replace("%TARI_ADDRESS%", &urlencoding::encode(&address));
        info!(target: LOG_TARGET_STATUSES, "Requesting lucky pool status from: {url}");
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
    fn lucky_pool_handles_null_float_signed_and_whitespace_numbers() {
        let adapter = LuckyPoolAdapter::new(
            "LuckyPoolRANDOMX".to_string(),
            "http://127.0.0.1/stats?address=%TARI_ADDRESS%".to_string(),
        );
        let payload = r#"{
            "stats": {
                "rejectedShares": 0,
                "acceptedShares": " 42 ",
                "paid": null,
                "paymentThreshold": 2000000.0,
                "unlocked": " 1250000 ",
                "locked": "750000.0"
            }
        }"#;

        let status = adapter
            .convert_api_data(payload)
            .expect("LuckyPool stats with null, float, and padded strings should parse");
        assert_eq!(status.accepted_shares, 42);
        assert_eq!(status.min_payout, 2_000_000);
        assert!((status.unpaid - 2_000_000.0).abs() < f64::EPSILON);
        assert!((status.balance - 0.0).abs() < f64::EPSILON);
    }

    #[test]
    fn lucky_pool_unpaid_addition_does_not_overflow_u64() {
        let adapter = LuckyPoolAdapter::new(
            "LuckyPoolC29".to_string(),
            "http://127.0.0.1/stats?address=%TARI_ADDRESS%".to_string(),
        );
        let payload = format!(
            r#"{{"stats":{{"unlocked":{},"locked":1000,"paid":0,"paymentThreshold":2000000,"acceptedShares":1,"rejectedShares":0}}}}"#,
            u64::MAX
        );

        let status = adapter
            .convert_api_data(&payload)
            .expect("large unlocked + locked values must not panic on u64 addition");
        assert!(status.unpaid.is_finite() && status.unpaid >= u64::MAX as f64);
    }
}
