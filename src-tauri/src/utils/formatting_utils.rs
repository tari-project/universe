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

const HASHRATE_UNITS: [&str; 6] = ["H/s", "kH/s", "MH/s", "GH/s", "TH/s", "PH/s"];
const CURRENCY_SUFFIXES: [&str; 6] = ["", "k", "m", "b", "t", "q"];

fn scale_to_unit_tier(mut value: f64, max_tier: usize) -> (f64, usize) {
    let mut tier = 0;
    while tier < max_tier && (value * 100.0).round() >= 100_000.0 {
        value /= 1000.0;
        tier += 1;
    }
    (value, tier)
}

pub fn format_hashrate(hashrate: f64) -> String {
    if !hashrate.is_finite() || hashrate <= 0.0 {
        return "0.00 H/s".to_string();
    }
    let (scaled, tier) = scale_to_unit_tier(hashrate, HASHRATE_UNITS.len() - 1);
    format!("{scaled:.2} {}", HASHRATE_UNITS[tier])
}

pub fn format_currency(balance: f64, currency: &str) -> String {
    if !balance.is_finite() {
        return format!("0.00 {currency}");
    }
    let abs_balance = balance.abs();
    if (abs_balance * 100.0).round() == 0.0 {
        return format!("0.00 {currency}");
    }
    let sign = if balance.is_sign_negative() { "-" } else { "" };
    let (scaled, tier) = scale_to_unit_tier(abs_balance, CURRENCY_SUFFIXES.len() - 1);
    format!("{sign}{scaled:.2}{} {currency}", CURRENCY_SUFFIXES[tier])
}

#[cfg(test)]
mod tests {
    use super::{format_currency, format_hashrate};

    #[test]
    fn format_hashrate_promotes_boundary_values_and_sanitizes_invalid_floats() {
        assert_eq!(format_hashrate(0.0), "0.00 H/s");
        assert_eq!(format_hashrate(999.994), "999.99 H/s");
        assert_eq!(format_hashrate(999.996), "1.00 kH/s");
        assert_eq!(format_hashrate(999_996.0), "1.00 MH/s");
        assert_eq!(format_hashrate(-12.5), "0.00 H/s");
        assert_eq!(format_hashrate(f64::NAN), "0.00 H/s");
        assert_eq!(format_hashrate(f64::INFINITY), "0.00 H/s");
    }

    #[test]
    fn format_currency_promotes_boundary_values_and_avoids_negative_zero_or_nan() {
        assert_eq!(format_currency(0.0, "XTM"), "0.00 XTM");
        assert_eq!(format_currency(-0.001, "XTM"), "0.00 XTM");
        assert_eq!(format_currency(999.994, "XTM"), "999.99 XTM");
        assert_eq!(format_currency(999.996, "XTM"), "1.00k XTM");
        assert_eq!(format_currency(-999.996, "XTM"), "-1.00k XTM");
        assert_eq!(format_currency(999_996.0, "XTM"), "1.00m XTM");
        assert_eq!(format_currency(f64::NAN, "XTM"), "0.00 XTM");
        assert_eq!(format_currency(f64::INFINITY, "XTM"), "0.00 XTM");
        assert_eq!(format_currency(f64::NEG_INFINITY, "XTM"), "0.00 XTM");
    }
}
