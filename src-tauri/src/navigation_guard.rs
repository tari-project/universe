// Copyright 2026. The Tari Project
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

use std::net::Ipv4Addr;

use log::warn;
use tauri::{
    Runtime, Url,
    plugin::{Builder, TauriPlugin},
};
use url::Host;

use crate::LOG_TARGET_APP_LOGIC;

/// Vite development server port configured under `build.devUrl` in `tauri.conf.json`.
const DEV_SERVER_PORT: u16 = 1420;

/// Hosted swaps page domain embedded by `Swap.tsx` (`https://tari.com/swaps`).
const SWAPS_DOMAIN: &str = "tari.com";

/// Registers the webview navigation guard plugin. Tauri does not identify the navigating frame
/// here, so macOS/Linux must also allow the origins of embedded swaps and tapplet pages. Those
/// iframes are sandboxed without top-navigation permission in the frontend.
pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("navigation-guard")
        .on_navigation(|webview, url| {
            let allowed = is_allowed_navigation(url);
            if !allowed {
                warn!(
                    target: LOG_TARGET_APP_LOGIC,
                    "Blocked disallowed webview navigation in window '{}' to {}",
                    webview.label(),
                    redact_url_for_log(url),
                );
            }
            allowed
        })
        .build()
}

fn is_allowed_navigation(url: &Url) -> bool {
    is_allowed_navigation_for(
        url,
        cfg!(debug_assertions),
        cfg!(any(target_os = "macos", target_os = "linux")),
    )
}

/// Evaluates whether `url` is permitted in the Tauri webview.
///
/// - Always allows the bundled app origins (`tauri://localhost` and `https://tauri.localhost`).
/// - Allows the Vite dev server (`http://localhost:1420`) only when `is_debug_build` is `true`.
/// - On macOS (`WKWebView`) and Linux (`WebKitGTK`), `on_navigation` also fires for `<iframe>`
///   loads (`allow_iframe_origins == true`), so the swaps origin (`https://tari.com`) and the
///   local loopback tapplet server (`http://127.0.0.1:<port>`) are allowed there. The iframe
///   sandbox attributes prevent those pages from navigating the main frame to an allowed URL.
fn is_allowed_navigation_for(url: &Url, is_debug_build: bool, allow_iframe_origins: bool) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }

    if is_app_origin(url) {
        return true;
    }

    if is_debug_build && is_dev_server_origin(url) {
        return true;
    }

    if allow_iframe_origins && (is_swaps_origin(url) || is_local_tapplet_server_origin(url)) {
        return true;
    }

    false
}

fn is_app_origin(url: &Url) -> bool {
    if url.port().is_some() {
        return false;
    }

    match (url.scheme(), url.host()) {
        ("tauri", Some(Host::Domain(host))) => host.eq_ignore_ascii_case("localhost"),
        ("https", Some(Host::Domain(host))) => host.eq_ignore_ascii_case("tauri.localhost"),
        _ => false,
    }
}

fn is_dev_server_origin(url: &Url) -> bool {
    url.scheme() == "http"
        && url.port() == Some(DEV_SERVER_PORT)
        && matches!(url.host(), Some(Host::Domain(host)) if host.eq_ignore_ascii_case("localhost"))
}

fn is_swaps_origin(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && matches!(url.host(), Some(Host::Domain(host)) if host.eq_ignore_ascii_case(SWAPS_DOMAIN))
}

fn is_local_tapplet_server_origin(url: &Url) -> bool {
    url.scheme() == "http"
        && matches!(url.host(), Some(Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST)
        && matches!(url.port(), Some(port) if port > 0)
}

/// Formats only `<scheme>://<host>[:<port>]` (or `<scheme>:` for opaque URLs) so paths,
/// query tokens, fragments, and embedded credentials never reach application logs.
fn redact_url_for_log(url: &Url) -> String {
    match (url.host(), url.port()) {
        (Some(host), Some(port)) => format!("{}://{host}:{port}", url.scheme()),
        (Some(host), None) => format!("{}://{host}", url.scheme()),
        (None, _) => format!("{}:", url.scheme()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Url {
        Url::parse(raw).expect("valid test URL")
    }

    #[test]
    fn allows_bundled_app_origins_across_all_modes_and_platforms() {
        for raw in [
            "tauri://localhost",
            "tauri://localhost/",
            "tauri://localhost/index.html",
            "tauri://localhost/wallet?tab=l2#history",
            "https://tauri.localhost",
            "https://tauri.localhost/",
            "https://tauri.localhost/assets/index.js",
        ] {
            let url = parse(raw);
            assert!(
                is_allowed_navigation_for(&url, false, false),
                "expected {raw} to be allowed in Windows release mode"
            );
            assert!(
                is_allowed_navigation_for(&url, false, true),
                "expected {raw} to be allowed in macOS/Linux release mode"
            );
            assert!(
                is_allowed_navigation_for(&url, true, false),
                "expected {raw} to be allowed in debug mode"
            );
        }
    }

    #[test]
    fn rejects_downgraded_lookalike_or_credentialed_app_origins() {
        for raw in [
            "http://tauri.localhost/",
            "https://tauri.localhost:8443/",
            "tauri://localhost:1420/",
            "https://evil.tauri.localhost/",
            "https://tauri.localhost.evil.example/",
            "tauri://evil.example/",
            "https://user:secret@tauri.localhost/",
            "tauri://user@localhost/",
        ] {
            let url = parse(raw);
            assert!(
                !is_allowed_navigation_for(&url, true, true),
                "expected {raw} to be rejected"
            );
        }
    }

    #[test]
    fn gates_dev_server_origin_strictly_behind_debug_builds() {
        let dev_root = parse("http://localhost:1420/");
        let dev_vite = parse("http://localhost:1420/@vite/client");
        assert!(is_allowed_navigation_for(&dev_root, true, false));
        assert!(is_allowed_navigation_for(&dev_vite, true, true));
        assert!(!is_allowed_navigation_for(&dev_root, false, false));
        assert!(!is_allowed_navigation_for(&dev_root, false, true));

        for wrong_dev in [
            "http://localhost/",
            "http://localhost:3000/",
            "https://localhost:1420/",
            "http://user:pass@localhost:1420/",
        ] {
            let url = parse(wrong_dev);
            assert!(
                !is_allowed_navigation_for(&url, true, true),
                "expected {wrong_dev} to be rejected"
            );
        }
    }

    #[test]
    fn allows_swaps_and_local_tapplet_origins_only_on_subframe_platforms() {
        for raw in [
            "https://tari.com/swaps",
            "https://tari.com/swaps?theme=dark",
            "http://127.0.0.1:49152/",
            "http://127.0.0.1:54321/_next/static/app.js",
        ] {
            let url = parse(raw);
            assert!(
                is_allowed_navigation_for(&url, false, true),
                "expected {raw} to be allowed when iframe navigations fire on_navigation"
            );
            assert!(
                !is_allowed_navigation_for(&url, false, false),
                "expected {raw} to be rejected for main-frame-only platforms"
            );
        }
    }

    #[test]
    fn rejects_external_and_dangerous_schemes_everywhere() {
        for raw in [
            "https://github.com/tari-project/universe/releases/tag/v1.6.24",
            "https://evil.example/",
            "http://tari.com/swaps",
            "https://evil.tari.com/swaps",
            "https://tari.com:8443/swaps",
            "http://127.0.0.1/index.html",
            "https://127.0.0.1:54321/",
            "http://localhost:54321/",
            "http://192.168.1.10:54321/",
            "http://[::1]:54321/",
            "http://admin:secret@127.0.0.1:54321/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<h1>untrusted</h1>",
            "about:blank",
        ] {
            let url = parse(raw);
            assert!(
                !is_allowed_navigation_for(&url, true, true),
                "expected {raw} to be rejected"
            );
        }
    }

    #[test]
    fn redacts_paths_queries_fragments_and_credentials_from_blocked_logs() {
        assert_eq!(
            redact_url_for_log(&parse(
                "https://user:secret@evil.example:8443/oauth/callback?code=abc123#state"
            )),
            "https://evil.example:8443"
        );
        assert_eq!(
            redact_url_for_log(&parse("https://github.com/tari-project/universe/releases")),
            "https://github.com"
        );
        assert_eq!(
            redact_url_for_log(&parse("javascript:alert(document.cookie)")),
            "javascript:"
        );
    }
}
