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
use anyhow::{Error, anyhow};
use log::{debug, error, info, warn};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};
use tari_common::configuration::Network;
use tari_shutdown::Shutdown;
use tauri_plugin_sentry::sentry;
use tokio::sync::watch::{Sender, channel};

use crate::{
    LOG_TARGET_APP_LOGIC,
    download_utils::validate_checksum,
    progress_trackers::progress_stepper::IncrementalProgressTracker,
    requests::clients::http_file_client::HttpFileClient,
    tasks_tracker::TasksTrackers,
    utils::platform_utils::{CurrentOperatingSystem, PlatformUtils},
};

use super::{
    Binaries,
    binaries_list::BinaryPlatformAssets,
    binaries_resolver::{BinaryDownloadError, BinaryDownloadInfo, LatestVersionApiAdapter},
};

#[derive(Deserialize, Serialize, Default)]
pub struct BinaryVersionsJsonContent {
    pub binaries: HashMap<String, String>,
}
pub(crate) struct BinaryManager {
    binary_name: String,
    binary_subfolder: Option<String>,
    selected_version: String,
    selected_hash: Option<String>,
    adapter: Box<dyn LatestVersionApiAdapter>,
}

impl BinaryManager {
    pub fn new(
        binary_name: String,
        binary_subfolder: Option<String>,
        adapter: Box<dyn LatestVersionApiAdapter>,
    ) -> Self {
        let versions_requirements_data = match Network::get_current_or_user_setting_or_default() {
            Network::NextNet => {
                include_str!("../../binaries-versions/binaries_versions_nextnet.json")
            }
            Network::Esmeralda => {
                include_str!("../../binaries-versions/binaries_versions_testnets.json")
            }
            Network::StageNet => {
                include_str!("../../binaries-versions/binaries_versions_mainnet.json")
            }
            Network::MainNet => {
                include_str!("../../binaries-versions/binaries_versions_mainnet.json")
            }
            Network::LocalNet => {
                include_str!("../../binaries-versions/binaries_versions_testnets.json")
            }
            Network::Igor => {
                include_str!("../../binaries-versions/binaries_versions_testnets.json")
            }
        };
        let (selected_version, selected_hash) =
            BinaryManager::read_version_from_file(binary_name.clone(), versions_requirements_data);

        Self {
            binary_name: binary_name.clone(),
            binary_subfolder,
            selected_version,
            selected_hash,
            adapter,
        }
    }

    pub fn binary_subfolder(&self) -> Option<&String> {
        self.binary_subfolder.as_ref()
    }

    fn read_version_from_file(binary_name: String, data_str: &str) -> (String, Option<String>) {
        let json_content: BinaryVersionsJsonContent =
            serde_json::from_str(data_str).unwrap_or_default();
        // content string can be either 0.0.5 or 0.0.5 | hash
        let content_string = json_content.binaries.get(&binary_name).unwrap_or_else(|| {
            panic!("No version requirements found for binary: {binary_name} in the provided data")
        });

        let (version_requirement, hash) =
            if let Some((version, hash)) = content_string.split_once('|') {
                (version.trim().to_string(), Some(hash.trim().to_string()))
            } else {
                (content_string.trim().to_string(), None)
            };

        debug!(target: LOG_TARGET_APP_LOGIC, "Binary: {binary_name} version requirement: {version_requirement}, hash: {hash:?}");
        (version_requirement, hash)
    }

    fn construct_binary_download_info(&self) -> BinaryDownloadInfo {
        let selected_version = self.selected_version.clone();
        let selected_hash = self.selected_hash.clone();
        let binary = Binaries::from_name(&self.binary_name);
        let mut main_url = self.adapter.get_base_main_download_url(&selected_version);
        let mut fallback_url = self
            .adapter
            .get_base_fallback_download_url(&selected_version);

        if self.binary_name.eq(Binaries::LolMiner.name()) {
            // urls produces will be like:
            // https://github.com/Lolliedieb/lolMiner-releases/releases/download/v1.97/lolMiner_v1.97_Lin64.tar.gz
            // But real format for that specific binary is:
            // https://github.com/Lolliedieb/lolMiner-releases/releases/download/1.97/lolMiner_v1.97_Lin64.tar.gz
            main_url = main_url.replace("/v", "/");
            fallback_url = fallback_url.replace("/v", "/");
        }

        let network = match Network::get_current_or_user_setting_or_default() {
            Network::NextNet => "nextnet",
            Network::Esmeralda => "esme",
            Network::StageNet => "nextnet",
            Network::MainNet => "mainnet",
            Network::LocalNet => "esme",
            Network::Igor => "testnet",
        };

        let platform = match PlatformUtils::detect_current_os() {
            CurrentOperatingSystem::Windows => BinaryPlatformAssets::WindowsX64,
            CurrentOperatingSystem::Linux => BinaryPlatformAssets::LinuxX64,
            CurrentOperatingSystem::MacOS => {
                if cfg!(target_arch = "aarch64") {
                    BinaryPlatformAssets::MacOSArm64
                } else {
                    BinaryPlatformAssets::MacOSX64
                }
            }
        };

        let name = binary.get_binary_platform_name(
            platform,
            selected_version,
            network.to_string(),
            selected_hash.unwrap_or("".to_string()),
        );

        BinaryDownloadInfo {
            name: name.clone(),
            main_url: format!("{}/{}", main_url, name.clone()),
            fallback_url: format!("{fallback_url}/{name}"),
        }
    }

    async fn expected_checksum(
        &self,
        download_info: BinaryDownloadInfo,
        staging: PathBuf,
    ) -> Result<String, Error> {
        let checksum_file = self
            .adapter
            .download_and_get_checksum_path(staging, download_info.clone())
            .await?;
        self.adapter
            .get_expected_checksum(checksum_file, &download_info.name)
            .await
    }

    pub fn check_if_files_for_version_exist(&self) -> bool {
        debug!(target: LOG_TARGET_APP_LOGIC,"Checking if files for selected version exist: {:?}", self.selected_version);

        let binary_folder = match self.adapter.get_binary_folder() {
            Ok(path) => path,
            Err(e) => {
                error!(target: LOG_TARGET_APP_LOGIC, "Error getting binary folder. Error: {e:?}");
                return false;
            }
        };

        let selected_network = Network::get_current_or_user_setting_or_default()
            .to_string()
            .to_lowercase();
        let base_dir = binary_folder.join(&self.selected_version);
        let binary = Binaries::from_name(&self.binary_name);

        if binary == Binaries::BridgeTapplet {
            let verified = crate::executable_integrity::verify_bridge_launch_path(
                &base_dir,
                &selected_network,
            )
            .is_ok();
            debug!(target: LOG_TARGET_APP_LOGIC, "Bridge tapplet verified at {base_dir:?}: {verified}");
            return verified;
        }

        let mut version_folder = base_dir;
        if let Some(subfolder) = self.binary_subfolder() {
            version_folder.push(subfolder);
        }
        let binary_file =
            version_folder.join(binary.binary_file_name(self.selected_version.clone()));
        let verified =
            crate::executable_integrity::verify_launch_path(&binary_file, &selected_network)
                .is_ok();
        debug!(target: LOG_TARGET_APP_LOGIC, "Binary verified at {binary_file:?}: {verified}");

        verified
    }

    async fn resolve_progress_channel(
        &self,
        progress_channel: Option<IncrementalProgressTracker>,
    ) -> Result<(Option<Sender<f64>>, Option<Shutdown>), Error> {
        if let Some(step_update_channel) = progress_channel {
            let (sender, mut receiver) = channel::<f64>(0.0);
            let task_tacker = match Binaries::from_name(&self.binary_name) {
                Binaries::Xmrig => &TasksTrackers::current().cpu_mining_phase,
                Binaries::MinotariNode => &TasksTrackers::current().node_phase,
                Binaries::Tor => &TasksTrackers::current().node_phase,
                Binaries::MergeMiningProxy => &TasksTrackers::current().cpu_mining_phase,
                Binaries::BridgeTapplet => &TasksTrackers::current().wallet_phase,
                Binaries::LolMiner => &TasksTrackers::current().gpu_mining_phase,
                Binaries::TariMiner => &TasksTrackers::current().gpu_mining_phase,
            };
            let binary_name = self.binary_name.clone();
            let shutdown_signal = task_tacker.get_signal().await;
            let inner_shutdown = Shutdown::new();
            let inner_shutdown_signal = inner_shutdown.to_signal();
            task_tacker.get_task_tracker().await.spawn(async move {
                loop {
                    if shutdown_signal.is_triggered() || inner_shutdown_signal.is_triggered() {
                        info!(target: LOG_TARGET_APP_LOGIC, "Shutdown signal received. Stopping progress channel for binary: {binary_name:?}");
                        break;
                    }
                    let _unused = receiver.changed().await;

                    let last_percentage = *receiver.borrow();

                    let mut params = HashMap::new();
                    params.insert(
                        "progress".to_string(),
                        last_percentage.clone().to_string(),
                    );
                    step_update_channel
                        .send_update(params, last_percentage / 100.0)
                        .await;

                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

                    if last_percentage.ge(&100.0)  {
                        info!(target: LOG_TARGET_APP_LOGIC, "Progress channel completed for binary: {binary_name:?}");
                        break;
                    }
                }
            });

            Ok((Some(sender), Some(inner_shutdown)))
        } else {
            Ok((None, None))
        }
    }

    pub async fn download_version_with_retries(
        &self,
        progress_channel: Option<IncrementalProgressTracker>,
    ) -> Result<(), Error> {
        let mut last_error: Option<anyhow::Error> = None;
        for retry in 0..3 {
            match self
                .download_selected_version(progress_channel.clone())
                .await
            {
                Ok(_) => {
                    info!(target: LOG_TARGET_APP_LOGIC, "Successfully downloaded binary: {} on retry: {}", self.binary_name, retry);
                    return Ok(());
                }
                Err(error) => {
                    warn!(target: LOG_TARGET_APP_LOGIC, "Failed to download binary: {} at retry: {}", self.binary_name, retry);
                    last_error = Some(error);
                    continue;
                }
            }
        }
        let last_error = last_error.unwrap_or_else(|| anyhow!("Unknown download error"));
        let last_error_message = format!(
            "Failed to download binary: {}. Error: {:?}",
            self.binary_name, last_error
        );

        let is_user_env = last_error
            .chain()
            .any(|c| c.downcast_ref::<BinaryDownloadError>().is_some());

        if is_user_env {
            info!(target: LOG_TARGET_APP_LOGIC, "Binary download failed due to user environment issue: {last_error_message}");
        } else {
            sentry::capture_message(&last_error_message, sentry::Level::Error);
            error!(target: LOG_TARGET_APP_LOGIC, "{last_error_message}");
        }
        Err(last_error.context(format!("Failed to download binary: {}", self.binary_name)))
    }

    pub async fn download_selected_version(
        &self,
        progress_channel: Option<IncrementalProgressTracker>,
    ) -> Result<(), Error> {
        let version = self.selected_version.clone();

        let download_info = self.construct_binary_download_info();

        let binary_folder = self
            .adapter
            .get_binary_folder()
            .map_err(|e| anyhow!("Error getting binary folder: {:?}", e))?;

        crate::private_directory::restrict_directory(&binary_folder)?;
        let destination_dir = binary_folder.join(&version);
        // Archives stay outside the final cache location and any Defender exclusion.
        let staging = crate::private_directory::create_private_dir(&binary_folder)?;
        let staging_dir = staging.path().to_path_buf();

        let download_url = download_info.main_url.clone();
        let fallback_url = download_info.fallback_url.clone();

        info!(target: LOG_TARGET_APP_LOGIC, "Downloading binary: {} from url: {}", self.binary_name, download_url);

        let (chunk_progress_sender, main_progress_sender_shutdown) = self
            .resolve_progress_channel(progress_channel.clone())
            .await
            .map_err(|e| anyhow!("Error resolving progress channel: {:?}", e))?;

        let main_client = HttpFileClient::builder()
            .with_cloudflare_cache_check()
            .with_progress_status_sender(chunk_progress_sender)
            .with_download_resume()
            .build(download_url, staging_dir.clone())?;
        let main_file_download_result = main_client.download().await;

        let archive_destination_path = if let Ok(path) = main_file_download_result {
            path
        } else {
            info!(target: LOG_TARGET_APP_LOGIC, "Downloading binary: {} from fallback url: {}", self.binary_name, fallback_url);
            if let Some(progress_sender_shutdown) = main_progress_sender_shutdown {
                progress_sender_shutdown.trigger();
            }
            let (fallback_progress_sender, fallback_progress_sender_shutdown) = self
                .resolve_progress_channel(progress_channel)
                .await
                .map_err(|e| anyhow!("Error resolving progress channel: {:?}", e))?;
            let fallback_client = HttpFileClient::builder()
                .with_progress_status_sender(fallback_progress_sender)
                .with_download_resume()
                .build(fallback_url, staging_dir.clone())?;
            fallback_client.download().await.inspect_err(|_| {
                if let Some(progress_sender_shutdown) = fallback_progress_sender_shutdown {
                    progress_sender_shutdown.trigger();
                }
            })?
        };

        let expected = self
            .expected_checksum(download_info, staging_dir.clone())
            .await?;
        let extracted = staging_dir.join("extracted");
        extract_verified_archive(&archive_destination_path, &extracted, &expected).await?;
        crate::private_directory::restrict_directory(&extracted)?;
        // Staging and the final directory share a filesystem so publication is a rename.
        remove_existing_destination(&destination_dir)?;
        fs::rename(&extracted, &destination_dir)?;

        #[cfg(target_os = "windows")]
        if let Err(error) = self.add_windows_defender_exclusions().await {
            warn!(target: LOG_TARGET_APP_LOGIC, "Failed to add verified binary exclusion: {error}");
        }

        Ok(())
    }

    pub fn get_selected_version(&self) -> String {
        self.selected_version.clone()
    }

    pub fn get_binary_folder(&self) -> Result<PathBuf, Error> {
        self.adapter.get_binary_folder()
    }

    pub async fn cleanup_old_binary_versions(
        &self,
        retained_versions: Vec<String>,
    ) -> Result<Vec<PathBuf>, Error> {
        let binary_folder = self.get_binary_folder()?;
        let binary_name = self.binary_name.clone();

        tokio::task::spawn_blocking(move || {
            cleanup_old_binary_versions(&binary_folder, &retained_versions, &binary_name)
        })
        .await
        .map_err(|error| anyhow!("Old binary cleanup task failed: {error:?}"))?
    }

    pub fn get_base_dir(&self) -> Result<PathBuf, Error> {
        let selected_version = self.selected_version.clone();
        let binary_folder_path = self.adapter.get_binary_folder()?;
        Ok(binary_folder_path.join(selected_version))
    }

    /// Add Windows Defender exclusions for the downloaded binary
    #[cfg(target_os = "windows")]
    async fn add_windows_defender_exclusions(&self) -> Result<(), Error> {
        use crate::binaries::windows_defender::WindowsDefenderExclusions;

        // Only proceed on Windows
        if !matches!(
            PlatformUtils::detect_current_os(),
            CurrentOperatingSystem::Windows
        ) {
            return Ok(());
        }

        let binary_from_name = Binaries::from_name(&self.binary_name);
        if binary_from_name == Binaries::BridgeTapplet {
            return Ok(());
        }
        let base_dir = self.get_base_dir()?;
        let binary_path = if let Some(sub_folder) = self.binary_subfolder() {
            base_dir
                .join(sub_folder)
                .join(binary_from_name.binary_file_name(self.selected_version.clone()))
        } else {
            base_dir.join(binary_from_name.binary_file_name(self.selected_version.clone()))
        };

        WindowsDefenderExclusions::add_verified_binary_exclusion(&binary_path)?;

        info!(target: LOG_TARGET_APP_LOGIC, "Added Windows Defender exclusions for binary: {} at path: {}", self.binary_name, binary_path.display());
        Ok(())
    }
}

async fn extract_verified_archive(
    archive: &Path,
    destination: &Path,
    expected: &str,
) -> Result<(), Error> {
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(anyhow!("Missing or malformed archive checksum"));
    }
    if !validate_checksum(archive.to_path_buf(), expected.to_ascii_lowercase()).await? {
        return Err(anyhow!("Archive checksum mismatch, refusing extraction"));
    }
    crate::download_utils::extract(archive, destination)
        .await
        .map_err(|error| {
            if error.chain().any(|cause| {
                cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|cause| cause.kind() == std::io::ErrorKind::PermissionDenied)
            }) {
                BinaryDownloadError::FileAccessDenied(format!("Extraction failed: {error}")).into()
            } else {
                BinaryDownloadError::CorruptDownload(format!("Extraction failed: {error}")).into()
            }
        })
}

fn remove_existing_destination(destination_dir: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(destination_dir) {
        Ok(meta) => {
            if meta.file_type().is_dir() {
                fs::remove_dir_all(destination_dir)
            } else {
                fs::remove_file(destination_dir)
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn cleanup_old_binary_versions(
    binary_folder: &Path,
    retained_versions: &[String],
    binary_name: &str,
) -> Result<Vec<PathBuf>, Error> {
    if !binary_folder.try_exists()? {
        return Ok(Vec::new());
    }

    let mut removed_paths = Vec::new();
    for entry in fs::read_dir(binary_folder)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                warn!(
                    target: LOG_TARGET_APP_LOGIC,
                    "Unable to read binary folder entry for {binary_name}. Error: {error:?}"
                );
                continue;
            }
        };

        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                warn!(
                    target: LOG_TARGET_APP_LOGIC,
                    "Unable to read binary folder entry type for {binary_name}. Path: {:?}, Error: {error:?}",
                    entry.path()
                );
                continue;
            }
        };

        if !file_type.is_dir() {
            continue;
        }

        let folder_name = entry.file_name();
        let folder_name = folder_name.to_string_lossy();
        if retained_versions
            .iter()
            .any(|version| version == folder_name.as_ref())
            || !is_binary_version_folder_name(&folder_name)
        {
            continue;
        }

        let path = entry.path();
        match fs::remove_dir_all(&path) {
            Ok(()) => {
                info!(
                    target: LOG_TARGET_APP_LOGIC,
                    "Removed old binary version folder for {binary_name}: {}",
                    path.display()
                );
                removed_paths.push(path);
            }
            Err(error) => {
                warn!(
                    target: LOG_TARGET_APP_LOGIC,
                    "Failed to remove old binary version folder for {binary_name}: {}. Error: {error:?}",
                    path.display()
                );
            }
        }
    }

    Ok(removed_paths)
}

fn is_binary_version_folder_name(folder_name: &str) -> bool {
    let version = folder_name
        .strip_prefix('v')
        .or_else(|| folder_name.strip_prefix('V'))
        .unwrap_or(folder_name);

    version.contains('.')
        && version.chars().next().is_some_and(|c| c.is_ascii_digit())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

#[cfg(test)]
mod tests {
    use super::{BinaryManager, cleanup_old_binary_versions, is_binary_version_folder_name};
    use crate::binaries::{
        binaries_list::Binaries,
        binaries_resolver::{BinaryDownloadInfo, LatestVersionApiAdapter},
    };
    use anyhow::Error;
    use async_trait::async_trait;
    use std::{
        io::{Cursor, Write},
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct ChecksumOrderAdapter {
        base_url: String,
        binary_folder: PathBuf,
        saw_extracted_file: Arc<AtomicBool>,
    }

    #[async_trait]
    impl LatestVersionApiAdapter for ChecksumOrderAdapter {
        async fn get_expected_checksum(
            &self,
            _checksum_path: PathBuf,
            _asset_name: &str,
        ) -> Result<String, Error> {
            Ok("0".repeat(64))
        }

        async fn download_and_get_checksum_path(
            &self,
            directory: PathBuf,
            _download_info: BinaryDownloadInfo,
        ) -> Result<PathBuf, Error> {
            self.saw_extracted_file
                .store(directory.join("marker.txt").exists(), Ordering::SeqCst);
            let checksum_path = directory.join("checksum.txt");
            std::fs::write(&checksum_path, "0".repeat(64))?;
            Ok(checksum_path)
        }

        fn get_binary_folder(&self) -> Result<PathBuf, Error> {
            Ok(self.binary_folder.clone())
        }

        fn get_base_main_download_url(&self, _version: &str) -> String {
            self.base_url.clone()
        }

        fn get_base_fallback_download_url(&self, _version: &str) -> String {
            self.base_url.clone()
        }
    }

    #[tokio::test]
    async fn checksum_is_checked_before_archive_contents_are_extracted() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("marker.txt", zip::write::SimpleFileOptions::default())
            .expect("start zip entry");
        writer.write_all(b"unverified").expect("write zip entry");
        let archive = writer.finish().expect("finish zip").into_inner();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let base_url = format!("http://{}", listener.local_addr().expect("server address"));
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut request = [0u8; 4096];
                let size = socket.read(&mut request).await.expect("read request");
                let is_head = request[..size].starts_with(b"HEAD ");
                let headers = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\ncf-cache-status: HIT\r\nConnection: close\r\n\r\n",
                    archive.len()
                );
                socket
                    .write_all(headers.as_bytes())
                    .await
                    .expect("write headers");
                if !is_head {
                    socket.write_all(&archive).await.expect("write archive");
                }
            }
        });

        let dir = tempdir().expect("temporary directory");
        let saw_extracted_file = Arc::new(AtomicBool::new(false));
        let manager = BinaryManager::new(
            Binaries::BridgeTapplet.name().to_string(),
            None,
            Box::new(ChecksumOrderAdapter {
                base_url,
                binary_folder: dir.path().to_path_buf(),
                saw_extracted_file: saw_extracted_file.clone(),
            }),
        );

        let result = manager.download_selected_version(None).await;
        server.abort();
        let error = result.unwrap_err();
        assert!(
            error.to_string().contains("Archive checksum mismatch"),
            "the download must reach checksum validation and reject the wrong checksum: {error:#}"
        );
        assert!(
            !saw_extracted_file.load(Ordering::SeqCst),
            "archive contents must not exist when checksum lookup begins"
        );
        assert!(
            !dir.path().join(manager.get_selected_version()).exists(),
            "a checksum mismatch must remove the downloaded version"
        );
    }

    #[tokio::test]
    async fn test_archive_valid_checksum_extracts_fixture() {
        use super::*;
        use sha2::{Digest, Sha256};
        let temp = tempdir().expect("test fixture succeeds");
        let archive = temp.path().join("archive.tar.gz");
        let encoder = flate2::write::GzEncoder::new(
            std::fs::File::create(&archive).expect("test fixture succeeds"),
            flate2::Compression::default(),
        );
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(7);
        header.set_mode(0o700);
        header.set_cksum();
        tar.append_data(&mut header, "executable", &b"fixture"[..])
            .expect("test fixture succeeds");
        tar.into_inner()
            .expect("test fixture succeeds")
            .finish()
            .expect("test fixture succeeds");
        let expected = format!(
            "{:x}",
            Sha256::digest(std::fs::read(&archive).expect("test fixture succeeds"))
        );
        let extracted = temp.path().join("extracted");
        extract_verified_archive(&archive, &extracted, &expected)
            .await
            .expect("test fixture succeeds");
        assert_eq!(
            std::fs::read(extracted.join("executable")).expect("test fixture succeeds"),
            b"fixture"
        );
    }

    #[tokio::test]
    async fn test_archive_corrupt_verified_payload_reports_download_error() {
        use super::*;
        use sha2::{Digest, Sha256};
        let temp = tempdir().expect("create fixture directory");
        let archive = temp.path().join("archive.tar.gz");
        std::fs::write(&archive, b"not an archive").expect("write corrupt archive fixture");
        let expected = format!("{:x}", Sha256::digest(b"not an archive"));
        let error = extract_verified_archive(&archive, &temp.path().join("extracted"), &expected)
            .await
            .expect_err("corrupt verified payload must fail extraction");
        assert!(matches!(
            error.downcast_ref::<BinaryDownloadError>(),
            Some(BinaryDownloadError::CorruptDownload(_))
        ));
    }

    #[tokio::test]
    async fn test_archive_mismatch_prevents_extraction_and_publication() {
        use super::*;
        let temp = tempdir().expect("test fixture succeeds");
        let archive = temp.path().join("archive.tar.gz");
        std::fs::write(&archive, b"not even an archive").expect("test fixture succeeds");
        let extracted = temp.path().join("extracted");
        let error = extract_verified_archive(&archive, &extracted, &"a".repeat(64))
            .await
            .expect_err("invalid archive must fail");
        assert!(error.to_string().contains("checksum"));
        assert!(
            !extracted.exists(),
            "no archive entry may be extracted before verification"
        );
    }

    #[tokio::test]
    async fn test_archive_missing_checksum_prevents_extraction() {
        use super::*;
        let temp = tempdir().expect("test fixture succeeds");
        let archive = temp.path().join("archive.tar.gz");
        std::fs::write(&archive, b"not even an archive").expect("test fixture succeeds");
        let extracted = temp.path().join("extracted");
        assert!(
            extract_verified_archive(&archive, &extracted, "")
                .await
                .is_err()
        );
        assert!(!extracted.exists());
    }

    #[test]
    fn cleanup_old_binary_versions_keeps_retained_versions() {
        let temp_dir = tempdir().expect("create temp dir");
        let binaries_dir = temp_dir.path();
        let current_dir = binaries_dir.join("1.2.3");
        let shared_current_dir = binaries_dir.join("1.2.2");
        let another_old_dir = binaries_dir.join("1.2.1");
        let cache_dir = binaries_dir.join("download-cache");
        let checksum_file = binaries_dir.join("latest.sha256");

        std::fs::create_dir_all(&current_dir).expect("create current version dir");
        std::fs::create_dir_all(&shared_current_dir).expect("create shared current version dir");
        std::fs::create_dir_all(&another_old_dir).expect("create another old version dir");
        std::fs::create_dir_all(&cache_dir).expect("create non-version dir");
        std::fs::write(&checksum_file, "checksum").expect("create sibling file");

        let retained_versions = vec!["1.2.3".to_string(), "1.2.2".to_string()];
        let removed_paths =
            cleanup_old_binary_versions(binaries_dir, &retained_versions, "test-binary")
                .expect("cleanup succeeds");

        assert!(current_dir.exists());
        assert!(shared_current_dir.exists());
        assert!(cache_dir.exists());
        assert!(checksum_file.exists());
        assert!(!another_old_dir.exists());
        assert_eq!(removed_paths.len(), 1);
    }

    #[test]
    fn cleanup_old_binary_versions_ignores_missing_parent() {
        let temp_dir = tempdir().expect("create temp dir");
        let missing_dir = temp_dir.path().join("missing");
        let retained_versions = vec!["1.2.3".to_string()];

        let removed_paths =
            cleanup_old_binary_versions(&missing_dir, &retained_versions, "test-binary")
                .expect("cleanup succeeds");

        assert!(removed_paths.is_empty());
    }

    #[test]
    fn is_binary_version_folder_name_only_accepts_version_like_names() {
        assert!(is_binary_version_folder_name("5.2.1"));
        assert!(is_binary_version_folder_name("v6.25.0"));
        assert!(is_binary_version_folder_name("1.0.0-rc.1"));
        assert!(!is_binary_version_folder_name("download-cache"));
        assert!(!is_binary_version_folder_name("2026-backup"));
        assert!(!is_binary_version_folder_name("latest"));
    }

    struct StaticFolderAdapter {
        binary_folder: PathBuf,
    }

    #[async_trait]
    impl LatestVersionApiAdapter for StaticFolderAdapter {
        async fn get_expected_checksum(
            &self,
            _checksum_path: PathBuf,
            _asset_name: &str,
        ) -> Result<String, Error> {
            Ok("0".repeat(64))
        }

        async fn download_and_get_checksum_path(
            &self,
            directory: PathBuf,
            _download_info: BinaryDownloadInfo,
        ) -> Result<PathBuf, Error> {
            Ok(directory.join("checksum.txt"))
        }

        fn get_binary_folder(&self) -> Result<PathBuf, Error> {
            Ok(self.binary_folder.clone())
        }

        fn get_base_main_download_url(&self, _version: &str) -> String {
            String::new()
        }

        fn get_base_fallback_download_url(&self, _version: &str) -> String {
            String::new()
        }
    }

    #[test]
    fn check_if_files_for_version_exist_rejects_partial_tapplet_and_stray_index_html() {
        let dir = tempdir().expect("temp dir");
        let network = tari_common::configuration::Network::get_current_or_user_setting_or_default()
            .to_string()
            .to_lowercase();

        let bridge_folder = dir.path().join("tapplets/bridge").join(&network);
        let bridge_manager = BinaryManager::new(
            Binaries::BridgeTapplet.name().to_string(),
            None,
            Box::new(StaticFolderAdapter {
                binary_folder: bridge_folder.clone(),
            }),
        );
        let bridge_version_dir = bridge_folder.join(bridge_manager.get_selected_version());
        std::fs::create_dir_all(&bridge_version_dir).expect("create bridge version dir");
        std::fs::write(bridge_version_dir.join("index.html"), b"partial-or-corrupt")
            .expect("write corrupt index.html");
        assert!(
            !bridge_manager.check_if_files_for_version_exist(),
            "incomplete or unpinned bridge tapplet cache must not be treated as installed"
        );

        let node_folder = dir.path().join("binaries/tari").join(&network);
        let node_manager = BinaryManager::new(
            Binaries::MinotariNode.name().to_string(),
            None,
            Box::new(StaticFolderAdapter {
                binary_folder: node_folder.clone(),
            }),
        );
        let node_version_dir = node_folder.join(node_manager.get_selected_version());
        std::fs::create_dir_all(&node_version_dir).expect("create node version dir");
        std::fs::write(node_version_dir.join("index.html"), b"not-a-node-binary")
            .expect("write stray index.html");
        assert!(
            !node_manager.check_if_files_for_version_exist(),
            "stray index.html must never satisfy native binary existence checks"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn download_selected_version_replaces_broken_symlink_at_destination() {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::symlink;

        let mut zip_writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip_writer
            .start_file("index.html", zip::write::SimpleFileOptions::default())
            .expect("start zip entry");
        zip_writer.write_all(b"<html></html>").expect("write entry");
        let archive = zip_writer.finish().expect("finish zip").into_inner();
        let expected_hash = format!("{:x}", Sha256::digest(&archive));

        struct ValidArchiveAdapter {
            base_url: String,
            binary_folder: PathBuf,
            expected_hash: String,
        }

        #[async_trait]
        impl LatestVersionApiAdapter for ValidArchiveAdapter {
            async fn get_expected_checksum(
                &self,
                _checksum_path: PathBuf,
                _asset_name: &str,
            ) -> Result<String, Error> {
                Ok(self.expected_hash.clone())
            }

            async fn download_and_get_checksum_path(
                &self,
                directory: PathBuf,
                _download_info: BinaryDownloadInfo,
            ) -> Result<PathBuf, Error> {
                let p = directory.join("checksum.txt");
                std::fs::write(&p, &self.expected_hash)?;
                Ok(p)
            }

            fn get_binary_folder(&self) -> Result<PathBuf, Error> {
                Ok(self.binary_folder.clone())
            }

            fn get_base_main_download_url(&self, _version: &str) -> String {
                self.base_url.clone()
            }

            fn get_base_fallback_download_url(&self, _version: &str) -> String {
                self.base_url.clone()
            }
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test server");
        let base_url = format!("http://{}", listener.local_addr().expect("addr"));
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut req = [0u8; 4096];
                let n = socket.read(&mut req).await.expect("read");
                let is_head = req[..n].starts_with(b"HEAD ");
                let headers = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\ncf-cache-status: HIT\r\nConnection: close\r\n\r\n",
                    archive.len()
                );
                socket.write_all(headers.as_bytes()).await.expect("headers");
                if !is_head {
                    socket.write_all(&archive).await.expect("body");
                }
            }
        });

        let dir = tempdir().expect("tempdir");
        let manager = BinaryManager::new(
            Binaries::BridgeTapplet.name().to_string(),
            None,
            Box::new(ValidArchiveAdapter {
                base_url,
                binary_folder: dir.path().to_path_buf(),
                expected_hash,
            }),
        );
        let dest = dir.path().join(manager.get_selected_version());
        symlink(dir.path().join("nonexistent-target"), &dest).expect("plant broken symlink");

        let res = manager.download_selected_version(None).await;
        server.abort();
        res.expect("download must unlink broken destination symlink and publish extracted dir");
        assert!(
            std::fs::symlink_metadata(&dest)
                .expect("stat dest")
                .file_type()
                .is_dir()
        );
    }
}
