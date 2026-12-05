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

use anyhow::anyhow;
use futures::StreamExt;
use log::{debug, info, warn};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::fs::create_dir_all;
use tokio::sync::watch;
use tokio::{
    fs::File,
    io::{AsyncSeekExt, AsyncWriteExt},
};

use crate::LOG_TARGET_APP_LOGIC;
use crate::binaries::binaries_resolver::BinaryDownloadError;
use crate::requests::cache::cloudflare::CloudFlareCache;
use crate::requests::utils::{
    create_exponential_timeout, create_user_agent, get_content_size_from_file,
    parse_content_length_from_response, parse_total_length_from_get_response,
};
use crate::utils::network_status::NetworkStatus;

use super::http_client::classify_status_error;

const MAX_RETRIES: u32 = 5;

fn decode_percent_segment(segment: &str) -> Result<String, anyhow::Error> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' {
            if idx + 2 >= bytes.len() {
                return Err(anyhow!("Malformed percent-encoding in download URL"));
            }
            let hex_pair = std::str::from_utf8(&bytes[idx + 1..=idx + 2])
                .map_err(|_| anyhow!("Invalid percent-encoding in download URL"))?;
            let decoded = u8::from_str_radix(hex_pair, 16)
                .map_err(|_| anyhow!("Invalid percent-encoding in download URL"))?;
            out.push(decoded);
            idx += 3;
        } else {
            out.push(bytes[idx]);
            idx += 1;
        }
    }
    String::from_utf8(out).map_err(|_| anyhow!("Non-UTF-8 path segment in download URL"))
}

fn extract_download_file_name(url: &str) -> Result<String, anyhow::Error> {
    let without_query = url.split(['?', '#']).next().unwrap_or("");
    let raw_path = match without_query.split_once("://") {
        Some((_, after_scheme)) => match after_scheme.split_once('/') {
            Some((_, path)) => path,
            None => "",
        },
        None => without_query,
    };

    for segment in raw_path.split('/') {
        if segment.is_empty() {
            continue;
        }
        let decoded = decode_percent_segment(segment)?;
        if segment == "."
            || segment == ".."
            || decoded == "."
            || decoded == ".."
            || decoded.contains(['/', '\\', '\0'])
            || decoded.chars().any(char::is_control)
        {
            return Err(anyhow!("Invalid path segment in download URL: {url}"));
        }
    }

    let last_segment = raw_path.rsplit('/').next().unwrap_or("");
    if last_segment.is_empty() {
        return Ok("downloaded_file".to_string());
    }
    decode_percent_segment(last_segment)
}

fn ensure_not_symlink(path: &Path) -> Result<(), anyhow::Error> {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(anyhow!(
            "Refusing to write download through symlink: {}",
            path.display()
        ));
    }
    Ok(())
}

struct FileClientConfig {
    progress_status_sender: Option<watch::Sender<f64>>,
    exclusive_create: bool,
    should_use_range_header: bool,
    should_check_cloudflare_cache: bool,
}
pub struct FileClientBuilder {
    config: FileClientConfig,
}

impl FileClientBuilder {
    pub fn new() -> Self {
        FileClientBuilder {
            config: FileClientConfig {
                progress_status_sender: None,
                exclusive_create: false,
                should_use_range_header: false,
                should_check_cloudflare_cache: false,
            },
        }
    }

    pub fn with_progress_status_sender(mut self, sender: Option<watch::Sender<f64>>) -> Self {
        self.config.progress_status_sender = sender;
        self
    }

    #[cfg(target_os = "windows")]
    pub fn with_exclusive_create(mut self) -> Self {
        self.config.exclusive_create = true;
        self
    }

    pub fn with_download_resume(mut self) -> Self {
        self.config.should_use_range_header = true;
        self
    }

    pub fn with_cloudflare_cache_check(mut self) -> Self {
        self.config.should_check_cloudflare_cache = true;
        self
    }

    pub fn build(self, url: String, destination: PathBuf) -> Result<HttpFileClient, anyhow::Error> {
        if self.config.exclusive_create {
            crate::private_directory::validate_https_source(&url)?;
            if self.config.should_use_range_header {
                return Err(anyhow!("Exclusive installer downloads cannot resume"));
            }
        }
        if let Ok(meta) = std::fs::symlink_metadata(&destination)
            && (meta.file_type().is_symlink() || !meta.is_dir())
        {
            return Err(anyhow!(
                "Destination path already exists and is not a directory: {}",
                destination.display()
            ));
        }

        let file_name = extract_download_file_name(&url)?;

        Ok(HttpFileClient {
            url,
            destination,
            file_name,
            config: self.config,
        })
    }
}

pub struct HttpFileClient {
    url: String,
    file_name: String,
    destination: PathBuf,
    config: FileClientConfig,
}

impl HttpFileClient {
    pub fn builder() -> FileClientBuilder {
        FileClientBuilder::new()
    }

    pub async fn download(&self) -> Result<PathBuf, anyhow::Error> {
        if self.config.should_check_cloudflare_cache {
            CloudFlareCache::check_if_cache_hits(&self.url).await?;
        }

        if self.config.should_use_range_header {
            self.handle_resume_flow().await?;
        } else {
            self.handle_default_flow().await?;
        }

        Ok(self.destination.join(&self.file_name))
    }

    pub async fn execute(&self) -> Result<PathBuf, anyhow::Error> {
        self.download().await
    }

    fn request_client(
        &self,
        head: bool,
    ) -> Result<reqwest_middleware::ClientWithMiddleware, anyhow::Error> {
        // The checksum-order test uses an in-process HTTP server. Never let
        // that exception apply to release builds, non-loopback URLs, or redirects.
        let test_loopback_http = !self.config.exclusive_create
            && cfg!(test)
            && reqwest::Url::parse(&self.url).is_ok_and(|url| {
                url.scheme() == "http"
                    && url.host_str() == Some("127.0.0.1")
                    && url.username().is_empty()
                    && url.password().is_none()
            });
        let mut builder = reqwest::Client::builder().https_only(!test_loopback_http);
        if !self.config.exclusive_create {
            builder = builder.user_agent(create_user_agent());
        }
        if head {
            builder = builder.timeout(Duration::from_secs(30));
        }
        if test_loopback_http {
            builder = builder.redirect(reqwest::redirect::Policy::none());
        }
        Ok(reqwest_middleware::ClientBuilder::new(builder.build()?).build())
    }

    async fn send_head_request(&self) -> Result<reqwest::Response, anyhow::Error> {
        let response = self
            .request_client(true)?
            .head(&self.url)
            .send()
            .await
            .map_err(|e| {
                BinaryDownloadError::NetworkError(format!("HEAD request failed with error: {e}"))
            })?;
        if !response.status().is_success() {
            return Err(classify_status_error("HEAD", response.status()));
        }
        Ok(response)
    }

    pub async fn handle_default_flow(&self) -> Result<(), anyhow::Error> {
        let head_response = self.send_head_request().await?;
        let expected_size = parse_content_length_from_response(&head_response);

        let destination = &self.destination;
        let destination_file = destination.join(&self.file_name);
        ensure_not_symlink(&destination_file)?;

        if !self.config.exclusive_create && destination_file.exists() {
            std::fs::remove_file(&destination_file)
                .map_err(|e| Self::classify_fs_error("Failed to remove file", &e))?;
        }

        if !destination.exists() {
            create_dir_all(destination)
                .await
                .map_err(|e| Self::classify_fs_error("Failed to create directory", &e))?;
        }

        let mut file = if self.config.exclusive_create {
            File::from_std(
                crate::private_directory::create_new_file(&destination_file)
                    .map_err(|e| Self::classify_fs_error("Failed to create fresh installer", &e))?,
            )
        } else {
            File::options()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&destination_file)
                .await
                .map_err(|e| Self::classify_fs_error("Failed to create file", &e))?
        };

        let resolved_expected = self
            .download_file_inner(expected_size, &mut file, false)
            .await?;

        file.flush().await?;
        file.sync_all().await?;

        let file_size = get_content_size_from_file(&file)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to get file size: {e}"))?;

        if let Some(expected) = resolved_expected
            && file_size != expected
        {
            return Err(anyhow::anyhow!(
                "File size mismatch: expected {expected}, got {file_size}"
            ));
        }
        info!(target: LOG_TARGET_APP_LOGIC, "File downloaded successfully to {}", destination.display());
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    pub async fn handle_resume_flow(&self) -> Result<(), anyhow::Error> {
        let head_response = self.send_head_request().await?;
        let mut expected_size = parse_content_length_from_response(&head_response);
        let destination = &self.destination;
        let destination_file = destination.join(&self.file_name);
        ensure_not_symlink(&destination_file)?;

        info!(target: LOG_TARGET_APP_LOGIC, "Destination directory: {}", destination.display());
        info!(target: LOG_TARGET_APP_LOGIC, "Destination file: {}", destination_file.display());

        if !destination.exists() {
            create_dir_all(destination)
                .await
                .map_err(|e| Self::classify_fs_error("Failed to create directory", &e))?;
        }

        let mut file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&destination_file)
            .await
            .map_err(|e| Self::classify_fs_error("Failed to open file", &e))?;

        let initial_size = get_content_size_from_file(&file).await?;
        if let Some(expected) = expected_size
            && initial_size > expected
        {
            warn!(target: LOG_TARGET_APP_LOGIC, "File is probably corrupted, expected size: {expected}, but got: {initial_size}");
            file.set_len(0)
                .await
                .map_err(|e| Self::classify_fs_error("Failed to truncate corrupted file", &e))?;
            file.seek(SeekFrom::Start(0)).await?;
        }

        let mut internet_connection_check_attempt_count = 0;
        let mut file_download_attempt_count = 0;
        let mut last_registered_file_size = 0;
        // Retained so a classified `BinaryDownloadError` from the last attempt
        // stays in the error chain and is not reported to Sentry.
        let mut last_error: Option<anyhow::Error> = None;

        loop {
            file_download_attempt_count += 1;
            let file_size = get_content_size_from_file(&file).await?;
            info!(target: LOG_TARGET_APP_LOGIC, "Expected file size: {expected_size:?} vs Current file size: {file_size}");
            if let Some(expected) = expected_size {
                if file_size == expected {
                    info!(target: LOG_TARGET_APP_LOGIC, "File downloaded to {}, size: {file_size}", destination_file.display());
                    break;
                }
                if file_size > expected {
                    file.set_len(0).await?;
                    file.seek(SeekFrom::Start(0)).await?;
                }
            }
            if file_size != last_registered_file_size {
                last_registered_file_size = file_size;
                file_download_attempt_count = 0;
            }
            if file_download_attempt_count > MAX_RETRIES {
                warn!(target: LOG_TARGET_APP_LOGIC, "Max download attempts reached, giving up on downloading file.");
                let message = format!(
                    "Max download attempts reached for file: {}",
                    destination_file.display()
                );
                return Err(match last_error {
                    Some(e) => e.context(message),
                    None => anyhow::anyhow!(message),
                });
            }

            if file_size == 0 {
                info!(target: LOG_TARGET_APP_LOGIC, "File is empty, starting download from the beginning.");
            } else {
                info!(target: LOG_TARGET_APP_LOGIC, "Resuming download from {} to {}, current size: {file_size}", self.url, destination_file.display());
            }

            match self
                .download_file_inner(expected_size, &mut file, true)
                .await
            {
                Ok(resolved_expected) => {
                    if expected_size.is_none() {
                        expected_size = resolved_expected;
                    }
                    file.flush().await?;
                    file.sync_all().await?;
                    let final_size = get_content_size_from_file(&file).await?;
                    if let Some(expected) = expected_size
                        && final_size != expected
                    {
                        if final_size > expected {
                            file.set_len(0).await?;
                            file.seek(SeekFrom::Start(0)).await?;
                        }
                        last_error = Some(
                            BinaryDownloadError::NetworkError(format!(
                                "Incomplete download: expected {expected} bytes, got {final_size}"
                            ))
                            .into(),
                        );
                        continue;
                    }
                    info!(target: LOG_TARGET_APP_LOGIC, "Downloaded successfully");
                    break;
                }
                Err(e) => {
                    // If download return 404 [ Not Found ] we don't want to retry
                    if e.to_string().contains("404") {
                        warn!(target: LOG_TARGET_APP_LOGIC, "Unable to resume download, assets under this URL are not available: {}", self.url);
                        return Err(anyhow::anyhow!(
                            "Unable to resume download, assets under this URL are not available: {}",
                            self.url
                        ));
                    }
                    // If download timeouts so it returns 408 [ Request Timeout ] or 400 [ Bad Request ] we want to check if internet connection is available - We include 400 because some servers return 400 instead of 408 as far as I understand
                    if e.to_string().contains("408") || e.to_string().contains("400") {
                        loop {
                            internet_connection_check_attempt_count += 1;
                            warn!(target: LOG_TARGET_APP_LOGIC, "Failed to resume download: {e}");
                            if NetworkStatus::check_internet_connection().await {
                                info!(target: LOG_TARGET_APP_LOGIC, "Internet connection is available, retrying download...");
                                break;
                            } else {
                                warn!(target: LOG_TARGET_APP_LOGIC, "No internet connection, retrying in 5 seconds...");
                                tokio::time::sleep(create_exponential_timeout(
                                    internet_connection_check_attempt_count,
                                ))
                                .await;
                            }

                            if internet_connection_check_attempt_count > MAX_RETRIES {
                                break;
                            }
                        }
                    }
                    last_error = Some(e);
                }
            }
        }
        file.flush().await?;
        file.sync_all().await?;
        Ok(())
    }

    #[allow(dead_code)]
    pub async fn download_file(
        &self,
        expected_size: u64,
        file: &mut File,
        resume: bool,
    ) -> Result<(), anyhow::Error> {
        self.download_file_inner(Some(expected_size), file, resume)
            .await
            .map(|_| ())
    }

    async fn download_file_inner(
        &self,
        expected_size: Option<u64>,
        file: &mut File,
        resume: bool,
    ) -> Result<Option<u64>, anyhow::Error> {
        let client = self.request_client(false)?;
        let mut request = client
            .get(&self.url)
            .header(reqwest::header::ACCEPT, "application/octet-stream");

        let current_size = if resume {
            let size = file.metadata().await?.len();
            if let Some(expected) = expected_size
                && size >= expected
            {
                info!(target: LOG_TARGET_APP_LOGIC, "File already complete, skipping download");
                return Ok(expected_size);
            }
            if size > 0 {
                request = request.header(reqwest::header::RANGE, format!("bytes={size}-"));
            }
            size
        } else {
            0
        };

        let response = request.send().await.map_err(|e| {
            BinaryDownloadError::NetworkError(format!("GET request failed with error: {e}"))
        })?;
        let response_status = response.status();

        if resume
            && current_size > 0
            && response_status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE
        {
            file.set_len(0).await?;
            file.seek(SeekFrom::Start(0)).await?;
            return Err(BinaryDownloadError::NetworkError(
                "Server rejected byte range; reset partial file".to_string(),
            )
            .into());
        }

        if !response_status.is_success() {
            return Err(classify_status_error("GET", response_status));
        }

        if resume && current_size > 0 {
            if response_status == reqwest::StatusCode::PARTIAL_CONTENT {
                file.seek(SeekFrom::End(0)).await?;
            } else {
                info!(
                    target: LOG_TARGET_APP_LOGIC,
                    "Server returned {response_status} instead of 206 Partial Content; restarting download from byte 0"
                );
                file.set_len(0).await?;
                file.seek(SeekFrom::Start(0)).await?;
            }
        } else {
            file.seek(SeekFrom::Start(0)).await?;
        }

        let resolved_expected =
            expected_size.or_else(|| parse_total_length_from_get_response(&response));

        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(data) => {
                    if let Err(e) = file.write_all(&data).await {
                        warn!(target: LOG_TARGET_APP_LOGIC, "Failed to write chunk to file: {e}");
                        return Err(Self::classify_fs_error("Failed to write chunk to file", &e));
                    }
                    self.update_progress(file, resolved_expected.unwrap_or(0))
                        .await?;
                }
                Err(e) => {
                    // A stream error mid-transfer is a dropped/reset connection.
                    warn!(target: LOG_TARGET_APP_LOGIC, "Error reading chunk: {e}");
                    return Err(BinaryDownloadError::NetworkError(format!(
                        "Error reading chunk: {e}"
                    ))
                    .into());
                }
            }
        }

        Ok(resolved_expected)
    }

    async fn update_progress(&self, file: &File, expected_size: u64) -> Result<(), anyhow::Error> {
        if expected_size > 0 {
            let progress_percentage =
                (file.metadata().await?.len() as f64 / expected_size as f64) * 100.0;
            if let Some(sender) = &self.config.progress_status_sender
                && let Err(e) = sender.send(progress_percentage.round())
            {
                debug!(target: LOG_TARGET_APP_LOGIC, "Failed to send progress update: {e}");
            }
        }
        Ok(())
    }

    /// Classify a filesystem error hit while preparing download targets
    /// (creating directories/files, removing stale files). Permission denied
    /// (AV quarantine, Windows file locks) and already-exists (concurrent
    /// instance or leftover partial download) are user-environment issues that
    /// must not be reported to Sentry; the download retry path recovers from
    /// them. Any other kind stays a plain error so real bugs still surface.
    fn classify_fs_error(context: &str, e: &std::io::Error) -> anyhow::Error {
        match e.kind() {
            std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::AlreadyExists => {
                BinaryDownloadError::FileAccessDenied(format!("{context}: {e}")).into()
            }
            _ => anyhow::anyhow!("{context}: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HttpFileClient;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn read_http_headers(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0u8; 256];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 8192 {
            let n = stream.read(&mut chunk).await.expect("read request");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[tokio::test]
    async fn resume_with_200_ok_full_body_overwrites_partial_file_instead_of_appending() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let payload = b"0123456789ABCDEF";

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let req = read_http_headers(&mut stream).await;
                if req.starts_with("HEAD ") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    stream.write_all(resp.as_bytes()).await.expect("write head");
                } else {
                    assert!(
                        req.to_ascii_lowercase().contains("range: bytes=5-"),
                        "expected Range header in resume GET, got: {req}"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    stream.write_all(resp.as_bytes()).await.expect("write get");
                    stream.write_all(payload).await.expect("write payload");
                }
            }
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let partial = dir.path().join("asset.bin");
        std::fs::write(&partial, b"01234").expect("seed partial file");

        let url = format!("http://{addr}/asset.bin");
        let downloaded = HttpFileClient::builder()
            .with_download_resume()
            .build(url, dir.path().to_path_buf())
            .expect("build client")
            .download()
            .await
            .expect("resume download succeeds");

        server.await.expect("server task");
        assert_eq!(std::fs::read(downloaded).expect("read result"), payload);
    }

    #[tokio::test]
    async fn resume_with_206_partial_content_appends_remaining_bytes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let payload = b"0123456789ABCDEF";

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let req = read_http_headers(&mut stream).await;
                if req.starts_with("HEAD ") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    stream.write_all(resp.as_bytes()).await.expect("write head");
                } else {
                    assert!(
                        req.to_ascii_lowercase().contains("range: bytes=5-"),
                        "expected Range header in resume GET, got: {req}"
                    );
                    let tail = &payload[5..];
                    let resp = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 5-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len() - 1,
                        payload.len(),
                        tail.len()
                    );
                    stream.write_all(resp.as_bytes()).await.expect("write 206");
                    stream.write_all(tail).await.expect("write tail");
                }
            }
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let partial = dir.path().join("asset.bin");
        std::fs::write(&partial, &payload[..5]).expect("seed partial file");

        let url = format!("http://{addr}/asset.bin");
        let downloaded = HttpFileClient::builder()
            .with_download_resume()
            .build(url, dir.path().to_path_buf())
            .expect("build client")
            .download()
            .await
            .expect("206 resume download succeeds");

        server.await.expect("server task");
        assert_eq!(std::fs::read(downloaded).expect("read result"), payload);
    }

    #[tokio::test]
    async fn default_and_resume_flows_succeed_when_head_omits_content_length() {
        let payload = b"sidecar-sha256-content";
        for use_resume in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("local addr");

            let server = tokio::spawn(async move {
                for _ in 0..2 {
                    let (mut stream, _) = listener.accept().await.expect("accept");
                    let req = read_http_headers(&mut stream).await;
                    if req.starts_with("HEAD ") {
                        stream
                            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                            .await
                            .expect("write chunked head");
                    } else {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        stream.write_all(resp.as_bytes()).await.expect("write get");
                        stream.write_all(payload).await.expect("write payload");
                    }
                }
            });

            let dir = tempfile::tempdir().expect("tempdir");
            let url = format!("http://{addr}/sidecar.sha256");
            let mut builder = HttpFileClient::builder();
            if use_resume {
                builder = builder.with_download_resume();
            }
            let downloaded = builder
                .build(url, dir.path().to_path_buf())
                .expect("build client")
                .download()
                .await
                .unwrap_or_else(|e| panic!("download failed (resume={use_resume}): {e}"));

            server.await.expect("server task");
            assert_eq!(
                std::fs::read(&downloaded).expect("read downloaded file"),
                payload,
                "mismatch for resume={use_resume}"
            );
        }
    }

    #[tokio::test]
    async fn builder_strips_query_and_fragment_and_rejects_traversal_segments() {
        let dir = tempfile::tempdir().expect("tempdir");
        for bad_url in [
            "https://cdn.example.com/..",
            "https://cdn.example.com/.",
            "https://cdn.example.com/releases/..%2fsecret",
        ] {
            assert!(
                HttpFileClient::builder()
                    .build(bad_url.to_string(), dir.path().to_path_buf())
                    .is_err(),
                "expected traversal URL {bad_url} to be rejected"
            );
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let req = read_http_headers(&mut stream).await;
                if req.starts_with("HEAD ") {
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n",
                        )
                        .await
                        .expect("head");
                } else {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata")
                        .await
                        .expect("get");
                }
            }
        });

        let signed_url = format!("http://{addr}/releases/miner.zip?X-Amz-Expires=60#section");
        let path = HttpFileClient::builder()
            .build(signed_url, dir.path().to_path_buf())
            .expect("build signed url client")
            .download()
            .await
            .expect("download signed url");
        server.await.expect("server");
        assert_eq!(path, dir.path().join("miner.zip"));
        assert_eq!(std::fs::read(&path).expect("read"), b"data");
    }
}
