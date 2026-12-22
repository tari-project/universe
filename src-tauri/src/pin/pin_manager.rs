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

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use serde::Deserialize;
use tari_utilities::SafePassword;
use tauri::{AppHandle, Emitter, Listener, Runtime};
use tokio::sync::oneshot;

use crate::{
    LOG_TARGET_APP_LOGIC,
    configs::{
        config_wallet::{ConfigWallet, ConfigWalletContent},
        trait_config::ConfigImpl,
    },
    events::PinPromptContext,
    events_emitter::EventsEmitter,
    internal_wallet::InternalWallet,
    pin::pin_locker::PinLocker,
};

/// The user closed the PIN prompt or let it time out. Typed so callers can tell it apart
/// from a failure without reading the message.
#[derive(Debug)]
pub struct PinCancelled;

impl std::fmt::Display for PinCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PIN entry cancelled")
    }
}
impl std::error::Error for PinCancelled {}

pub struct PinManager {}

impl PinManager {
    pub async fn pin_locked() -> bool {
        *ConfigWallet::content()
            .await
            .pin_locker_state()
            .pin_locked()
    }

    /// Ask the user for their PIN and validate it.
    ///
    /// `context` is optional metadata describing what the PIN is being requested for
    /// (e.g. an outgoing transaction). It is forwarded to the frontend dialog so the
    /// user can see what they are authorising; callers with no meaningful context
    /// pass `None` and the dialog looks exactly as it always has.
    pub async fn get_validated_pin(
        app_handle: &AppHandle,
        context: Option<PinPromptContext>,
    ) -> Result<SafePassword, anyhow::Error> {
        let pin = enter_pin_dialog(app_handle, context).await?;
        let pin_password = SafePassword::from(pin);
        PinManager::validate_pin(pin_password.clone()).await?;
        Ok(pin_password)
    }

    pub async fn get_validated_pin_if_defined(
        app_handle: &AppHandle,
        context: Option<PinPromptContext>,
    ) -> Result<Option<SafePassword>, anyhow::Error> {
        if PinManager::pin_locked().await {
            Ok(Some(
                PinManager::get_validated_pin(app_handle, context).await?,
            ))
        } else {
            Ok(None)
        }
    }

    pub async fn validate_pin(pin_password: SafePassword) -> Result<(), anyhow::Error> {
        let _guard = PIN_VALIDATION_LOCK.lock().await;
        let pin_locker_state = ConfigWallet::content().await.pin_locker_state().clone();
        let mut pin_locker = PinLocker::new(pin_locker_state);
        if let Some(remaining_seconds) = pin_locker.locked_out_seconds().await {
            return Err(anyhow::anyhow!(
                "Pin is locked out. Remaining seconds: {}",
                remaining_seconds
            ));
        }

        let wallet_config = ConfigWallet::content().await;
        // TODO: We can set a flag to validate against monero so user don't need to enter kerying twice

        // Validate pin against Tari Seed or Monero Seed
        if wallet_config.tari_wallet_details().is_some() {
            match InternalWallet::get_tari_seed(Some(pin_password.clone())).await {
                Ok(_unused) => {
                    log::info!(target: LOG_TARGET_APP_LOGIC, "Pin validated successfully against Tari Seed!");
                }
                Err(e) => {
                    pin_locker.register_failed_pin_attempt().await?;
                    log::info!(target: LOG_TARGET_APP_LOGIC, "Pin validation failed against Tari Seed!");
                    return Err(e);
                }
            }
        } else if *ConfigWallet::content().await.monero_address_is_generated() {
            match InternalWallet::get_monero_seed(Some(pin_password.clone())).await {
                Ok(_unused) => {
                    log::info!(target: LOG_TARGET_APP_LOGIC, "Pin validated successfully against Monero Seed!");
                }
                Err(e) => {
                    pin_locker.register_failed_pin_attempt().await?;
                    log::info!(target: LOG_TARGET_APP_LOGIC, "Pin validation failed against Monero Seed!");
                    return Err(e);
                }
            }
        } else {
            log::error!(target: LOG_TARGET_APP_LOGIC, "Neither Tari Seed nor Monero Seed available to validate against.");
            return Err(anyhow::anyhow!(
                "Neither Tari Seed nor Monero Seed available to validate against."
            ));
        }

        pin_locker.reset_pin_attempts().await?;

        // A verified PIN is the one moment a legacy-enciphered Monero seed can be rewritten.
        // Failing here must not fail the unlock: the legacy blob still reads, and the next
        // validation tries again.
        if let Err(e) = InternalWallet::upgrade_monero_seed_cipher(&pin_password).await {
            log::warn!(target: LOG_TARGET_APP_LOGIC, "Monero seed cipher upgrade failed: {e}");
        }
        Ok(())
    }

    /// Ask the user for a new PIN. Returns the id of the prompt with it: once answered, the
    /// dialog waits until the caller emits `PinCreated` or `ClosePinDialog` for that id.
    pub async fn create_pin(app_handle: &AppHandle) -> Result<(u64, SafePassword), anyhow::Error> {
        let (id, pin) = create_pin_dialog(app_handle).await?;
        Ok((id, SafePassword::from(pin)))
    }

    pub async fn set_pin_locked() -> Result<(), anyhow::Error> {
        let _guard = PIN_VALIDATION_LOCK.lock().await;
        let pin_locker_state = ConfigWallet::content().await.pin_locker_state().clone();
        let mut pin_locker = PinLocker::new(pin_locker_state);
        pin_locker.set_pin_locked(true).await
    }

    /// Keep PIN validation paused until a failed config save has restored both
    /// credentials and the previous PIN state.
    pub async fn set_pin_locked_with_rollback<F, Fut>(rollback: F) -> Result<(), anyhow::Error>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<(), anyhow::Error>>,
    {
        let _guard = PIN_VALIDATION_LOCK.lock().await;
        let previous_state = ConfigWallet::content().await.pin_locker_state().clone();
        let mut pin_locker = PinLocker::new(previous_state.clone());
        if let Err(pin_error) = pin_locker.set_pin_locked(true).await {
            let credential_rollback = rollback().await;
            let config_rollback = ConfigWallet::update_field(
                ConfigWalletContent::set_pin_locker_state,
                previous_state,
            )
            .await;
            if let Err(rollback_error) = credential_rollback {
                return Err(anyhow::anyhow!(
                    "PIN-state write failed: {pin_error}; credential rollback failed: {rollback_error}"
                ));
            }
            if let Err(rollback_error) = config_rollback {
                return Err(anyhow::anyhow!(
                    "PIN-state write failed: {pin_error}; config rollback failed: {rollback_error}"
                ));
            }
            return Err(pin_error);
        }
        Ok(())
    }
}

// Utils

/// Serialises PIN validation and lockout state updates so concurrent callers
/// cannot race on `PinLockerState` attempt counters.
static PIN_VALIDATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Only one PIN prompt at a time, so the user always knows which dialog they are
/// answering. Held only for a single emit-and-wait, never across prompts, so a caller
/// that prompts twice (or holds the send gate permit) just queues behind it.
static PIN_PROMPT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static NEXT_PROMPT_ID: AtomicU64 = AtomicU64::new(1);
/// A dialog nobody answers (a lost event, a reloaded webview) must not hold
/// `PIN_PROMPT` for the rest of the session.
const PIN_PROMPT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// What the frontend sends on "pin-dialog-response": the id of the prompt it answers
/// and the PIN, or no PIN when the user cancelled. A string, never a number: `012345`
/// must not arrive as `12345`.
#[derive(Deserialize)]
struct PinDialogResponse {
    id: u64,
    pin: Option<String>,
}

/// The answer a "pin-dialog-response" payload gives prompt `id`: `None` when it answers
/// another prompt (or isn't a response at all), `Some(None)` when the user cancelled or
/// the PIN isn't 4 to 6 ASCII digits.
fn pin_for_prompt(payload: &str, id: u64) -> Option<Option<String>> {
    let response: PinDialogResponse = serde_json::from_str(payload).ok()?;
    if response.id != id {
        return None;
    }
    Some(
        response
            .pin
            .filter(|pin| (4..=6).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())),
    )
}

/// Returns the prompt id with the PIN.
async fn pin_dialog_with_emitter<R: Runtime, F, Fut>(
    app_handle: &AppHandle<R>,
    emit_fn: F,
) -> Result<(u64, String), anyhow::Error>
where
    F: Fn(u64) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let _prompt = PIN_PROMPT.lock().await;
    let id = NEXT_PROMPT_ID.fetch_add(1, Ordering::Relaxed);

    // Listen before showing the dialog so a fast answer can't be missed.
    let (tx, rx) = oneshot::channel();
    let tx = std::sync::Mutex::new(Some(tx));
    let listener = app_handle.listen("pin-dialog-response", move |event| {
        if let Some(pin) = pin_for_prompt(event.payload(), id)
            && let Some(tx) = tx.lock().ok().and_then(|mut tx| tx.take())
        {
            let _unused = tx.send(pin);
        }
    });
    // MCP shutdown can drop this future while it waits for a PIN.
    let mut listener_guard = PinDialogListener(app_handle, listener, Some(id));
    emit_fn(id).await;

    let response = tokio::time::timeout(PIN_PROMPT_TIMEOUT, rx).await;
    listener_guard.2 = None;
    match response {
        Ok(Ok(Some(pin))) => Ok((id, pin)),
        Err(_elapsed) => {
            log::info!(target: LOG_TARGET_APP_LOGIC, "PIN entry timed out");
            EventsEmitter::emit_close_pin_dialog(id).await;
            Err(PinCancelled.into())
        }
        Ok(_) => {
            log::info!(target: LOG_TARGET_APP_LOGIC, "PIN entry cancelled");
            Err(PinCancelled.into())
        }
    }
}

struct PinDialogListener<'a, R: Runtime>(&'a AppHandle<R>, tauri::EventId, Option<u64>);

impl<R: Runtime> Drop for PinDialogListener<'_, R> {
    fn drop(&mut self) {
        self.0.unlisten(self.1);
        if let Some(id) = self.2 {
            let event = crate::events::Event {
                event_type: crate::events::EventType::ClosePinDialog,
                payload: id,
            };
            if let Err(err) = self.0.emit("backend_state_update", event) {
                log::error!(target: LOG_TARGET_APP_LOGIC, "Failed to close cancelled PIN dialog: {err}");
            }
        }
    }
}

async fn enter_pin_dialog(
    app_handle: &AppHandle,
    context: Option<PinPromptContext>,
) -> Result<String, anyhow::Error> {
    pin_dialog_with_emitter(app_handle, |id| {
        EventsEmitter::emit_ask_for_pin(id, context.clone())
    })
    .await
    .map(|(_id, pin)| pin)
}

async fn create_pin_dialog(app_handle: &AppHandle) -> Result<(u64, String), anyhow::Error> {
    pin_dialog_with_emitter(app_handle, EventsEmitter::emit_set_pin).await
}

#[cfg(test)]
mod tests {
    use super::{pin_dialog_with_emitter, pin_for_prompt};
    use tauri::Emitter;

    #[tokio::test]
    async fn an_answered_dialog_returns_the_prompt_id_with_the_pin() {
        let app = tauri::test::mock_app();
        let handle = app.handle().clone();
        let asked = std::sync::Mutex::new(None);
        let (id, pin) = pin_dialog_with_emitter(&handle, |id| {
            *asked.lock().expect("asked lock") = Some(id);
            let handle = handle.clone();
            async move {
                handle
                    .emit(
                        "pin-dialog-response",
                        serde_json::json!({ "id": id, "pin": "012345" }),
                    )
                    .expect("answer the prompt");
            }
        })
        .await
        .expect("the prompt was answered");

        assert_eq!(Some(id), *asked.lock().expect("asked lock"));
        assert_eq!(pin, "012345");
    }

    #[test]
    fn only_a_response_to_this_prompt_counts() {
        assert_eq!(
            pin_for_prompt(r#"{"id":7,"pin":"123456"}"#, 7),
            Some(Some("123456".into()))
        );
        assert_eq!(pin_for_prompt(r#"{"id":6,"pin":"123456"}"#, 7), None);
        assert_eq!(pin_for_prompt(r#"{"pin":"123456"}"#, 7), None);
        assert_eq!(pin_for_prompt("123456", 7), None);
        assert_eq!(pin_for_prompt(r#"{"id":7}"#, 7), Some(None));
    }

    #[test]
    fn pin_is_four_to_six_ascii_digits_with_leading_zeros_kept() {
        for pin in ["012345", "000001", "000000", "1234"] {
            assert_eq!(
                pin_for_prompt(&format!(r#"{{"id":7,"pin":"{pin}"}}"#), 7),
                Some(Some(pin.into())),
                "{pin}"
            );
        }
        for pin in ["123", "1234567", "12a4", "１２３４", "12 4", ""] {
            assert_eq!(
                pin_for_prompt(&format!(r#"{{"id":7,"pin":"{pin}"}}"#), 7),
                Some(None),
                "{pin}"
            );
        }
        // A numeric payload is the old wire format; it is not a PIN any more.
        assert_eq!(pin_for_prompt(r#"{"id":7,"pin":123456}"#, 7), None);
    }
}
