// MIT License
// Copyright (c) 2025 DraviaVemal
// See LICENSE file in the root directory.

use crate::{models::*, RemoteUi};
use futures::{stream::SplitSink, SinkExt, StreamExt};
use http_body_util::Full;
use hyper::{
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
    upgrade::Upgraded,
    Request, Response, StatusCode,
};
use hyper_tungstenite::{tungstenite::Message, HyperWebsocket, WebSocketStream};
use hyper_util::rt::TokioIo;
use std::{
    collections::HashMap,
    env,
    future::Future,
    path::{Component, Path},
    sync::atomic::{AtomicU64, Ordering},
    sync::Arc,
};
use tauri::{AppHandle, Emitter, Error, Manager, Url, WebviewWindow};
use tokio::{
    net::TcpListener,
    sync::{watch, Mutex, RwLock},
};

/// Event emitted on the app handle whenever a new WebSocket client connects.
/// The payload is the numeric connection id. Apps can listen for this to
/// replay a state snapshot to late-joining clients.
pub const CLIENT_CONNECTED_EVENT: &str = "remote-ui://client-connected";

pub trait RemoteUiExt {
    fn start_remote_ui(
        &self,
        remote_ui_config: RemoteUiConfig,
    ) -> impl Future<Output = Result<(), tauri::Error>>;
    fn stop_remote_ui(&self) -> impl Future<Output = Result<(), tauri::Error>>;
    fn is_remote_ui_running(&self) -> impl Future<Output = bool>;
}

impl RemoteUiExt for AppHandle {
    async fn start_remote_ui(&self, remote_ui_config: RemoteUiConfig) -> Result<(), Error> {
        let remote_ui = self.state::<Arc<RwLock<RemoteUi>>>();
        remote_ui.write().await.rpc_server.start(remote_ui_config)?;
        Ok(())
    }

    async fn stop_remote_ui(&self) -> Result<(), Error> {
        let remote_ui = self.state::<Arc<RwLock<RemoteUi>>>();
        remote_ui.write().await.rpc_server.stop();
        Ok(())
    }

    async fn is_remote_ui_running(&self) -> bool {
        let state = self.state::<Arc<RwLock<RemoteUi>>>();
        let remote_ui = state.read().await;
        remote_ui.rpc_server.get_is_active()
    }
}

pub(crate) type WsSink = Arc<Mutex<SplitSink<WebSocketStream<TokioIo<Upgraded>>, Message>>>;

/// Registry of live WebSocket connections, keyed by connection id.
/// Shared with spawned send tasks so dead connections can be pruned.
pub(crate) type WsConnections = Arc<Mutex<HashMap<u64, WsSink>>>;

#[derive(Debug, Clone)]
pub struct RpcServer {
    pub(crate) app: Arc<AppHandle>,
    is_active: bool,
    remote_ui_config: RemoteUiConfig,
    pub(crate) connections: WsConnections,
    next_conn_id: Arc<AtomicU64>,
    stop_tx: Option<watch::Sender<bool>>,
}

impl RpcServer {
    pub(crate) fn get_is_active(&self) -> bool {
        self.is_active
    }

    pub(crate) fn new(app: Arc<AppHandle>) -> Self {
        Self {
            app,
            is_active: false,
            remote_ui_config: RemoteUiConfig::default(),
            connections: Arc::new(Mutex::new(HashMap::new())),
            next_conn_id: Arc::new(AtomicU64::new(1)),
            stop_tx: None,
        }
    }

    pub(crate) fn start(&mut self, remote_ui_config: RemoteUiConfig) -> Result<(), Error> {
        if self.is_active {
            Err(Error::IllegalEventName("Server Already Running".to_owned()))
        } else {
            self.remote_ui_config = remote_ui_config.clone();
            self.spawn_http_server()
        }
    }

    pub(crate) fn stop(&mut self) {
        if self.is_active {
            self.is_active = false;
            if let Some(stop_tx) = self.stop_tx.take() {
                let _unused = stop_tx.send(true);
            }
            let connections = self.connections.clone();
            tauri::async_runtime::spawn(async move {
                let drained: Vec<WsSink> = connections
                    .lock()
                    .await
                    .drain()
                    .map(|(_, sink)| sink)
                    .collect();
                for sink in drained {
                    drop(
                        tokio::time::timeout(std::time::Duration::from_secs(2), async {
                            sink.lock().await.close().await
                        })
                        .await,
                    );
                }
            });
            if let Some(window) = self.app.get_webview_window("main") {
                if let Err(err) = window.reload() {
                    eprintln!("Failed to reload webview window. Err:{err}");
                }
            }
        }
    }

    /// Binds and spawns the HTTP/WebSocket server inside the Tauri tokio runtime.
    pub(crate) fn spawn_http_server(&mut self) -> Result<(), Error> {
        let origin: &str = self.remote_ui_config.get_allowed_origin().into();
        let dist_path = if let Some(frontend_path) = self.app.config().build.frontend_dist.as_ref()
        {
            if Url::parse(&frontend_path.to_string()).is_ok() {
                return Err(Error::UnknownPath);
            } else {
                frontend_path.to_string()
            }
        } else {
            "../dist".to_owned()
        };
        let static_path = self.remote_ui_config.get_bundle_path().unwrap_or(dist_path);
        self.remote_ui_config.bundle_path = Some(static_path);

        let (std_listener, port) = bind_server_listener(origin, self.remote_ui_config.get_port())?;
        self.remote_ui_config.port = Some(port);

        let (stop_tx, stop_rx) = watch::channel(false);
        self.stop_tx = Some(stop_tx);
        self.is_active = true;

        let app_handle = self.app.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(err) = create_hyper_server(std_listener, stop_rx, app_handle).await {
                eprintln!("Failed to run hyper Server for Remote UI plugin. Err:{err}");
            }
        });
        // Patched vs upstream 0.14.0: don't panic when there is no main
        // window (e.g. headless test mode).
        if let Some(window) = self.app.get_webview_window("main") {
            if self.remote_ui_config.minimize_app {
                window.minimize()?;
            }
            if !self.remote_ui_config.application_ui {
                let current_url = window.url()?;
                let parsed = Url::parse(current_url.as_str())
                    .map_err(|err| Error::AssetNotFound(format!("Invalid window URL: {err}")))?;
                let host = parsed
                    .domain()
                    .ok_or_else(|| Error::AssetNotFound("Window URL has no domain".to_owned()))?;
                let scheme = if parsed.scheme() == "https" {
                    "https"
                } else {
                    "http"
                };
                let new_url = format!("{scheme}://{host}:{port}");
                self.activate_remote_ui_mode(
                    &window,
                    &new_url,
                    &self.remote_ui_config.custom_blocking_ui,
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn activate_remote_ui_mode(
        &self,
        window: &WebviewWindow,
        url: &str,
        custom_html: &Option<String>,
    ) -> Result<(), Error> {
        let js = format_blocking_ui_eval_js(url, custom_html)?;
        window.eval(js)
    }

    /// Register a new connection and return its id.
    pub(crate) async fn register_connection(&self, ws_handle: WsSink) -> u64 {
        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        self.connections.lock().await.insert(conn_id, ws_handle);
        conn_id
    }

    pub(crate) async fn remove_connection(&self, conn_id: u64) {
        self.connections.lock().await.remove(&conn_id);
    }
}

fn bind_server_listener(
    origin: &str,
    requested_port: Option<u16>,
) -> std::io::Result<(std::net::TcpListener, u16)> {
    let listener = std::net::TcpListener::bind((origin, requested_port.unwrap_or(0)))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    Ok((listener, port))
}

async fn wait_for_stop(stop_rx: &mut watch::Receiver<bool>) {
    while !*stop_rx.borrow_and_update() {
        if stop_rx.changed().await.is_err() {
            break;
        }
    }
}

async fn create_hyper_server(
    std_listener: std::net::TcpListener,
    mut stop_rx: watch::Receiver<bool>,
    app_handle: Arc<AppHandle>,
) -> Result<(), Error> {
    let listener = TcpListener::from_std(std_listener)?;
    loop {
        if !app_handle
            .state::<Arc<RwLock<RemoteUi>>>()
            .read()
            .await
            .rpc_server
            .get_is_active()
        {
            break;
        }
        let accepted = tokio::select! {
            _ = wait_for_stop(&mut stop_rx) => break,
            res = listener.accept() => res,
        };
        let (stream, _) = accepted?;

        let io = TokioIo::new(stream);
        let req_app_handle = app_handle.clone();

        tauri::async_runtime::spawn(async move {
            if let Err(err) = http1::Builder::new()
                .serve_connection(
                    io,
                    service_fn(move |req| handle_request(req, req_app_handle.clone())),
                )
                .with_upgrades()
                .await
            {
                println!("Error serving connection: {:?}", err);
            }
        });
    }
    Ok(())
}

async fn handle_request(
    request: Request<Incoming>,
    app_handle: Arc<AppHandle>,
) -> Result<Response<Full<Bytes>>, Error> {
    let path = request.uri().path().to_string();
    match (request.method().as_str(), path.as_str()) {
        ("GET", "/remote_ui_info") => {
            let remote_ui = app_handle.state::<Arc<RwLock<RemoteUi>>>();
            if remote_ui
                .read()
                .await
                .rpc_server
                .remote_ui_config
                .enable_info_url
            {
                let app = app_handle.state::<Arc<RwLock<RemoteUi>>>();
                let remote_ui_config = app.read().await.rpc_server.remote_ui_config.clone();
                let info_html = include_str!("information.html")
                    .replace(
                        "%ORIGIN_SCOPE%",
                        remote_ui_config.get_allowed_origin().into(),
                    )
                    .replace(
                        "%PORT%",
                        &remote_ui_config.get_port().unwrap_or_default().to_string(),
                    )
                    .replace("%PLUGIN_VERSION%", env!("CARGO_PKG_VERSION"))
                    .replace(
                        "%APP_VESION%",
                        &app_handle.package_info().version.to_string(),
                    );
                let response = Response::builder()
                    .header("Content-Type", "text/html; charset=UTF-8".to_owned())
                    .body(Full::new(Bytes::from(info_html)))
                    .map_err(|err| {
                        Error::AssetNotFound(format!("Failed to Load Info Page. Err:{err}"))
                    })?;
                Ok(response)
            } else {
                not_found()
                    .map_err(|err| Error::AssetNotFound(format!("File serving failed. {err:?}")))
            }
        }
        ("GET", "/remote_ui_disconnect") => {
            let remote_ui = app_handle.state::<Arc<RwLock<RemoteUi>>>();
            let redirect_html = if let Some(redirect_html) = remote_ui
                .read()
                .await
                .rpc_server
                .remote_ui_config
                .custom_disconnect_ui
                .as_ref()
            {
                redirect_html.to_string()
            } else {
                include_str!("redirect.html").to_string()
            };

            let response = Response::builder()
                .header("Content-Type", "text/html; charset=UTF-8".to_owned())
                .body(Full::new(Bytes::from(redirect_html)))
                .map_err(|err| {
                    Error::AssetNotFound(format!("Failed to Load Disconnect Page. Err:{err}"))
                })?;
            Ok(response)
        }
        ("GET", "/remote_ui_ws") => {
            if hyper_tungstenite::is_upgrade_request(&request) {
                match hyper_tungstenite::upgrade(request, None) {
                    Ok((response, websocket)) => {
                        tauri::async_runtime::spawn(async move {
                            if let Err(e) = ws_handle(websocket, Arc::clone(&app_handle)).await {
                                println!("WebSocket error: {:?}", e);
                            }
                        });
                        Ok(response)
                    }
                    Err(e) => {
                        println!("WebSocket upgrade error: {e}");
                        Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .body(Full::new(Bytes::from("WebSocket upgrade failed")))
                            .map_err(|err| {
                                Error::AssetNotFound(format!(
                                    "Failed to build upgrade-error response: {err}"
                                ))
                            })
                    }
                }
            } else {
                Err(Error::FailedToReceiveMessage)
            }
        }
        ("GET", path) => wildcard_get_handler(path, app_handle)
            .await
            .map_err(|err| Error::AssetNotFound(format!("File serving failed. {:?}", err))),

        _ => not_found()
            .map_err(|err| Error::AssetNotFound(format!("File serving failed. {:?}", err))),
    }
}

/// Handle a websocket connection.
///
/// Patched vs upstream 0.14.0: connections are registered in a shared
/// registry instead of force-closing the previous connection. Multiple
/// simultaneous clients are supported; emits broadcast to all of them.
/// A `remote-ui://client-connected` event fires on the app handle so the
/// application can replay a state snapshot to the new client.
async fn ws_handle(websocket: HyperWebsocket, app_handle: Arc<AppHandle>) -> Result<(), Error> {
    match websocket.await {
        Ok(ws_stream) => {
            let (tx, mut rx) = ws_stream.split();
            let ws_sender = Arc::new(Mutex::new(tx));
            let conn_id = {
                let remote_ui = app_handle.state::<Arc<RwLock<RemoteUi>>>();
                let conn_id = remote_ui
                    .read()
                    .await
                    .rpc_server
                    .register_connection(ws_sender.clone())
                    .await;
                log::info!("Remote UI client connected (conn_id={conn_id})");
                conn_id
            };
            // Notify the app so it can replay current state to the new client.
            if let Err(err) = app_handle.emit(CLIENT_CONNECTED_EVENT, conn_id) {
                log::warn!("Failed to emit client-connected event. Err:{err}");
            }
            while let Some(message_stream) = rx.next().await {
                match message_stream {
                    Ok(message) => match message {
                        Message::Text(msg) => {
                            let remote_ui = app_handle.state::<Arc<RwLock<RemoteUi>>>();
                            let remote_ui_mut = remote_ui.read().await;
                            if let Err(err) =
                                remote_ui_mut.invoke_rpc(msg.to_string(), ws_sender.clone())
                            {
                                log::warn!("invoke_rpc failed (conn_id={conn_id}). Err:{err}");
                            }
                        }
                        Message::Close(_) => break,
                        _ => {
                            log::debug!("Unhandled ws data!");
                        }
                    },
                    Err(err) => {
                        log::warn!("Message read failed (conn_id={conn_id}). Err:{err}");
                        break;
                    }
                }
            }
            // Connection ended — remove it from the registry.
            let remote_ui = app_handle.state::<Arc<RwLock<RemoteUi>>>();
            remote_ui
                .read()
                .await
                .rpc_server
                .remove_connection(conn_id)
                .await;
            log::info!("Remote UI client disconnected (conn_id={conn_id})");
            Ok(())
        }
        Err(err) => {
            log::warn!("Socket stream upgrade failed {err:?}");
            Err(Error::FailedToReceiveMessage)
        }
    }
}

/// Handler for all wildcard GET routes: serve file from disk, then embedded, else 404
async fn wildcard_get_handler(
    path: &str,
    app_handle: Arc<AppHandle>,
) -> Result<Response<Full<Bytes>>, tauri::http::Error> {
    #[cfg(debug_assertions)]
    {
        let remote_state = app_handle.state::<Arc<RwLock<RemoteUi>>>();
        let remote_ui = remote_state.read().await;
        if let Some(static_path) = remote_ui.rpc_server.remote_ui_config.bundle_path.as_ref() {
            if let Some((bytes, content_type)) = read_bundle_static_file(static_path, path) {
                return Response::builder()
                    .header("Content-Type", content_type)
                    .body(Full::new(Bytes::from(bytes)));
            }
        }
    }
    #[cfg(not(debug_assertions))] // Release Mode Serve from handle assert
    {
        if let Some(file_path) = normalize_asset_subpath(path) {
            let content_type = mime_guess::from_path(&file_path).first_or_octet_stream();
            if let Some(asset) = app_handle.asset_resolver().get(file_path) {
                return Response::builder()
                    .header("Content-Type", content_type.to_string())
                    .body(Full::new(Bytes::from(asset.bytes)));
            }
        }
    }
    not_found()
}

fn not_found() -> Result<Response<Full<Bytes>>, tauri::http::Error> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Full::new(Bytes::from("Not Found!")))
}

fn normalize_asset_subpath(raw_path: &str) -> Option<String> {
    let decoded = urlencoding::decode(raw_path).ok()?;
    if decoded.contains('\0') || decoded.contains('\\') {
        return None;
    }
    let trimmed = decoded.trim_matches('/');
    let subpath = if trimmed.is_empty() {
        "index.html".to_string()
    } else if decoded.ends_with('/') || !trimmed.rsplit('/').next().unwrap_or("").contains('.') {
        format!("{trimmed}/index.html")
    } else {
        trimmed.to_string()
    };

    if Path::new(&subpath)
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        Some(subpath)
    } else {
        None
    }
}

#[cfg(any(debug_assertions, test))]
fn read_bundle_static_file(static_path: &str, path: &str) -> Option<(Vec<u8>, String)> {
    let subpath = normalize_asset_subpath(path)?;
    let bundle_root = std::fs::canonicalize(static_path).ok()?;
    let candidate = std::fs::canonicalize(bundle_root.join(&subpath)).ok()?;
    if !candidate.starts_with(&bundle_root) || !candidate.is_file() {
        return None;
    }
    let bytes = std::fs::read(&candidate).ok()?;
    let content_type = mime_guess::from_path(&candidate)
        .first_or_octet_stream()
        .to_string();
    Some((bytes, content_type))
}

fn format_blocking_ui_eval_js(url: &str, custom_html: &Option<String>) -> Result<String, Error> {
    let default_rendered;
    let html: &str = if let Some(custom_html) = custom_html {
        custom_html.as_str()
    } else {
        default_rendered = include_str!("default.html")
            .replace("%URL%", url)
            .replace("%URL_INFO%", &format!("{url}/remote_ui_info"));
        default_rendered.as_str()
    };
    let html_json = serde_json::to_string(html)?;
    let log_json = serde_json::to_string(&format!("Remote UI active at: {url}"))?;
    Ok(format!(
        r#"(function() {{
            document.body.innerHTML = {html_json};
            document.body.style.margin = '0';
            document.body.style.padding = '0';
            document.documentElement.style.height = '100%';
            document.body.style.height = '100%';
            console.info("Remote UI Plugin Activated");
            console.info({log_json});
        }})();"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_static_file_blocks_percent_encoded_traversal_and_symlinks() {
        let tmp =
            std::env::temp_dir().join(format!("remote_ui_bundle_test_{}", std::process::id()));
        let _unused = std::fs::remove_dir_all(&tmp);
        let bundle = tmp.join("dist");
        std::fs::create_dir_all(bundle.join("assets")).expect("create dist");
        std::fs::write(bundle.join("index.html"), b"<html>ok</html>").expect("index");
        std::fs::write(bundle.join("assets").join("app.js"), b"console.log(1);").expect("js");
        let outside = tmp.join("secret.json");
        std::fs::write(&outside, b"{\"secret\":true}").expect("outside");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, bundle.join("linked.json")).expect("symlink");

        let bundle_str = bundle.to_str().expect("utf8").to_string();
        assert_eq!(
            read_bundle_static_file(&bundle_str, "/")
                .expect("root index")
                .0,
            b"<html>ok</html>"
        );
        assert_eq!(
            read_bundle_static_file(&bundle_str, "/assets/app.js")
                .expect("asset js")
                .0,
            b"console.log(1);"
        );
        for traversal in [
            "/../secret.json",
            "/%2e%2e/secret.json",
            "/..%2fsecret.json",
            "/assets/..%2f..%2fsecret.json",
            "/linked.json",
            "/..%5csecret.json",
        ] {
            assert!(
                read_bundle_static_file(&bundle_str, traversal).is_none(),
                "traversal path {traversal} must not read files outside bundle"
            );
        }
        assert_eq!(normalize_asset_subpath("/").as_deref(), Some("index.html"));
        assert_eq!(
            normalize_asset_subpath("/dashboard").as_deref(),
            Some("dashboard/index.html")
        );
        assert!(normalize_asset_subpath("/%2e%2e/index.html").is_none());
        let _unused = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn blocking_ui_eval_js_escapes_backticks_and_template_placeholders() {
        let custom = Some("<div>`quoted` ${window.__PWN__}</div>".to_string());
        let js = format_blocking_ui_eval_js("http://127.0.0.1:9000\"; alert(1);//", &custom)
            .expect("format blocking ui js");
        assert!(
            !js.contains("innerHTML = `"),
            "must serialize HTML as a JSON string literal rather than a JS template literal: {js}"
        );
        assert!(
            js.contains(r#"document.body.innerHTML = "<div>`quoted` ${window.__PWN__}</div>";"#),
            "expected JSON-escaped HTML assignment: {js}"
        );
        assert!(
            !js.contains("active at: http://127.0.0.1:9000\"; alert(1);//\")"),
            "raw quotes in url must not break out of console.info string: {js}"
        );
    }

    #[tokio::test]
    async fn ephemeral_port_resolves_nonzero_and_stop_releases_bound_socket() {
        let (std_listener, actual_port) =
            bind_server_listener("127.0.0.1", None).expect("bind ephemeral port");
        assert_ne!(actual_port, 0);

        // Duplicate bind on the occupied port fails synchronously while active.
        assert!(bind_server_listener("127.0.0.1", Some(actual_port)).is_err());

        let (stop_tx, mut stop_rx) = watch::channel(false);
        let accept_task = tokio::spawn(async move {
            let listener = TcpListener::from_std(std_listener).expect("tokio listener");
            tokio::select! {
                _ = wait_for_stop(&mut stop_rx) => "stopped",
                _ = listener.accept() => "accepted",
            }
        });

        stop_tx.send(true).expect("send stop");
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), accept_task)
            .await
            .expect("stop wakes accept promptly")
            .expect("join task");
        assert_eq!(outcome, "stopped");

        // Once stopped, the TCP port is immediately available for re-binding without any client connect.
        let (_rebound, rebound_port) =
            bind_server_listener("127.0.0.1", Some(actual_port)).expect("rebind same port");
        assert_eq!(rebound_port, actual_port);
    }
}
