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

use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

#[path = "pin_manifest.rs"]
mod pin_manifest;
use pin_manifest::VERSION_RECORDS;

#[allow(dead_code)]
const MAX_BRIDGE_CONTENT_BYTES: u64 = 64 * 1024 * 1024;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.into())
}

pub fn platform_key() -> io::Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok("linux-x86_64"),
        ("windows", "x86_64") => Ok("windows-x86_64"),
        ("macos", "x86_64") => Ok("macos-x86_64"),
        ("macos", "aarch64") => Ok("macos-aarch64"),
        _ => Err(invalid("No executable pins for this platform")),
    }
}

pub fn file_digest(path: &Path) -> io::Result<String> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if !link_meta.file_type().is_file() {
        return Err(invalid(format!(
            "Pinned artifact must be a regular file and not a symlink: {}",
            path.display()
        )));
    }
    let mut file = File::open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(invalid(format!(
            "Pinned artifact file descriptor is not a regular file: {}",
            path.display()
        )));
    }
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 65536];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

pub fn verify_file(path: &Path, expected: &str) -> io::Result<()> {
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(format!(
            "Missing or malformed SHA-256 pin for {}; reinstall or update Universe",
            path.display()
        )));
    }
    if !file_digest(path)?.eq_ignore_ascii_case(expected) {
        return Err(invalid(format!(
            "SHA-256 verification failed for {}; remove this binary cache and reinstall using Universe",
            path.display()
        )));
    }
    Ok(())
}

fn validate_relative_pin_path(relative: &str) -> io::Result<Vec<&std::ffi::OsStr>> {
    if relative.is_empty()
        || relative.contains(['\\', '\0'])
        || relative.starts_with('/')
        || relative.ends_with('/')
        || relative.contains("//")
    {
        return Err(invalid("Invalid executable content path"));
    }
    let mut normal_parts = Vec::new();
    for part in Path::new(relative).components() {
        if let Component::Normal(segment) = part {
            normal_parts.push(segment);
        } else {
            return Err(invalid("Invalid executable content path"));
        }
    }
    if normal_parts.is_empty() {
        return Err(invalid("Invalid executable content path"));
    }
    Ok(normal_parts)
}

fn ensure_contained_regular_file(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let normal_parts = validate_relative_pin_path(relative)?;
    let root_meta = std::fs::symlink_metadata(root)?;
    if !root_meta.file_type().is_dir() {
        return Err(invalid(format!(
            "Managed cache root must be a directory and not a symlink: {}",
            root.display()
        )));
    }

    let mut current = root.to_path_buf();
    let last_index = normal_parts.len() - 1;
    for (idx, segment) in normal_parts.into_iter().enumerate() {
        current.push(segment);
        let meta = std::fs::symlink_metadata(&current)?;
        let expected_kind = if idx < last_index {
            "real directory"
        } else {
            "regular file"
        };
        let is_valid = if idx < last_index {
            meta.file_type().is_dir()
        } else {
            meta.file_type().is_file()
        };
        if !is_valid {
            return Err(invalid(format!(
                "Managed cache path must be a {expected_kind} and not a symlink: {}",
                current.display()
            )));
        }
    }
    Ok(current)
}

fn expected_hash<'a>(
    data: &'a serde_json::Value,
    binary: &str,
    version: &str,
    platform: &str,
    network: &str,
    relative: &str,
) -> io::Result<&'a str> {
    let pins = &data["hashes"][binary];
    let selected = data["binaries"][binary]
        .as_str()
        .ok_or_else(|| invalid("Missing binary version"))?;
    if pins["version"].as_str() != Some(selected)
        || selected.split('|').next().map(str::trim) != Some(version)
    {
        return Err(invalid(format!(
            "Missing or stale {binary} {version} SHA-256 pins; update Universe"
        )));
    }
    let platforms = if pins.get("networks").is_some() {
        &pins["networks"][network]["platforms"]
    } else {
        &pins["platforms"]
    };
    platforms[platform][relative]
        .as_str()
        .filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| {
            invalid(format!(
                "Missing SHA-256 pin for {binary} {version} {platform} {network} {relative}; update Universe"
            ))
        })
}

fn record_for_network(network: &str) -> io::Result<(serde_json::Value, &'static str)> {
    let (record, artifact_network) = match network {
        "mainnet" => (0, "mainnet"),
        "stagenet" => (0, "nextnet"),
        "nextnet" => (2, "nextnet"),
        "esmeralda" | "localnet" => (1, "esme"),
        "igor" => (1, "testnet"),
        _ => return Err(invalid("Unknown executable network")),
    };
    Ok((
        serde_json::from_str(VERSION_RECORDS[record]).map_err(invalid_json)?,
        artifact_network,
    ))
}
fn invalid_json(error: serde_json::Error) -> io::Error {
    invalid(error.to_string())
}

/// Verify the actual child, including restart and device detection paths.
pub fn verify_launch_path(path: &Path, selected_network: &str) -> io::Result<()> {
    let parts: Vec<_> = path.components().collect();
    if !matches!(
        parts.first(),
        Some(Component::RootDir | Component::Prefix(_))
    ) || parts
        .iter()
        .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid(format!(
            "Executable path must be an normalized path without traversal components: {}",
            path.display()
        )));
    }

    let index = parts
        .iter()
        .rposition(|part| part.as_os_str() == "binaries")
        .ok_or_else(|| {
            invalid(format!(
                "Executable is outside the managed binary cache: {}",
                path.display()
            ))
        })?;
    if parts[index + 1..]
        .iter()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(invalid("Invalid executable cache path"));
    }
    let text = |index: usize| {
        parts
            .get(index)
            .and_then(|part| part.as_os_str().to_str())
            .ok_or_else(|| invalid("Invalid executable cache path"))
    };
    let repo = text(index + 1)?;
    let network = text(index + 2)?;
    if network != selected_network {
        return Err(invalid(
            "Executable cache network does not match the selected network; resolve the binary again",
        ));
    }
    let version = text(index + 3)?;
    let relative: PathBuf = parts[index + 4..].iter().collect();
    let relative = relative
        .to_str()
        .ok_or_else(|| invalid("Invalid executable filename"))?
        .replace('\\', "/");
    let binary = match repo {
        "xmrig" => "xmrig",
        "lolMiner-releases" => "lolminer",
        "TARI.Miner" => "tariminer",
        "tor-binaries" => "tor",
        "tari" => match path.file_stem().and_then(|name| name.to_str()) {
            Some("minotari_node") => "minotari_node",
            Some("minotari_merge_mining_proxy") => "mmproxy",
            _ => return Err(invalid("Unknown Tari suite executable")),
        },
        _ => return Err(invalid("Unknown executable repository")),
    };
    let (data, artifact_network) = record_for_network(network)?;
    let platform = platform_key()?;
    let hash = expected_hash(
        &data,
        binary,
        version,
        platform,
        artifact_network,
        &relative,
    )?;
    let root: PathBuf = parts[..index + 4].iter().collect();
    // A same-user process can still replace the path after this check and before spawn.
    // Upstream issue #3471 tracks this remaining check-to-launch race.
    let verified_target = ensure_contained_regular_file(&root, &relative)?;
    verify_file(&verified_target, hash)?;
    // These archives also carry runtime libraries, drivers, transports, and solver binaries.
    // Verify those pinned executable files whenever the selected executable is launched.
    if matches!(binary, "tor" | "xmrig" | "tariminer") {
        let files = data["hashes"][binary]["platforms"][platform]
            .as_object()
            .ok_or_else(|| invalid("Missing executable artifact pins"))?;
        for relative in files.keys() {
            let expected =
                expected_hash(&data, binary, version, platform, artifact_network, relative)?;
            let pinned_path = ensure_contained_regular_file(&root, relative)?;
            verify_file(&pinned_path, expected)?;
        }
    }
    Ok(())
}

#[allow(dead_code)] // Shared with process-wrapper, which only launches native executables.
fn load_pinned_content(
    root: &Path,
    data: &serde_json::Value,
    binary: &str,
    version: &str,
    platform: &str,
    network: &str,
    relative: &str,
) -> io::Result<Vec<u8>> {
    validate_relative_pin_path(relative)?;
    let expected = expected_hash(data, binary, version, platform, network, relative)?;
    let file_path = ensure_contained_regular_file(root, relative)?;
    let file = File::open(&file_path)?;
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Err(invalid(
            "Bridge content file descriptor is not a regular file",
        ));
    }
    if meta.len() > MAX_BRIDGE_CONTENT_BYTES {
        return Err(invalid("Bridge content exceeds maximum allowed asset size"));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(MAX_BRIDGE_CONTENT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_BRIDGE_CONTENT_BYTES) {
        return Err(invalid("Bridge content exceeds maximum allowed asset size"));
    }
    if !format!("{:x}", Sha256::digest(&bytes)).eq_ignore_ascii_case(expected) {
        return Err(invalid(
            "Bridge content SHA-256 mismatch; remove cached tapplet and reinstall using Universe",
        ));
    }
    Ok(bytes)
}

#[allow(dead_code)] // Shared with process-wrapper, which only launches native executables.
fn parse_bridge_cache_root(root: &Path) -> io::Result<(&str, &str)> {
    let parts: Vec<_> = root.components().collect();
    if !matches!(
        parts.first(),
        Some(Component::RootDir | Component::Prefix(_))
    ) || parts
        .iter()
        .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid(format!(
            "Bridge tapplet path must be normalized without traversal components: {}",
            root.display()
        )));
    }
    if parts.len() < 5 {
        return Err(invalid(format!(
            "Bridge tapplet is outside the managed bridge tapplet cache: {}",
            root.display()
        )));
    }
    let [
        Component::Normal(tapplets),
        Component::Normal(bridge),
        Component::Normal(network),
        Component::Normal(version),
    ] = &parts[parts.len() - 4..]
    else {
        return Err(invalid(format!(
            "Bridge tapplet is outside the managed bridge tapplet cache: {}",
            root.display()
        )));
    };
    let (Some("tapplets"), Some("bridge"), Some(network), Some(version)) = (
        tapplets.to_str(),
        bridge.to_str(),
        network.to_str(),
        version.to_str(),
    ) else {
        return Err(invalid(format!(
            "Bridge tapplet is outside the managed bridge tapplet cache: {}",
            root.display()
        )));
    };
    Ok((network, version))
}

#[allow(dead_code)] // Shared with process-wrapper, which only launches native executables.
pub fn load_bridge_content(root: &Path, relative: &str) -> io::Result<Vec<u8>> {
    let (network, version) = parse_bridge_cache_root(root)?;
    let (data, artifact_network) = record_for_network(network)?;
    load_pinned_content(
        root,
        &data,
        "bridge",
        version,
        platform_key()?,
        artifact_network,
        relative,
    )
}

#[allow(dead_code)] // Shared with process-wrapper, which only launches native executables.
pub fn verify_bridge_directory(root: &Path) -> io::Result<()> {
    let (network, version) = parse_bridge_cache_root(root)?;
    let (data, artifact_network) = record_for_network(network)?;
    let platform = platform_key()?;
    let files = data["hashes"]["bridge"]["platforms"][platform]
        .as_object()
        .ok_or_else(|| invalid("Missing bridge executable content pins"))?;
    if files.is_empty() {
        return Err(invalid("Empty bridge executable content pins"));
    }
    let root_meta = std::fs::symlink_metadata(root)?;
    if !root_meta.file_type().is_dir() {
        return Err(invalid(format!(
            "Bridge tapplet directory must not be a symlink or file: {}",
            root.display()
        )));
    }
    for relative in files.keys() {
        validate_relative_pin_path(relative)?;
        let hash = expected_hash(
            &data,
            "bridge",
            version,
            platform,
            artifact_network,
            relative,
        )?;
        let pinned_file = ensure_contained_regular_file(root, relative)?;
        verify_file(&pinned_file, hash)?;
    }
    Ok(())
}

#[allow(dead_code)] // Shared with process-wrapper, which only launches native executables.
pub fn verify_bridge_launch_path(root: &Path, selected_network: &str) -> io::Result<()> {
    let (network, _) = parse_bridge_cache_root(root)?;
    if network != selected_network {
        return Err(invalid(
            "Bridge tapplet cache network does not match the selected network; resolve the tapplet again",
        ));
    }
    verify_bridge_directory(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    fn record() -> serde_json::Value {
        json!({"binaries":{"xmrig":"1.0"},"hashes":{"xmrig":{"version":"1.0","platforms":{"linux-x86_64":{"xmrig-1.0/xmrig":HASH}}}}})
    }
    #[test]
    fn test_expected_hash_exact_selection_accepts_pinned_fixture() {
        assert_eq!(
            expected_hash(
                &record(),
                "xmrig",
                "1.0",
                "linux-x86_64",
                "mainnet",
                "xmrig-1.0/xmrig"
            )
            .expect("valid integrity test fixture"),
            HASH
        );
    }
    #[test]
    fn test_expected_hash_missing_pin_rejects() {
        let mut data = record();
        data["hashes"] = json!({});
        assert!(
            expected_hash(
                &data,
                "xmrig",
                "1.0",
                "linux-x86_64",
                "mainnet",
                "xmrig-1.0/xmrig"
            )
            .is_err()
        );
    }
    #[test]
    fn test_expected_hash_wrong_platform_or_version_rejects() {
        for (version, platform) in [("2.0", "linux-x86_64"), ("1.0", "windows-x86_64")] {
            assert!(
                expected_hash(
                    &record(),
                    "xmrig",
                    version,
                    platform,
                    "mainnet",
                    "xmrig-1.0/xmrig"
                )
                .is_err()
            );
        }
    }
    #[test]
    fn test_verify_file_changed_bytes_rejects() {
        let fixture = tempfile::NamedTempFile::new().expect("valid integrity test fixture");
        std::fs::write(fixture.path(), b"abc").expect("valid integrity test fixture");
        verify_file(fixture.path(), HASH).expect("valid integrity test fixture");
        std::fs::write(fixture.path(), b"abd").expect("valid integrity test fixture");
        assert!(verify_file(fixture.path(), HASH).is_err());
        assert!(verify_file(fixture.path(), "").is_err());
    }
    #[test]
    fn test_load_pinned_content_unlisted_or_changed_file_rejects() {
        let root = tempfile::tempdir().expect("valid integrity test fixture");
        let path = root.path().join("xmrig-1.0");
        std::fs::create_dir_all(&path).expect("valid integrity test fixture");
        std::fs::write(path.join("xmrig"), b"abc").expect("valid integrity test fixture");
        assert_eq!(
            load_pinned_content(
                root.path(),
                &record(),
                "xmrig",
                "1.0",
                "linux-x86_64",
                "mainnet",
                "xmrig-1.0/xmrig"
            )
            .expect("valid integrity test fixture"),
            b"abc"
        );
        std::fs::write(path.join("xmrig"), b"abd").expect("valid integrity test fixture");
        assert!(
            load_pinned_content(
                root.path(),
                &record(),
                "xmrig",
                "1.0",
                "linux-x86_64",
                "mainnet",
                "xmrig-1.0/xmrig"
            )
            .is_err()
        );
        assert!(
            load_pinned_content(
                root.path(),
                &record(),
                "xmrig",
                "1.0",
                "linux-x86_64",
                "mainnet",
                "xmrig-1.0/unlisted.js"
            )
            .is_err()
        );
        assert!(
            load_pinned_content(
                root.path(),
                &record(),
                "xmrig",
                "1.0",
                "linux-x86_64",
                "mainnet",
                "../xmrig-1.0/xmrig"
            )
            .is_err()
        );
    }

    #[test]
    fn test_launch_wrong_network_rejected_before_reading_bytes() {
        let error = verify_launch_path(
            Path::new("/cache/binaries/xmrig/esmeralda/6.27.0/xmrig-6.27.0/xmrig"),
            "mainnet",
        )
        .expect_err("wrong selected network must reject");
        assert!(error.to_string().contains("network"));
    }

    #[test]
    fn test_launch_cache_below_another_binaries_directory() {
        let root = tempfile::tempdir().expect("create cache fixture");
        let path = root
            .path()
            .join("binaries/user/cache/binaries/xmrig/mainnet/6.27.0/xmrig-6.27.0")
            .join(if cfg!(windows) { "xmrig.exe" } else { "xmrig" });
        let error = verify_launch_path(&path, "mainnet").expect_err("fixture file is absent");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn test_version_records_current_versions_require_matching_pins() {
        pin_manifest::validate_version_records().expect("valid integrity test fixture");
    }

    #[cfg(unix)]
    #[test]
    fn test_verify_file_and_load_pinned_content_reject_symlinks() {
        use std::os::unix::fs::symlink;

        let outside = tempfile::tempdir().expect("outside dir");
        let outside_file = outside.path().join("planted");
        std::fs::write(&outside_file, b"abc").expect("write outside file");

        let root = tempfile::tempdir().expect("cache root");
        let sub = root.path().join("xmrig-1.0");
        std::fs::create_dir_all(&sub).expect("create subdir");
        let link_file = sub.join("xmrig");
        symlink(&outside_file, &link_file).expect("symlink file");

        assert!(
            verify_file(&link_file, HASH).is_err(),
            "verify_file must reject symlinked files"
        );
        assert!(
            load_pinned_content(
                root.path(),
                &record(),
                "xmrig",
                "1.0",
                "linux-x86_64",
                "mainnet",
                "xmrig-1.0/xmrig"
            )
            .is_err(),
            "load_pinned_content must reject symlinked files"
        );

        let outside_sub = outside.path().join("real_sub");
        std::fs::create_dir_all(&outside_sub).expect("outside sub");
        std::fs::write(outside_sub.join("xmrig"), b"abc").expect("write real xmrig");

        let root2 = tempfile::tempdir().expect("cache root 2");
        symlink(&outside_sub, root2.path().join("xmrig-1.0")).expect("symlink subdir");
        assert!(
            load_pinned_content(
                root2.path(),
                &record(),
                "xmrig",
                "1.0",
                "linux-x86_64",
                "mainnet",
                "xmrig-1.0/xmrig"
            )
            .is_err(),
            "load_pinned_content must reject symlinked intermediate directories"
        );
    }

    #[test]
    fn test_verify_bridge_directory_and_launch_path_reject_unmanaged_or_traversal_paths() {
        let unmanaged_err = verify_bridge_directory(Path::new("/tmp/unmanaged/mainnet/0.4.2"))
            .expect_err("unmanaged bridge path must reject");
        assert_eq!(unmanaged_err.kind(), io::ErrorKind::PermissionDenied);

        let wrong_net_err = verify_bridge_launch_path(
            Path::new("/cache/tapplets/bridge/esmeralda/0.5.0"),
            "mainnet",
        )
        .expect_err("wrong bridge network must reject before reading bytes");
        assert_eq!(wrong_net_err.kind(), io::ErrorKind::PermissionDenied);
        assert!(wrong_net_err.to_string().contains("network"));

        let traversal_err = verify_launch_path(
            Path::new("/tmp/../cache/binaries/xmrig/mainnet/6.27.0/xmrig-6.27.0/xmrig"),
            "mainnet",
        )
        .expect_err("traversal launch path must reject");
        assert_eq!(traversal_err.kind(), io::ErrorKind::PermissionDenied);
    }
}
