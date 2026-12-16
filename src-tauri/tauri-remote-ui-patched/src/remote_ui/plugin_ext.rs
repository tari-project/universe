// MIT License
// Copyright (c) 2025 DraviaVemal
// See LICENSE file in the root directory.

use crate::{RpcServer, WsPayload};
use futures::{stream::SplitSink, SinkExt};
use hyper::upgrade::Upgraded;
use hyper_tungstenite::{tungstenite::Message, WebSocketStream};
use hyper_util::rt::TokioIo;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::json;
use std::sync::Arc;
use tauri::{plugin::PluginApi, AppHandle, Error, Listener, Manager, Runtime};
use tokio::sync::{Mutex, RwLock};

pub fn init<R, C>(app: &AppHandle, _api: PluginApi<R, C>) -> crate::Result<Arc<RwLock<RemoteUi>>>
where
    C: DeserializeOwned,
    R: Runtime,
{
    let app_handle = Arc::new(app.clone());
    let remote_ui = Arc::new(RwLock::new(RemoteUi {
        app: app_handle.clone(),
        rpc_server: RpcServer::new(app_handle),
    }));
    Ok(remote_ui)
}

#[derive(Debug, Clone)]
/// Access to the remote-ui APIs.
pub struct RemoteUi {
    pub(crate) app: Arc<AppHandle>,
    pub(crate) rpc_server: RpcServer,
}

impl RemoteUi {
    pub(crate) fn is_rpc_active(&self) -> bool {
        self.rpc_server.get_is_active()
    }

    pub(crate) fn invoke_rpc(
        &self,
        payload: String,
        session: Arc<Mutex<SplitSink<WebSocketStream<TokioIo<Upgraded>>, Message>>>,
    ) -> Result<(), Error> {
        let ws_payload: WsPayload = serde_json::from_str(&payload)?;
        let window = self
            .app
            .get_webview_window("main")
            .ok_or(Error::AssetNotFound("WebviewWindow Not Found".to_owned()))?;
        let req_unique_id = format!("remote-ui::result::{}", ws_payload.id);
        let js = build_invoke_rpc_js(&ws_payload, &req_unique_id)?;
        let listener_id = self
            .app
            .app_handle()
            .once_any(&req_unique_id, move |handler| {
                // Spawn a new task to send the message asynchronously
                let payload = handler.payload().to_string();
                let id = ws_payload.id;
                tauri::async_runtime::spawn(async move {
                    if let Err(err) = session
                        .lock()
                        .await
                        .send(Message::text(
                            json!({"id":id,"payload":payload}).to_string(),
                        ))
                        .await
                    {
                        eprintln!("WS Send Message Failed. Err:{err}");
                    }
                });
            });
        if let Err(eval_err) = window.eval(js) {
            self.app.unlisten(listener_id);
            return Err(eval_err);
        }
        Ok(())
    }

    /// Emit message to all connected WebSocket clients.
    ///
    /// Patched vs upstream 0.14.0:
    /// - broadcasts to every live connection instead of a single
    ///   latest-wins handle
    /// - a failed send is logged and the dead connection pruned, instead
    ///   of `.unwrap()` panicking the send task
    pub fn emit<P: Serialize + Clone>(&self, event: &str, payload: P) -> Result<(), Error> {
        let connections = self.rpc_server.connections.clone();
        let json = Self::event_json(event, payload);
        tauri::async_runtime::spawn(send_to_all(connections, json));
        Ok(())
    }

    /// Like [`Self::emit`], but returns once the message has been sent, so
    /// calls awaited one after another reach every client in order. `emit`
    /// spawns a task per message, and those tasks can take the socket out of
    /// order.
    pub async fn emit_ordered<P: Serialize + Clone>(&self, event: &str, payload: P) {
        let json = Self::event_json(event, payload);
        send_to_all(self.rpc_server.connections.clone(), json).await;
    }

    fn event_json<P: Serialize + Clone>(event: &str, payload: P) -> String {
        json!({
            "event": event,
            "payload": payload
        })
        .to_string()
    }
}

async fn send_to_all(connections: crate::WsConnections, json: String) {
    let snapshot: Vec<(u64, crate::WsSink)> = connections
        .lock()
        .await
        .iter()
        .map(|(id, sink)| (*id, sink.clone()))
        .collect();
    for (conn_id, sink) in snapshot {
        // A client that stops reading would otherwise hold up every ordered
        // send behind it; drop it like a failed one.
        let sent = tokio::time::timeout(SEND_TIMEOUT, async {
            sink.lock().await.send(Message::text(json.clone())).await
        })
        .await;
        let failure = match sent {
            Ok(Ok(())) => continue,
            Ok(Err(err)) => err.to_string(),
            Err(_) => format!("timed out after {SEND_TIMEOUT:?}"),
        };
        log::warn!("WS send failed (conn_id={conn_id}), pruning connection. Err:{failure}");
        connections.lock().await.remove(&conn_id);
        // Close it too: a pruned client that resumes reading would otherwise sit
        // connected without events instead of reconnecting for a fresh snapshot.
        drop(tokio::time::timeout(SEND_TIMEOUT, async { sink.lock().await.close().await }).await);
    }
}

const SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn build_invoke_rpc_js(
    ws_payload: &WsPayload,
    req_unique_id: &str,
) -> Result<String, serde_json::Error> {
    let cmd_json = serde_json::to_string(&ws_payload.cmd)?;
    let args_json = serde_json::to_string(&ws_payload.args)?;
    let opt_json = serde_json::to_string(&ws_payload.option)?;
    let event_json = serde_json::to_string(req_unique_id)?;
    Ok(format!(
        r#"
            window.__TAURI_INTERNALS__.invoke({cmd_json},{args_json},{opt_json})
                .then((res) => {{
                        window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{{
                        event:{event_json},
                        payload:{{
                            status: "success",
                            payload:res
                        }}
                    }})
                }})
                .catch((err) => {{
                    window.__TAURI_INTERNALS__.invoke("plugin:event|emit",{{
                        event:{event_json},
                        payload:{{
                            status: "error",
                            payload:err
                        }}
                    }})
                }});
            "#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_invoke_rpc_js_escapes_command_string_quotes_and_newlines() {
        let payload = WsPayload {
            id: 7,
            cmd: "ping\"); window.__INJECTED__ = true; //\n".to_string(),
            args: None,
            option: None,
        };
        let js =
            build_invoke_rpc_js(&payload, "remote-ui::result::7").expect("serialize invoke script");
        assert!(
            !js.contains("invoke(\"ping\"); window.__INJECTED__ = true;"),
            "command name must be JSON-escaped inside generated JS: {js}"
        );
        assert!(
            js.contains(r#""ping\"); window.__INJECTED__ = true; //\n""#),
            "expected JSON string literal for command: {js}"
        );
    }
}
