// Copyright 2025. The Tari Project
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

use std::path::PathBuf;
use std::sync::Arc;

use crate::wallet::minotari_wallet::LOG_TARGET;
use crate::{APPLICATION_FOLDER_ID, tasks_tracker::TasksTrackers};
use log::{error, info, warn};
use minotari_wallet::db::SqliteConnectionManager;
use minotari_wallet::{db::SqlitePool, init_db};
use r2d2::PooledConnection;
use tari_common::configuration::Network;
use tari_shutdown::Shutdown;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

const CONNECTION_HEALTH_CHECK_INTERVAL_SECS: u64 = 60;

pub struct MinotariWalletDatabaseManager {
    database_pool: Arc<RwLock<Option<SqlitePool>>>,
    health_check_shutdown: RwLock<Option<Shutdown>>,
    health_check_handle: RwLock<Option<JoinHandle<()>>>,
}

impl MinotariWalletDatabaseManager {
    pub fn new() -> Self {
        Self {
            database_pool: Arc::new(RwLock::new(None)),
            health_check_shutdown: RwLock::new(None),
            health_check_handle: RwLock::new(None),
        }
    }

    pub async fn initialize(&self, database_path: &str) -> Result<(), anyhow::Error> {
        let pool = init_db(PathBuf::from(database_path))?;
        let mut pool_lock = self.database_pool.write().await;
        *pool_lock = Some(pool);
        Ok(())
    }

    async fn stop_health_check(&self) {
        if let Some(shutdown) = self.health_check_shutdown.write().await.take() {
            shutdown.trigger();
        }
        if let Some(handle) = self.health_check_handle.write().await.take() {
            let _unused = handle.await;
        }
    }

    /// Releases the pool so the database files can be deleted (refresh / import).
    /// The next `initialize` recreates it.
    pub async fn close(&self) {
        self.stop_health_check().await;
        *self.database_pool.write().await = None;
        info!(target: LOG_TARGET, "Minotari wallet database pool closed");
    }

    /// Directory holding this network's minotari wallet database.
    ///
    /// Every caller must derive the path from here: `dirs::data_dir()` is the
    /// Roaming profile on Windows while Tauri's `app_local_data_dir()` is Local,
    /// so a cleanup built from the app's base path would delete a different
    /// folder than the one the scanner is writing to.
    pub fn minotari_wallet_dir() -> Result<PathBuf, anyhow::Error> {
        let data_directory_path =
            dirs::data_dir().ok_or_else(|| anyhow::anyhow!("Failed to get data directory"))?;

        Ok(data_directory_path
            .join(APPLICATION_FOLDER_ID)
            .join("minotari-wallet")
            .join(
                Network::get_current_or_user_setting_or_default()
                    .to_string()
                    .to_lowercase(),
            ))
    }

    pub fn database_path() -> Result<String, anyhow::Error> {
        let binary_folder_path = Self::minotari_wallet_dir()?.join("wallet.db");

        if let Some(string_path) = binary_folder_path.to_str() {
            Ok(string_path.to_string())
        } else {
            Err(anyhow::anyhow!("Failed to convert database path to string"))
        }
    }

    pub async fn get_pool(&self) -> Result<SqlitePool, anyhow::Error> {
        let pool_lock = self.database_pool.read().await;
        let pool = pool_lock
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Database pool not initialized"))?;
        Ok(pool.clone())
    }

    pub async fn get_connection(
        &self,
    ) -> Result<PooledConnection<SqliteConnectionManager>, anyhow::Error> {
        let pool_lock = self.database_pool.read().await;
        let pool = pool_lock
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Database pool not initialized"))?;
        let connection = pool.get()?;
        Ok(connection)
    }

    pub async fn start_health_check(&self) {
        self.stop_health_check().await;

        let manager_shutdown = Shutdown::new();
        let mut close_signal = manager_shutdown.to_signal();
        *self.health_check_shutdown.write().await = Some(manager_shutdown);

        let mut shutdown_signal = TasksTrackers::current().wallet_phase.get_signal().await;
        let database_pool = Arc::clone(&self.database_pool);

        let handle = TasksTrackers::current()
            .wallet_phase
            .get_task_tracker()
            .await
            .spawn(async move {
                let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(
                    CONNECTION_HEALTH_CHECK_INTERVAL_SECS,
                ));
                loop {
                    tokio::select! {
                        _ = interval.tick() => {
                            let pool_opt = database_pool.read().await.clone();
                            if let Some(pool) = pool_opt {
                                match tokio::task::spawn_blocking(move || pool.get().map(|_| ())).await {
                                    Ok(Ok(())) => {
                                        log::debug!(target: LOG_TARGET, "Database connection health check passed");
                                    }
                                    Ok(Err(e)) => {
                                        error!(
                                            target: LOG_TARGET,
                                            "Database connection health check failed: {e}"
                                        );
                                        warn!(target: LOG_TARGET, "Database connection unhealthy: {e}");
                                    }
                                    Err(e) => {
                                        warn!(target: LOG_TARGET, "Database connection health check task failed: {e}");
                                    }
                                }
                            }
                        }
                        _ = close_signal.wait() => {
                            info!(target: LOG_TARGET, "Database pool closed. Terminating health check.");
                            break;
                        }
                        _ = shutdown_signal.wait() => {
                            info!(target: LOG_TARGET, "Shutdown signal received. Terminating health check.");
                            break;
                        }
                    }
                }
            });
        *self.health_check_handle.write().await = Some(handle);
    }
}

impl Default for MinotariWalletDatabaseManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::MinotariWalletDatabaseManager;
    use std::time::Duration;

    #[tokio::test]
    async fn close_releases_sqlite_file_descriptors_when_health_check_is_running() {
        let dir = tempfile::tempdir().expect("temp wallet dir");
        let wallet_dir = dir.path().join("minotari-wallet");
        std::fs::create_dir_all(&wallet_dir).expect("create wallet dir");

        let manager = MinotariWalletDatabaseManager::new();
        manager
            .initialize(
                wallet_dir
                    .join("wallet.db")
                    .to_str()
                    .expect("utf-8 database path"),
            )
            .await
            .expect("initialize wallet database");
        manager.start_health_check().await;
        tokio::time::sleep(Duration::from_millis(25)).await;

        manager.close().await;
        assert!(manager.get_pool().await.is_err());

        #[cfg(target_os = "linux")]
        for entry in std::fs::read_dir("/proc/self/fd")
            .expect("open file descriptors")
            .flatten()
        {
            if let Ok(path) = std::fs::read_link(entry.path()) {
                assert!(
                    !path.starts_with(&wallet_dir),
                    "wallet database file descriptor still open after close(): {path:?}"
                );
            }
        }

        std::fs::remove_dir_all(&wallet_dir).expect("remove wallet dir after close");
        assert!(!wallet_dir.exists());
    }

    #[tokio::test]
    async fn reinitialize_after_close_switches_pool_and_releases_previous_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first_dir = dir.path().join("first");
        let second_dir = dir.path().join("second");
        std::fs::create_dir_all(&first_dir).expect("first dir");
        std::fs::create_dir_all(&second_dir).expect("second dir");

        let manager = MinotariWalletDatabaseManager::new();
        manager
            .initialize(
                first_dir
                    .join("wallet.db")
                    .to_str()
                    .expect("first db utf-8 path"),
            )
            .await
            .expect("init first db");
        manager.start_health_check().await;
        tokio::time::sleep(Duration::from_millis(20)).await;

        manager.close().await;
        std::fs::remove_dir_all(&first_dir).expect("remove first dir after close");

        manager
            .initialize(
                second_dir
                    .join("wallet.db")
                    .to_str()
                    .expect("second db utf-8 path"),
            )
            .await
            .expect("init second db");
        manager.start_health_check().await;
        assert!(manager.get_connection().await.is_ok());

        manager.close().await;
        std::fs::remove_dir_all(&second_dir).expect("remove second dir after close");
    }
}
