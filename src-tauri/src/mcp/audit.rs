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

use crate::LOG_TARGET_APP_LOGIC;
use dirs::config_dir;
use log::{error, info, warn};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;
use tari_common::configuration::Network;
use tokio::io::AsyncWriteExt;
use tokio::sync::RwLock;

use crate::APPLICATION_FOLDER_ID;

const MAX_BUFFER_SIZE: usize = 500;
const MAX_LOG_LINES: usize = 10_000;

static INSTANCE: LazyLock<RwLock<AuditLog>> = LazyLock::new(|| RwLock::new(AuditLog::new()));

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp: SystemTime,
    pub tool_name: String,
    pub tier: String,
    pub status: AuditStatus,
    pub duration_ms: Option<u64>,
    pub client_info: Option<String>,
    pub details: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuditStatus {
    Started,
    Success,
    Error,
    Denied,
    RateLimited,
}

pub struct AuditLog {
    buffer: VecDeque<AuditEntry>,
    log_path: PathBuf,
    line_count: usize,
}

impl AuditLog {
    fn new() -> Self {
        let log_path = Self::_get_log_path();
        let line_count = Self::_count_lines(&log_path);
        Self {
            buffer: VecDeque::with_capacity(MAX_BUFFER_SIZE),
            log_path,
            line_count,
        }
    }

    pub fn current() -> &'static RwLock<Self> {
        &INSTANCE
    }

    fn _get_log_path() -> PathBuf {
        let config_dir = config_dir().unwrap_or_else(std::env::temp_dir);
        config_dir
            .join(APPLICATION_FOLDER_ID)
            .join("app_configs")
            .join(Network::get_current_or_user_setting_or_default().as_key_str())
            .join("mcp_audit.jsonl")
    }

    fn _count_lines(path: &PathBuf) -> usize {
        match File::open(path) {
            Ok(file) => BufReader::new(file).lines().count(),
            Err(_) => 0,
        }
    }

    pub async fn record(entry: AuditEntry) {
        let cloned = entry.clone();
        let mut log = Self::current().write().await;

        // Add to ring buffer
        if log.buffer.len() >= MAX_BUFFER_SIZE {
            log.buffer.pop_front();
        }
        log.buffer.push_back(entry);

        // Check if rotation needed
        if log.line_count >= MAX_LOG_LINES {
            log._rotate().await;
        }

        let log_path = log.log_path.clone();
        let current_count = &mut log.line_count;

        // Write to file (outside of heavy processing but still within lock for line_count accuracy)
        if let Ok(serialized) = serde_json::to_string(&cloned) {
            if let Some(parent) = log_path.parent() {
                let _unused = tokio::fs::create_dir_all(parent).await;
            }
            let mut options = tokio::fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            options.mode(0o600);
            match options.open(&log_path).await {
                Ok(mut file) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if let Ok(meta) = file.metadata().await
                            && meta.permissions().mode() & 0o777 != 0o600
                        {
                            let _unused = file
                                .set_permissions(std::fs::Permissions::from_mode(0o600))
                                .await;
                        }
                    }
                    let line = format!("{serialized}\n");
                    if file.write_all(line.as_bytes()).await.is_ok() {
                        *current_count += 1;
                    }
                }
                Err(e) => {
                    error!(target: LOG_TARGET_APP_LOGIC, "Failed to open MCP audit log: {e:?}");
                }
            }
        }
    }

    async fn _rotate(&mut self) {
        if !self.log_path.exists() {
            self.line_count = 0;
            return;
        }
        let timestamp = chrono::Utc::now().format("%Y%m%d_%H%M%S_%3f").to_string();
        let rotated_path = next_rotated_log_path(&self.log_path, &timestamp);
        if let Err(e) = tokio::fs::rename(&self.log_path, &rotated_path).await {
            warn!(target: LOG_TARGET_APP_LOGIC, "Failed to rotate MCP audit log: {e:?}");
            return;
        }
        info!(target: LOG_TARGET_APP_LOGIC, "Rotated MCP audit log to {rotated_path:?}");
        self.line_count = 0;
        self._cleanup_old_rotated_logs().await;
    }

    async fn _cleanup_old_rotated_logs(&self) {
        const MAX_ROTATED_LOGS: usize = 5;
        if let Some(parent) = self.log_path.parent() {
            let mut rotated: Vec<PathBuf> = Vec::new();
            if let Ok(mut entries) = tokio::fs::read_dir(parent).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let Ok(file_type) = entry.file_type().await else {
                        continue;
                    };
                    if !file_type.is_file() {
                        continue;
                    }
                    let path = entry.path();
                    let is_rotated = path != self.log_path
                        && entry
                            .file_name()
                            .to_str()
                            .is_some_and(is_rotated_audit_log_filename);
                    if is_rotated {
                        rotated.push(path);
                    }
                }
            }
            rotated.sort();
            if rotated.len() > MAX_ROTATED_LOGS {
                for old in &rotated[..rotated.len() - MAX_ROTATED_LOGS] {
                    if let Err(e) = tokio::fs::remove_file(old).await {
                        warn!(target: LOG_TARGET_APP_LOGIC, "Failed to remove old MCP audit log {old:?}: {e:?}");
                    } else {
                        info!(target: LOG_TARGET_APP_LOGIC, "Removed old MCP audit log: {old:?}");
                    }
                }
            }
        }
    }

    pub async fn get_recent(count: usize) -> Vec<AuditEntry> {
        let log = Self::current().read().await;
        log.buffer.iter().rev().take(count).cloned().collect()
    }

    pub async fn export() -> Result<String, anyhow::Error> {
        let log = Self::current().read().await;
        let path = &log.log_path;
        if path.exists() {
            Ok(tokio::fs::read_to_string(path).await?)
        } else {
            Ok(String::new())
        }
    }

    #[cfg(test)]
    pub(crate) async fn swap_for_test(log_path: PathBuf) -> (VecDeque<AuditEntry>, PathBuf, usize) {
        let mut log = Self::current().write().await;
        let prev_buffer =
            std::mem::replace(&mut log.buffer, VecDeque::with_capacity(MAX_BUFFER_SIZE));
        let prev_path = std::mem::replace(&mut log.log_path, log_path);
        let prev_count = std::mem::replace(&mut log.line_count, 0);
        (prev_buffer, prev_path, prev_count)
    }

    #[cfg(test)]
    pub(crate) async fn restore_for_test(state: (VecDeque<AuditEntry>, PathBuf, usize)) {
        let mut log = Self::current().write().await;
        log.buffer = state.0;
        log.log_path = state.1;
        log.line_count = state.2;
    }
}

fn is_rotated_audit_log_filename(file_name: &str) -> bool {
    file_name != "mcp_audit.jsonl"
        && file_name.starts_with("mcp_audit.")
        && file_name.ends_with(".jsonl")
}

fn next_rotated_log_path(log_path: &Path, timestamp: &str) -> PathBuf {
    let candidate = log_path.with_extension(format!("{timestamp}.jsonl"));
    if !candidate.exists() {
        return candidate;
    }
    for suffix in 1..=9_999_u32 {
        let numbered = log_path.with_extension(format!("{timestamp}_{suffix:04}.jsonl"));
        if !numbered.exists() {
            return numbered;
        }
    }
    log_path.with_extension(format!(
        "{timestamp}_{}.jsonl",
        uuid::Uuid::new_v4().simple()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_audit_log(log_path: PathBuf) -> AuditLog {
        let line_count = AuditLog::_count_lines(&log_path);
        AuditLog {
            buffer: VecDeque::with_capacity(MAX_BUFFER_SIZE),
            log_path,
            line_count,
        }
    }

    #[tokio::test]
    async fn same_second_rotations_preserve_both_rotated_archives() {
        let temp = tempfile::tempdir().expect("tempdir");
        let log_path = temp.path().join("mcp_audit.jsonl");
        let mut audit = test_audit_log(log_path.clone());

        tokio::fs::write(&log_path, "{\"seq\":1}\n")
            .await
            .expect("write first log");
        audit.line_count = MAX_LOG_LINES;
        audit._rotate().await;

        tokio::fs::write(&log_path, "{\"seq\":2}\n")
            .await
            .expect("write second log");
        audit.line_count = MAX_LOG_LINES;
        audit._rotate().await;

        let mut rotated_contents = Vec::new();
        let mut entries = tokio::fs::read_dir(temp.path()).await.expect("read_dir");
        while let Some(entry) = entries.next_entry().await.expect("next_entry") {
            let path = entry.path();
            if path != log_path {
                rotated_contents.push(
                    tokio::fs::read_to_string(&path)
                        .await
                        .expect("read archive"),
                );
            }
        }
        rotated_contents.sort();
        assert_eq!(
            rotated_contents,
            vec!["{\"seq\":1}\n".to_string(), "{\"seq\":2}\n".to_string()],
            "back-to-back rotations must not overwrite an existing rotated archive"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_rotation_preserves_line_count_for_retry() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path().join("readonly_dir");
        tokio::fs::create_dir_all(&dir).await.expect("create dir");
        let log_path = dir.join("mcp_audit.jsonl");
        tokio::fs::write(&log_path, "{\"entry\":1}\n")
            .await
            .expect("write log");

        let mut audit = test_audit_log(log_path.clone());
        audit.line_count = MAX_LOG_LINES;

        // Make parent directory read-only so rename fails when filesystem permissions apply.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).expect("chmod 0500");
        let enforces_readonly = tokio::fs::File::create(dir.join(".probe")).await.is_err();
        if enforces_readonly {
            audit._rotate().await;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .expect("restore chmod 0700");

            assert_eq!(
                audit.line_count, MAX_LOG_LINES,
                "failed rename must retain line_count so the next write retries rotation"
            );
            assert!(log_path.exists());
        } else {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .expect("restore chmod 0700");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    #[serial_test::serial]
    async fn record_tightens_permissions_on_preexisting_permissive_audit_log() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("tempdir");
        let log_path = temp.path().join("mcp_audit.jsonl");
        tokio::fs::write(&log_path, "")
            .await
            .expect("create permissive log");
        std::fs::set_permissions(&log_path, std::fs::Permissions::from_mode(0o644))
            .expect("chmod 0644");

        let saved_audit = AuditLog::swap_for_test(log_path.clone()).await;

        AuditLog::record(AuditEntry {
            timestamp: SystemTime::now(),
            tool_name: "get_chain_status".to_string(),
            tier: "read".to_string(),
            status: AuditStatus::Success,
            duration_ms: Some(1),
            client_info: None,
            details: None,
        })
        .await;

        AuditLog::restore_for_test(saved_audit).await;

        let mode = std::fs::metadata(&log_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o600,
            "existing world-readable mcp_audit.jsonl must be tightened to 0600 on write, got {mode:o}"
        );
    }

    #[tokio::test]
    async fn cleanup_spares_unrelated_files_when_parent_dir_contains_mcp_audit_prefix() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dir = temp.path().join("mcp_audit.workspace");
        tokio::fs::create_dir_all(&dir).await.expect("create dir");
        let log_path = dir.join("mcp_audit.jsonl");
        tokio::fs::write(&log_path, "active\n")
            .await
            .expect("write active log");

        let unrelated = dir.join("000_custom_config.jsonl");
        let other_prefix = dir.join("000_other_mcp_audit.jsonl");
        let rotated_named_dir = dir.join("mcp_audit.00000000_000000.jsonl");
        tokio::fs::write(&unrelated, "keep\n")
            .await
            .expect("write unrelated");
        tokio::fs::write(&other_prefix, "keep\n")
            .await
            .expect("write other_prefix");
        tokio::fs::create_dir_all(&rotated_named_dir)
            .await
            .expect("create dir");

        for idx in 1..=7 {
            let rotated = dir.join(format!("mcp_audit.20261205_00000{idx}.jsonl"));
            tokio::fs::write(&rotated, format!("rot-{idx}\n"))
                .await
                .expect("write rotated");
        }

        let audit = test_audit_log(log_path.clone());
        audit._cleanup_old_rotated_logs().await;

        assert!(
            unrelated.exists(),
            "unrelated .jsonl file must not be deleted when parent path contains 'mcp_audit.'"
        );
        assert!(
            other_prefix.exists(),
            "file not starting with 'mcp_audit.' must not be deleted"
        );
        assert!(rotated_named_dir.is_dir());
        assert!(!dir.join("mcp_audit.20261205_000001.jsonl").exists());
        assert!(!dir.join("mcp_audit.20261205_000002.jsonl").exists());
        for idx in 3..=7 {
            assert!(
                dir.join(format!("mcp_audit.20261205_00000{idx}.jsonl"))
                    .exists(),
                "newest 5 rotated files must be retained (missing {idx})"
            );
        }
    }
}
