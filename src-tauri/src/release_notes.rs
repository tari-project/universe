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
    ops::Deref,
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, SystemTime},
};

use anyhow::{Error, anyhow};
use dirs::cache_dir;
use log::{debug, error, warn};
use regex::Regex;
use reqwest::{self, Client, Response};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware};
use reqwest_retry::{RetryTransientMiddleware, policies::ExponentialBackoff};
use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tokio::sync::RwLock;

use crate::{
    APPLICATION_FOLDER_ID, EventsEmitter, LOG_TARGET_APP_LOGIC, UniverseAppState,
    configs::{
        config_core::{ConfigCore, ConfigCoreContent},
        trait_config::ConfigImpl,
    },
    events::ShowReleaseNotesPayload,
};

const CHANGELOG_URL: &str = "https://cdn-universe.tari.com/tari-project/universe/CHANGELOG.md";
const RELEASE_NOTES_FILE_NAME: &str = "CHANGELOG.json";
const TIME_BETWEEN_FETCHES: Duration = Duration::from_secs(60 * 60); // 1 hour
static INSTANCE: LazyLock<ReleaseNotes> = LazyLock::new(ReleaseNotes::new);

static RELEASE_HEADING_VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?im)^\s*(?:#+\s*)?[^\r\n]*?\btari\s+universe\s+v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\b",
    )
    .expect("Failed to compile release heading version regex")
});
static LINE_START_VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?:#+\s*)?\[?v(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\]?\b")
        .expect("Failed to compile line-start version regex")
});
static ANY_VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bv(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\b")
        .expect("Failed to compile fallback version regex")
});

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ReleaseNotesFile {
    pub version: String,
    pub content: String,
    pub e_tag: String,
    pub timestamp: SystemTime,
}
pub struct ReleaseNotes {
    release_notes_file: RwLock<Option<ReleaseNotesFile>>,
}

impl ReleaseNotes {
    pub fn new() -> Self {
        Self {
            release_notes_file: RwLock::new(ReleaseNotes::read_release_notes_file().ok()),
        }
    }

    pub fn current() -> &'static ReleaseNotes {
        &INSTANCE
    }

    fn get_latest_version_from_changelog(changelog: &str) -> Option<String> {
        for pattern in [
            &*RELEASE_HEADING_VERSION_RE,
            &*LINE_START_VERSION_RE,
            &*ANY_VERSION_RE,
        ] {
            for captures in pattern.captures_iter(changelog) {
                if let Some(matched) = captures.get(1) {
                    let candidate = matched.as_str();
                    if Version::parse(candidate).is_ok() {
                        return Some(candidate.to_string());
                    }
                }
            }
        }
        None
    }

    fn get_release_notes_path() -> Result<PathBuf, Error> {
        let base_cache_dir = cache_dir().ok_or_else(|| anyhow!("Failed to get cache directory"))?;
        Ok(base_cache_dir
            .join(APPLICATION_FOLDER_ID)
            .join(RELEASE_NOTES_FILE_NAME))
    }

    fn read_release_notes_file() -> Result<ReleaseNotesFile, Error> {
        debug!(target: LOG_TARGET_APP_LOGIC, "[read_release_notes_file]");
        let release_notes_path = ReleaseNotes::get_release_notes_path()?;
        debug!(
            target: LOG_TARGET_APP_LOGIC,
            "[read_release_notes_file] Reading release notes from {}",
            release_notes_path.display()
        );
        let content = std::fs::read_to_string(release_notes_path)?;

        Ok(serde_json::from_str(&content)?)
    }

    fn save_release_notes_file(
        &self,
        content: &str,
        e_tag: String,
    ) -> Result<ReleaseNotesFile, Error> {
        debug!(target: LOG_TARGET_APP_LOGIC, "[save_release_notes_file]");
        let release_notes_path = ReleaseNotes::get_release_notes_path()?;
        Self::save_release_notes_to_path(&release_notes_path, content, e_tag)
    }

    fn save_release_notes_to_path(
        release_notes_path: &Path,
        content: &str,
        e_tag: String,
    ) -> Result<ReleaseNotesFile, Error> {
        let version = ReleaseNotes::get_latest_version_from_changelog(content)
            .unwrap_or_else(|| "Unknown".to_string());
        let content_to_save = ReleaseNotesFile {
            version,
            content: content.to_string(),
            e_tag,
            timestamp: SystemTime::now(),
        };
        Self::write_release_notes_struct_to_path(release_notes_path, &content_to_save)?;
        Ok(content_to_save)
    }

    fn write_release_notes_struct_to_path(
        release_notes_path: &Path,
        content_to_save: &ReleaseNotesFile,
    ) -> Result<(), Error> {
        if let Some(parent) = release_notes_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                error!(
                    target: LOG_TARGET_APP_LOGIC,
                    "Failed to create release notes cache directory {}: {e}",
                    parent.display()
                );
                anyhow!("Failed to create release notes cache directory")
            })?;
        }
        debug!(
            target: LOG_TARGET_APP_LOGIC,
            "[save_release_notes_file] Saving release notes to {}",
            release_notes_path.display()
        );
        let serialized = serde_json::to_string(content_to_save)?;
        let temp_path = release_notes_path.with_extension("json.tmp");
        std::fs::write(&temp_path, &serialized).map_err(|e| {
            error!(target: LOG_TARGET_APP_LOGIC, "Failed to write temporary release notes file: {e}");
            anyhow!("Failed to save release notes file")
        })?;
        if let Err(rename_err) = std::fs::rename(&temp_path, release_notes_path) {
            let _unused = std::fs::remove_file(&temp_path);
            error!(target: LOG_TARGET_APP_LOGIC, "Failed to save release notes file: {rename_err}");
            return Err(anyhow!("Failed to save release notes file"));
        }
        Ok(())
    }

    fn build_retry_reqwest_client() -> ClientWithMiddleware {
        debug!(target: LOG_TARGET_APP_LOGIC, "[build_retry_reqwest_client]");
        let retry_policy = ExponentialBackoff::builder().build_with_max_retries(5);

        ClientBuilder::new(Client::new())
            .with(RetryTransientMiddleware::new_with_policy(retry_policy))
            .build()
    }

    pub fn get_etag_from_response(response: &Response) -> Result<String, Error> {
        debug!(target: LOG_TARGET_APP_LOGIC, "[get_etag_from_response]");
        let etag = response.headers().get("etag").ok_or_else(|| {
            warn!(target: LOG_TARGET_APP_LOGIC, "Failed to get ETag header");
            anyhow!("Failed to get ETag header")
        })?;
        let etag_str = etag.to_str().map_err(|e| {
            warn!(target: LOG_TARGET_APP_LOGIC, "Failed to convert ETag header to string: {e}");
            anyhow!("Failed to convert ETag header to string")
        })?;
        Ok(etag_str.to_string())
    }

    async fn fetch_release_notes_header(&self) -> Result<String, Error> {
        debug!(target: LOG_TARGET_APP_LOGIC, "[fetch_release_notes_header]");
        let client = ReleaseNotes::build_retry_reqwest_client();

        debug!(target: LOG_TARGET_APP_LOGIC, "[fetch_release_notes_header] Fetching release notes header from {CHANGELOG_URL}");
        let response = client.head(CHANGELOG_URL).send().await?;
        if response.status().is_success() {
            debug!(target: LOG_TARGET_APP_LOGIC, "[fetch_release_notes_header] Successfully fetched release notes header");
            let e_tag = ReleaseNotes::get_etag_from_response(&response)?;
            Ok(e_tag)
        } else {
            warn!(target: LOG_TARGET_APP_LOGIC, "Failed to fetch release notes header: {}", response.status());
            Err(anyhow!("Failed to fetch release notes header"))
        }
    }

    async fn fetch_release_notes(&self) -> Result<(String, String), Error> {
        debug!(target: LOG_TARGET_APP_LOGIC, "[fetch_release_notes]");
        let client = ReleaseNotes::build_retry_reqwest_client();

        debug!(target: LOG_TARGET_APP_LOGIC, "[fetch_release_notes] Fetching release notes from {CHANGELOG_URL}");
        let response = client.get(CHANGELOG_URL).send().await?;
        if response.status().is_success() {
            debug!(target: LOG_TARGET_APP_LOGIC, "[fetch_release_notes] Successfully fetched release notes");
            let e_tag = ReleaseNotes::get_etag_from_response(&response)?;
            let body = &response.text().await?;
            Ok((body.clone(), e_tag))
        } else {
            warn!(target: LOG_TARGET_APP_LOGIC, "[fetch_release_notes] Failed to fetch release notes: {}", response.status());
            Err(anyhow!("Failed to fetch release notes"))
        }
    }

    async fn handle_fetching_and_saving(&self) -> Result<ReleaseNotesFile, Error> {
        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_fetching_and_saving]");
        let (release_notes, e_tag) = self.fetch_release_notes().await?;
        let new_release_notes = self.save_release_notes_file(&release_notes, e_tag)?;

        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_fetching_and_saving] Saving release notes to struct");
        self.release_notes_file
            .write()
            .await
            .replace(new_release_notes.clone());

        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_fetching_and_saving] Returning release notes");

        Ok(new_release_notes)
    }

    async fn refresh_cached_timestamp(
        &self,
        cached: &ReleaseNotesFile,
        cache_path: Option<&Path>,
    ) -> ReleaseNotesFile {
        let mut refreshed = cached.clone();
        refreshed.timestamp = SystemTime::now();
        self.release_notes_file
            .write()
            .await
            .replace(refreshed.clone());
        if let Some(path) = cache_path
            && let Err(e) = Self::write_release_notes_struct_to_path(path, &refreshed)
        {
            warn!(
                target: LOG_TARGET_APP_LOGIC,
                "Failed to persist refreshed release notes cache timestamp: {e}"
            );
        }
        refreshed
    }

    pub async fn get_release_notes(&self) -> Result<ReleaseNotesFile, Error> {
        debug!(target: LOG_TARGET_APP_LOGIC, "[get_release_notes]");

        debug!(target: LOG_TARGET_APP_LOGIC, "[get_release_notes] Getting release notes file lock");
        let release_notes_file_lock = self.release_notes_file.read().await;
        let file = release_notes_file_lock.deref().clone();
        drop(release_notes_file_lock);
        debug!(target: LOG_TARGET_APP_LOGIC, "[get_release_notes] Releasing release notes file lock");

        if let Some(release_notes_file) = file {
            let did_expire = SystemTime::now()
                .duration_since(release_notes_file.timestamp)
                .map(|d| d.gt(&TIME_BETWEEN_FETCHES))
                .unwrap_or(true);

            if !did_expire {
                debug!(target: LOG_TARGET_APP_LOGIC, "[get_release_notes] Using cached release notes");
                return Ok(release_notes_file.clone());
            }

            match self.fetch_release_notes_header().await {
                Ok(e_tag) => {
                    if e_tag == release_notes_file.e_tag {
                        debug!(target: LOG_TARGET_APP_LOGIC, "[get_release_notes] Found matching ETag, refreshing cache TTL");
                        let cache_path = Self::get_release_notes_path().ok();
                        Ok(self
                            .refresh_cached_timestamp(&release_notes_file, cache_path.as_deref())
                            .await)
                    } else {
                        debug!(target: LOG_TARGET_APP_LOGIC, "[get_release_notes] Found different ETag, fetching release notes");
                        self.handle_fetching_and_saving().await
                    }
                }
                Err(_) => {
                    debug!(target: LOG_TARGET_APP_LOGIC, "[get_release_notes] Server not responding, using cached release notes");
                    Ok(release_notes_file.clone())
                }
            }
        } else {
            debug!(target: LOG_TARGET_APP_LOGIC, "[get_release_notes] Didn't find cached release notes, fetching");
            self.handle_fetching_and_saving().await
        }
    }

    pub async fn handle_release_notes_event_emit(
        &self,
        state: UniverseAppState,
        app: AppHandle,
    ) -> Result<(), Error> {
        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit]");

        let last_release_notes_version_shown =
            ConfigCore::content().await.last_changelog_version().clone();
        let release_notes = ReleaseNotes::current().get_release_notes().await?;

        let release_notes_version = Version::parse(&release_notes.version)?;
        let current_app_version = app.package_info().version.clone();

        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit] Release notes version: {release_notes_version}");
        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit] Last release notes version shown: {last_release_notes_version_shown}");
        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit] Current app version: {current_app_version}");

        let was_release_notes_updated = release_notes_version.gt(&last_release_notes_version_shown);
        let is_app_on_latest_release_notes_version_or_higher =
            current_app_version.ge(&release_notes_version);

        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit] Was release notes updated: {was_release_notes_updated}");
        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit] Is app on latest release notes version or higher: {is_app_on_latest_release_notes_version_or_higher}");

        let should_show_release_notes =
            was_release_notes_updated && is_app_on_latest_release_notes_version_or_higher;

        let is_app_update_available: bool = state
            .updates_manager
            .check_for_update(app.clone(), false)
            .await
            .map(|update| update.is_some())
            .unwrap_or(false);

        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit] Is app update available: {is_app_update_available}");

        EventsEmitter::emit_show_release_notes(ShowReleaseNotesPayload {
            release_notes: release_notes.content,
            is_app_update_available,
            should_show_dialog: should_show_release_notes,
        })
        .await;
        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit] Emitted release notes event");

        if should_show_release_notes {
            debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit] Setting last changelog version to {}", release_notes.version);
            ConfigCore::update_field(
                ConfigCoreContent::set_last_changelog_version,
                release_notes_version,
            )
            .await?;
        }

        debug!(target: LOG_TARGET_APP_LOGIC, "[handle_release_notes_event_emit] Done");
        Ok(())
    }

    #[cfg(test)]
    async fn revalidate_cached_etag_for_test(
        &self,
        cached: &ReleaseNotesFile,
        fetched_etag: &str,
        cache_path: &Path,
    ) -> ReleaseNotesFile {
        if fetched_etag == cached.e_tag {
            self.refresh_cached_timestamp(cached, Some(cache_path))
                .await
        } else {
            cached.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_release_notes_creates_missing_parent_cache_directory() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let nested_path = tmp
            .path()
            .join("missing_cache_root")
            .join(APPLICATION_FOLDER_ID)
            .join(RELEASE_NOTES_FILE_NAME);
        ReleaseNotes::save_release_notes_to_path(
            &nested_path,
            "TARI UNIVERSE v1.6.23: Release",
            "\"etag-1\"".to_string(),
        )
        .expect("saving release notes must create missing parent cache directories");
        assert!(nested_path.is_file());
    }

    #[test]
    fn get_latest_version_prefers_release_heading_and_preserves_prerelease() {
        let with_dep_preamble =
            "Updated libraries to tari-ootle v0.52.0.\n\nTARI UNIVERSE 1.6.24: L2 Update\n";
        assert_eq!(
            ReleaseNotes::get_latest_version_from_changelog(with_dep_preamble).as_deref(),
            Some("1.6.24")
        );

        let prerelease = "TARI UNIVERSE v1.7.0-alpha.2: Preview Release\n";
        assert_eq!(
            ReleaseNotes::get_latest_version_from_changelog(prerelease).as_deref(),
            Some("1.7.0-alpha.2")
        );
    }

    #[tokio::test]
    async fn revalidate_matching_etag_refreshes_timestamp_and_persists() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cache_path = tmp
            .path()
            .join(APPLICATION_FOLDER_ID)
            .join(RELEASE_NOTES_FILE_NAME);
        let stale_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let stale = ReleaseNotesFile {
            version: "1.6.23".to_string(),
            content: "TARI UNIVERSE v1.6.23".to_string(),
            e_tag: "\"same-etag\"".to_string(),
            timestamp: stale_time,
        };
        let notes = ReleaseNotes {
            release_notes_file: RwLock::new(Some(stale.clone())),
        };
        // Unpatched behavior on ETag match: returns stale.clone() without updating timestamp
        let returned = notes
            .revalidate_cached_etag_for_test(&stale, "\"same-etag\"", &cache_path)
            .await;
        let elapsed = SystemTime::now()
            .duration_since(returned.timestamp)
            .expect("valid timestamp");
        assert!(
            elapsed < TIME_BETWEEN_FETCHES,
            "matching ETag must refresh cache timestamp so subsequent calls do not repeat HEAD requests"
        );
    }
}
