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
    LOG_TARGET_APP_LOGIC,
    tapplets::error::{
        Error::{self, TappletServerError},
        TappletServerError::*,
    },
};

use axum::{
    Router,
    extract::State,
    http::{Request, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use log::{error, info};
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};
use tokio::{select, sync::Mutex};
use tokio_util::sync::CancellationToken;

const TAPPLET_FRAME_ANCESTORS_CSP: &str = "frame-ancestors 'self' tauri://localhost http://tauri.localhost https://tauri.localhost http://localhost:* http://127.0.0.1:*";

type ContentLoader = dyn Fn(&Path, &str) -> std::io::Result<Vec<u8>> + Send + Sync;

#[derive(Clone)]
struct ServerState {
    root: PathBuf,
    loader: Arc<ContentLoader>,
}

static ACTIVE_TAPPLET_SERVERS: LazyLock<Mutex<HashMap<PathBuf, CancellationToken>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub async fn start_tapplet(tapplet_path: PathBuf) -> Result<(String, CancellationToken), Error> {
    info!(target: LOG_TARGET_APP_LOGIC, "Start tapplet path {:?}", tapplet_path);
    crate::executable_integrity::verify_bridge_directory(&tapplet_path)
        .map_err(Error::IntegrityError)?;
    start_serving(tapplet_path.clone(), verified_routes(tapplet_path)).await
}

fn tapplet_slot_key(tapplet_path: &Path) -> PathBuf {
    if let Some(network_dir) = tapplet_path.parent()
        && let Some(family_dir) = network_dir.parent()
        && let Some(tapplets_dir) = family_dir.parent()
        && tapplets_dir.file_name().and_then(|s| s.to_str()) == Some("tapplets")
        && family_dir.file_name().is_some()
    {
        return family_dir
            .canonicalize()
            .unwrap_or_else(|_| family_dir.to_path_buf());
    }
    tapplet_path
        .canonicalize()
        .unwrap_or_else(|_| tapplet_path.to_path_buf())
}

async fn start_serving(
    tapplet_path: PathBuf,
    routes: Router,
) -> Result<(String, CancellationToken), Error> {
    let key = tapplet_slot_key(&tapplet_path);
    // Starts are serialized across tapplets; use per-path locks if the number grows.
    let mut active_servers = ACTIVE_TAPPLET_SERVERS.lock().await;
    active_servers.retain(|_, token| !token.is_cancelled());
    if let Some(prev_token) = active_servers.remove(&key) {
        prev_token.cancel();
    }
    let (address, cancel_token) = serve(routes, 0).await?;
    active_servers.insert(key, cancel_token.clone());
    Ok((address, cancel_token))
}

fn verified_routes(tapplet_path: PathBuf) -> Router {
    routes_with_loader(
        tapplet_path,
        Arc::new(crate::executable_integrity::load_bridge_content),
    )
}

fn routes_with_loader(tapplet_path: PathBuf, loader: Arc<ContentLoader>) -> Router {
    Router::new()
        .fallback(get(serve_verified_file))
        .with_state(ServerState {
            root: tapplet_path,
            loader,
        })
}

fn normalize_request_path(uri_path: &str) -> Result<String, StatusCode> {
    let decoded = urlencoding::decode(uri_path).map_err(|_| StatusCode::BAD_REQUEST)?;
    if decoded.chars().any(char::is_control) {
        return Err(StatusCode::BAD_REQUEST);
    }
    if decoded.contains('\\') {
        return Err(StatusCode::FORBIDDEN);
    }

    let trailing_dir = decoded.is_empty() || decoded.ends_with('/');
    let mut segments = Vec::new();
    for segment in decoded.split('/') {
        if segment.is_empty() {
            continue;
        }
        if segment == "." || segment == ".." {
            return Err(StatusCode::FORBIDDEN);
        }
        segments.push(segment);
    }

    if segments.is_empty() {
        Ok("index.html".to_string())
    } else if trailing_dir {
        Ok(format!("{}/index.html", segments.join("/")))
    } else {
        Ok(segments.join("/"))
    }
}

fn error_response(status: StatusCode) -> axum::response::Response {
    (
        status,
        [
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
    )
        .into_response()
}

async fn serve_verified_file(
    State(state): State<ServerState>,
    request: Request<axum::body::Body>,
) -> axum::response::Response {
    let relative = match normalize_request_path(request.uri().path()) {
        Ok(path) => path,
        Err(status) => return error_response(status),
    };
    match (state.loader)(&state.root, &relative) {
        Ok(bytes) => {
            // Hash and serve the same bytes, including on requests after startup.
            let content_type = mime_guess::from_path(&relative)
                .first_or_octet_stream()
                .to_string();
            (
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                    (
                        header::CONTENT_SECURITY_POLICY,
                        TAPPLET_FRAME_ANCESTORS_CSP.to_string(),
                    ),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                    (header::REFERRER_POLICY, "no-referrer".to_string()),
                ],
                bytes,
            )
                .into_response()
        }
        Err(error) => {
            error!(target: LOG_TARGET_APP_LOGIC, "Bridge content verification failed: {error}");
            error_response(StatusCode::FORBIDDEN)
        }
    }
}

pub async fn serve(app: Router, port: u16) -> Result<(String, CancellationToken), Error> {
    info!(target: LOG_TARGET_APP_LOGIC, "Launch tapplet on port {:?}", port);
    let cancel_token = CancellationToken::new();
    let cancel_token_clone = cancel_token.clone();

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .inspect_err(
            |e| error!(target: LOG_TARGET_APP_LOGIC, "Failed to bind port server error: {e:?}"),
        )
        .map_err(|_| {
            TappletServerError(BindPortError {
                port: addr.to_string(),
            })
        })?;
    let address = listener
        .local_addr()
        .inspect_err(
            |e| error!(target: LOG_TARGET_APP_LOGIC, "Failed to obtain local address error: {e:?}"),
        )
        .map_err(|_| TappletServerError(FailedToObtainLocalAddress))?
        .to_string();

    tauri::async_runtime::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal(cancel_token_clone))
            .await
            .inspect_err(
                |e| error!(target: LOG_TARGET_APP_LOGIC, "Failed to start server error: {e:?}"),
            )
            .map_err(|_| TappletServerError(FailedToStart))
    });
    info!(target: LOG_TARGET_APP_LOGIC, "🚀 The tapplet was launched at the address: {:?}", address);

    Ok((address, cancel_token))
}

async fn shutdown_signal(cancel_token: CancellationToken) {
    select! {
        _ = cancel_token.cancelled() => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_starts_leave_only_one_server_active_for_a_path() {
        let directory = tempfile::tempdir().expect("temporary tapplet directory");
        let path = directory.path().to_path_buf();
        let (first, second) = tokio::join!(
            start_serving(path.clone(), Router::new()),
            start_serving(path.clone(), Router::new())
        );
        let (_, first_token) = first.expect("first server starts");
        let (_, second_token) = second.expect("second server starts");

        assert!(first_token.is_cancelled() ^ second_token.is_cancelled());
        first_token.cancel();
        second_token.cancel();
        ACTIVE_TAPPLET_SERVERS
            .lock()
            .await
            .remove(&tapplet_slot_key(&path));
    }

    #[tokio::test]
    async fn serving_new_bridge_version_or_network_cancels_previous_tapplet_server() {
        let cache = tempfile::tempdir().expect("temporary cache root");
        let v1 = cache.path().join("tapplets/bridge/esmeralda/0.4.9");
        let v2 = cache.path().join("tapplets/bridge/mainnet/0.5.0");
        std::fs::create_dir_all(&v1).expect("create v1");
        std::fs::create_dir_all(&v2).expect("create v2");

        let (_, first_token) = start_serving(v1, Router::new())
            .await
            .expect("start first version");
        assert!(!first_token.is_cancelled());

        let (_, second_token) = start_serving(v2.clone(), Router::new())
            .await
            .expect("start second version");
        assert!(
            first_token.is_cancelled(),
            "starting a newer bridge version or network must cancel the previous tapplet server"
        );
        assert!(!second_token.is_cancelled());
        second_token.cancel();
        ACTIVE_TAPPLET_SERVERS
            .lock()
            .await
            .remove(&tapplet_slot_key(&v2));
    }

    #[tokio::test]
    async fn serve_verified_file_rejects_encoded_nul_and_sets_isolation_headers() {
        let cache = tempfile::tempdir().expect("temporary cache root");
        let bridge_dir = cache.path().join("tapplets/bridge/mainnet/0.4.2");
        std::fs::create_dir_all(&bridge_dir).expect("create bridge dir");

        let routes = routes_with_loader(
            bridge_dir,
            Arc::new(|_root, rel| match rel {
                "index.html" => Ok(b"<!doctype html><title>bridge</title>".to_vec()),
                "_next/static/app.js" => Ok(b"console.log(1);".to_vec()),
                _ => Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "unpinned",
                )),
            }),
        );
        let (addr, cancel) = serve(routes, 0).await.expect("bind tapplet server");
        let client = reqwest::Client::new();

        let nul_resp = client
            .get(format!("http://{addr}/%00index.html"))
            .send()
            .await
            .expect("send nul request");
        assert_eq!(nul_resp.status(), StatusCode::BAD_REQUEST);

        for bad_uri in [
            "/%5c..%5cindex.html",
            "/_next/%2e/static/app.js",
            "/_next/%2e%2e/index.html",
            "/unlisted.html",
        ] {
            let mut stream = tokio::net::TcpStream::connect(&addr)
                .await
                .expect("connect raw tcp");
            let raw_req =
                format!("GET {bad_uri} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
            tokio::io::AsyncWriteExt::write_all(&mut stream, raw_req.as_bytes())
                .await
                .expect("write raw http request");
            let mut raw_resp = Vec::new();
            tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut raw_resp)
                .await
                .expect("read raw http response");
            let resp_text = String::from_utf8_lossy(&raw_resp);
            assert!(
                resp_text.starts_with("HTTP/1.1 403 Forbidden\r\n"),
                "{bad_uri} must return 403 Forbidden, got: {resp_text}"
            );
            assert!(
                resp_text
                    .to_ascii_lowercase()
                    .contains("cache-control: no-store\r\n"),
                "{bad_uri} 403 response must include Cache-Control: no-store"
            );
        }

        let ok_resp = client
            .get(format!("http://{addr}/_next//static/app.js"))
            .send()
            .await
            .expect("send normalized asset request");
        assert_eq!(ok_resp.status(), StatusCode::OK);
        assert_eq!(
            ok_resp
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some(TAPPLET_FRAME_ANCESTORS_CSP)
        );
        assert_eq!(
            ok_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert_eq!(
            ok_resp
                .headers()
                .get(header::REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
        assert_eq!(
            ok_resp
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );

        let post_resp = client
            .post(format!("http://{addr}/index.html"))
            .send()
            .await
            .expect("send POST request");
        assert_eq!(post_resp.status(), StatusCode::METHOD_NOT_ALLOWED);

        cancel.cancel();
    }
}
