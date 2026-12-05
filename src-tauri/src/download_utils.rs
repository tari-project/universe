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
use async_zip::base::read::seek::ZipFileReader;
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};
use tar::{Archive, EntryType};
use tokio::fs;
use tokio::fs::{File, OpenOptions};
use tokio::io::AsyncReadExt;
use tokio::io::BufReader;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

const ZIP_S_IFMT: u16 = 0o170000;
const ZIP_S_IFREG: u16 = 0o100000;
const ZIP_S_IFDIR: u16 = 0o040000;

fn invalid_archive_entry(message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message.into())
}

fn validate_archive_entry_path(raw: &str, is_dir: bool) -> std::io::Result<Option<PathBuf>> {
    if raw.is_empty() || raw.bytes().any(|byte| byte < 0x20 || byte == 0x7f) {
        return Err(invalid_archive_entry(
            "Archive entry has an empty or control-character path",
        ));
    }
    if raw.starts_with(['/', '\\']) || raw.as_bytes().get(1) == Some(&b':') {
        return Err(invalid_archive_entry(format!(
            "Archive entry must be a relative path inside destination: {raw}"
        )));
    }

    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(invalid_archive_entry("Archive entry path is empty"));
    }
    if trimmed == "." {
        return if is_dir {
            Ok(None)
        } else {
            Err(invalid_archive_entry(
                "Archive regular file entry cannot target '.'",
            ))
        };
    }

    let raw_segments: Vec<&str> = trimmed.split(['/', '\\']).collect();
    let segments = raw_segments
        .strip_prefix(&["."])
        .unwrap_or(raw_segments.as_slice());
    if segments.is_empty() {
        return if is_dir {
            Ok(None)
        } else {
            Err(invalid_archive_entry("Archive entry has no file name"))
        };
    }

    for &segment in segments {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(invalid_archive_entry(format!(
                "Archive entry contains disallowed path traversal segment: {raw}"
            )));
        }
        if sanitize_filename::sanitize(segment) != segment {
            return Err(invalid_archive_entry(format!(
                "Archive entry contains unsafe filename segment {segment:?}: {raw}"
            )));
        }
    }

    let relative: PathBuf = segments.iter().collect();
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(invalid_archive_entry(format!(
            "Archive entry resolved outside normal relative components: {raw}"
        )));
    }
    Ok(Some(relative))
}

fn ensure_safe_directory_chain(dest_dir: &Path, subdir: Option<&Path>) -> std::io::Result<PathBuf> {
    match std::fs::symlink_metadata(dest_dir) {
        Ok(meta) => {
            if !meta.file_type().is_dir() {
                return Err(invalid_archive_entry(format!(
                    "Extraction root must be a directory and not a symlink: {}",
                    dest_dir.display()
                )));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dest_dir)?;
        }
        Err(err) => return Err(err),
    }

    let mut current = dest_dir.to_path_buf();
    if let Some(rel_dir) = subdir {
        for component in rel_dir.components() {
            current.push(component);
            match std::fs::symlink_metadata(&current) {
                Ok(meta) => {
                    if !meta.file_type().is_dir() {
                        return Err(invalid_archive_entry(format!(
                            "Archive directory collides with symlink or file: {}",
                            current.display()
                        )));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir_all(&current)?;
                }
                Err(err) => return Err(err),
            }
        }
    }
    Ok(current)
}

pub async fn extract(file_path: &Path, dest_dir: &Path) -> Result<(), anyhow::Error> {
    match file_path.extension() {
        Some(ext) => match ext.to_str() {
            Some("gz" | "tgz") => {
                extract_gz(file_path, dest_dir).await?;
            }
            Some("zip") => {
                extract_zip(file_path, dest_dir).await?;
            }
            _ => {
                return Err(anyhow::anyhow!("Unsupported file extension"));
            }
        },
        None => {
            return Err(anyhow::anyhow!("File has no extension"));
        }
    }
    Ok(())
}

pub async fn extract_gz(gz_path: &Path, dest_dir: &Path) -> std::io::Result<()> {
    let gz_file = std::fs::File::open(gz_path)?;
    let decoder = GzDecoder::new(std::io::BufReader::new(gz_file));
    let mut archive = Archive::new(decoder);

    for entry_result in archive.entries()? {
        let mut entry = entry_result?;
        let entry_type = entry.header().entry_type();
        match entry_type {
            EntryType::XGlobalHeader | EntryType::XHeader => continue,
            EntryType::Directory => {
                let raw_bytes = entry.path_bytes();
                let raw = std::str::from_utf8(&raw_bytes)
                    .map_err(|err| invalid_archive_entry(format!("Non-UTF-8 tar path: {err}")))?;
                if raw.contains('\\') {
                    return Err(invalid_archive_entry(format!(
                        "Tar entry contains backslash separator: {raw}"
                    )));
                }
                let rel = validate_archive_entry_path(raw, true)?;
                ensure_safe_directory_chain(dest_dir, rel.as_deref())?;
            }
            EntryType::Regular | EntryType::Continuous => {
                let rel = {
                    let raw_bytes = entry.path_bytes();
                    let raw = std::str::from_utf8(&raw_bytes).map_err(|err| {
                        invalid_archive_entry(format!("Non-UTF-8 tar path: {err}"))
                    })?;
                    if raw.contains('\\') {
                        return Err(invalid_archive_entry(format!(
                            "Tar entry contains backslash separator: {raw}"
                        )));
                    }
                    validate_archive_entry_path(raw, false)?.ok_or_else(|| {
                        invalid_archive_entry("Tar regular file entry resolved to empty path")
                    })?
                };
                let file_name = rel
                    .file_name()
                    .ok_or_else(|| invalid_archive_entry("Tar file entry has no filename"))?;
                let parent = ensure_safe_directory_chain(dest_dir, rel.parent())?;
                let target = parent.join(file_name);
                let mut out_file = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)?;
                std::io::copy(&mut entry, &mut out_file)?;
                #[cfg(unix)]
                if let Ok(mode) = entry.header().mode() {
                    use std::os::unix::fs::PermissionsExt;
                    let safe_mode = (mode & 0o755) | 0o600;
                    out_file.set_permissions(std::fs::Permissions::from_mode(safe_mode))?;
                }
            }
            other => {
                return Err(invalid_archive_entry(format!(
                    "Refusing to extract unsupported or unsafe tar entry type: {other:?}"
                )));
            }
        }
    }
    Ok(())
}

pub async fn extract_zip(archive: &Path, out_dir: &Path) -> Result<(), anyhow::Error> {
    let archive = BufReader::new(fs::File::open(archive).await?).compat();
    let mut reader = ZipFileReader::new(archive).await?;
    for index in 0..reader.file().entries().len() {
        let entry = reader.file().entries().get(index).ok_or_else(|| {
            anyhow!(
                "The entry at index {} does not exist. The archive may be corrupted.",
                index
            )
        })?;

        let entry_is_dir = entry.dir().map_err(|error| {
            anyhow!(
                "The entry at index {} has an invalid directory flag: {}",
                index,
                error
            )
        })?;

        if let Some(mode) = entry.unix_permissions() {
            let file_type = mode & ZIP_S_IFMT;
            let allowed = if entry_is_dir {
                file_type == 0 || file_type == ZIP_S_IFDIR
            } else {
                file_type == 0 || file_type == ZIP_S_IFREG
            };
            if !allowed {
                return Err(anyhow!(
                    "The entry at index {} has a disallowed Unix file type mode: {:#o}",
                    index,
                    mode
                ));
            }
        }

        let raw_name = entry.filename().as_str().map_err(|error| {
            anyhow!(
                "The entry at index {} has an invalid filename: {}",
                index,
                error
            )
        })?;
        let rel = validate_archive_entry_path(raw_name, entry_is_dir).map_err(|error| {
            anyhow!(
                "The entry at index {} has an unsafe filename: {}",
                index,
                error
            )
        })?;

        let mut entry_reader = reader.reader_without_entry(index).await?;

        if entry_is_dir {
            ensure_safe_directory_chain(out_dir, rel.as_deref())?;
        } else {
            let rel = rel.ok_or_else(|| anyhow!("The file entry at index {index} is empty"))?;
            let file_name = rel
                .file_name()
                .ok_or_else(|| anyhow!("no file name for entry at index {index}"))?;
            let parent = ensure_safe_directory_chain(out_dir, rel.parent())?;
            let path = parent.join(file_name);
            let writer = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .await?;
            futures_lite::io::copy(&mut entry_reader, &mut writer.compat_write()).await?;
        }
    }
    Ok(())
}

#[cfg(unix)]
pub async fn set_permissions(file_path: &Path) -> Result<(), anyhow::Error> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = fs::symlink_metadata(file_path).await?;
    if !metadata.file_type().is_file() {
        return Err(anyhow!(
            "refusing to set permissions on non-regular file or symlink: {}",
            file_path.display()
        ));
    }
    let mut perms = metadata.permissions();
    let current_mode = perms.mode();
    perms.set_mode(current_mode | 0o111);
    fs::set_permissions(file_path, perms).await?;
    let after_mode = fs::symlink_metadata(file_path).await?.permissions().mode();
    if after_mode != (current_mode | 0o111) {
        return Err(anyhow!(
            "failed to set permissions for file: {}. Mode before: {:o}, after: {:o}",
            file_path.display(),
            current_mode,
            after_mode
        ));
    }
    Ok(())
}

#[cfg(windows)]
pub async fn set_permissions(_file_path: &Path) -> Result<(), anyhow::Error> {
    Ok(())
}

pub async fn validate_checksum(
    file_path: PathBuf,
    expected_checksum: String,
) -> Result<bool, Error> {
    let expected = expected_checksum.trim();
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(false);
    }

    let metadata = fs::symlink_metadata(&file_path).await?;
    if !metadata.file_type().is_file() {
        return Err(anyhow!(
            "refusing to checksum non-regular file or symlink: {}",
            file_path.display()
        ));
    }

    let mut file = File::open(&file_path).await?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 65536];
    loop {
        let count = file.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let hash_hex = format!("{:x}", hasher.finalize());

    Ok(hash_hex.eq_ignore_ascii_case(expected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use tempfile::tempdir;

    #[tokio::test]
    async fn extract_zip_rejects_traversal_absolute_and_symlink_entries() {
        let dir = tempdir().expect("tempdir");

        for bad_name in [
            "../escaped.js",
            "nested/../../escaped.js",
            "/etc/index.html",
        ] {
            let zip_path = dir.path().join("bad.zip");
            let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
            writer
                .start_file(bad_name, zip::write::SimpleFileOptions::default())
                .expect("start zip entry");
            writer.write_all(b"payload").expect("write zip entry");
            let bytes = writer.finish().expect("finish zip").into_inner();
            std::fs::write(&zip_path, bytes).expect("write zip file");

            let out_dir = dir.path().join("out");
            let result = extract_zip(&zip_path, &out_dir).await;
            assert!(
                result.is_err(),
                "zip entry {bad_name:?} must fail closed instead of being rewritten"
            );
            assert!(
                !out_dir.exists()
                    || std::fs::read_dir(&out_dir)
                        .expect("read out_dir")
                        .next()
                        .is_none(),
                "rejected zip entry {bad_name:?} must not leave extracted files"
            );
            drop(std::fs::remove_dir_all(&out_dir));
        }

        let symlink_zip = dir.path().join("symlink.zip");
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .add_symlink(
                "index.html",
                "/etc/hosts",
                zip::write::SimpleFileOptions::default(),
            )
            .expect("add zip symlink");
        let bytes = writer.finish().expect("finish symlink zip").into_inner();
        std::fs::write(&symlink_zip, bytes).expect("write symlink zip");

        let out_dir = dir.path().join("symlink_out");
        assert!(
            extract_zip(&symlink_zip, &out_dir).await.is_err(),
            "zip symlink entry must be rejected"
        );
    }

    #[tokio::test]
    async fn extract_gz_rejects_symlink_and_hardlink_entries() {
        let dir = tempdir().expect("tempdir");

        for link_type in [EntryType::Symlink, EntryType::Link] {
            let gz_path = dir.path().join("bad.tar.gz");
            let encoder = flate2::write::GzEncoder::new(
                std::fs::File::create(&gz_path).expect("create tar.gz"),
                flate2::Compression::default(),
            );
            let mut builder = tar::Builder::new(encoder);

            let mut target_header = tar::Header::new_gnu();
            target_header.set_size(4);
            target_header.set_mode(0o644);
            target_header.set_cksum();
            builder
                .append_data(&mut target_header, "real.txt", &b"real"[..])
                .expect("append regular entry");

            let mut link_header = tar::Header::new_gnu();
            link_header.set_entry_type(link_type);
            link_header.set_size(0);
            link_header.set_mode(0o777);
            builder
                .append_link(&mut link_header, "linked.txt", "real.txt")
                .expect("append link entry");
            builder
                .into_inner()
                .expect("finish tar")
                .finish()
                .expect("finish gz");

            let out_dir = dir.path().join(format!("out_{link_type:?}"));
            assert!(
                extract_gz(&gz_path, &out_dir).await.is_err(),
                "tar entry type {link_type:?} must be rejected"
            );
        }

        let valid_gz = dir.path().join("valid_dot_slash.tar.gz");
        let encoder = flate2::write::GzEncoder::new(
            std::fs::File::create(&valid_gz).expect("create valid tar.gz"),
            flate2::Compression::default(),
        );
        let mut builder = tar::Builder::new(encoder);
        let mut dir_hdr = tar::Header::new_gnu();
        dir_hdr.set_entry_type(EntryType::Directory);
        dir_hdr.set_size(0);
        dir_hdr.set_mode(0o755);
        dir_hdr.set_cksum();
        builder
            .append_data(&mut dir_hdr, "./", std::io::empty())
            .expect("append ./ dir");

        let mut file_hdr = tar::Header::new_gnu();
        file_hdr.set_size(5);
        file_hdr.set_mode(0o6755);
        file_hdr.set_cksum();
        builder
            .append_data(&mut file_hdr, "./bin/helper", &b"hello"[..])
            .expect("append ./bin/helper");
        builder
            .into_inner()
            .expect("finish tar")
            .finish()
            .expect("finish gz");

        let valid_out = dir.path().join("valid_out");
        extract_gz(&valid_gz, &valid_out)
            .await
            .expect("leading ./ entries must extract cleanly");
        assert_eq!(
            std::fs::read(valid_out.join("bin/helper")).expect("read helper"),
            b"hello"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::symlink_metadata(valid_out.join("bin/helper"))
                .expect("stat helper")
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o6000,
                0,
                "setuid/setgid bits must be stripped on extraction"
            );
            assert_ne!(mode & 0o100, 0, "owner execute bit must be preserved");
        }
    }

    #[tokio::test]
    async fn set_permissions_and_validate_checksum_reject_symlinks_and_accept_uppercase_hex() {
        let dir = tempdir().expect("tempdir");
        let real_file = dir.path().join("payload.bin");
        std::fs::write(&real_file, b"verified-bytes").expect("write payload");
        let uppercase_digest = format!("{:X}", Sha256::digest(b"verified-bytes"));

        assert!(
            validate_checksum(real_file.clone(), uppercase_digest)
                .await
                .expect("checksum evaluation"),
            "uppercase SHA-256 hex digest must validate"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};

            std::fs::set_permissions(&real_file, std::fs::Permissions::from_mode(0o600))
                .expect("set 0600");
            let link_path = dir.path().join("link.bin");
            symlink(&real_file, &link_path).expect("create symlink");

            assert!(
                set_permissions(&link_path).await.is_err(),
                "set_permissions must refuse symlinks"
            );
            let target_mode = std::fs::metadata(&real_file)
                .expect("stat real_file")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(target_mode, 0o600, "symlink target mode must stay 0600");
            assert!(
                validate_checksum(
                    link_path,
                    format!("{:x}", Sha256::digest(b"verified-bytes"))
                )
                .await
                .is_err(),
                "validate_checksum must refuse symlinks"
            );
        }
    }
}
