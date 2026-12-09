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

use std::{fs, future::Future, io::Write, path::Path, pin::Pin, time::Duration};

use sysinfo::{Pid, ProcessesToUpdate, System};

use crate::process_adapter::ProcessStartupSpec;
use crate::process_wrapper;

pub fn launch_child_process(
    file_path: &Path,
    current_dir: &Path,
    envs: Option<&std::collections::HashMap<String, String>>,
    args: &[String],
    allow_output: bool,
) -> Result<tokio::process::Child, anyhow::Error> {
    let network = tari_common::configuration::Network::get_current_or_user_setting_or_default()
        .to_string()
        .to_lowercase();
    crate::executable_integrity::verify_launch_path(file_path, &network)?;

    let stdout = if allow_output {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    };
    let stderr = if allow_output {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    };

    let (actual_binary, actual_args) = if let Some(wrapper_path) =
        process_wrapper::get_wrapper_path()
    {
        let parent_pid = std::process::id().to_string();
        let mut wrapper_args = vec![parent_pid, network, file_path.to_string_lossy().to_string()];
        wrapper_args.extend(args.iter().cloned());
        (wrapper_path, wrapper_args)
    } else {
        (file_path.to_path_buf(), args.to_vec())
    };

    #[cfg(not(target_os = "windows"))]
    {
        Ok(tokio::process::Command::new(&actual_binary)
            .args(&actual_args)
            .current_dir(current_dir)
            .envs(envs.cloned().unwrap_or_default())
            .stdout(stdout)
            .stderr(stderr)
            .kill_on_drop(true)
            .spawn()?)
    }
    #[cfg(target_os = "windows")]
    {
        use crate::consts::PROCESS_CREATION_NO_WINDOW;

        Ok(tokio::process::Command::new(&actual_binary)
            .args(&actual_args)
            .current_dir(current_dir)
            .envs(envs.cloned().unwrap_or_default())
            .stdout(stdout)
            .stderr(stderr)
            .kill_on_drop(true)
            .creation_flags(PROCESS_CREATION_NO_WINDOW)
            .spawn()?)
    }
}

// pub async fn launch_and_get_outputs(
//     file_path: &Path,
//     args: Vec<String>,
// ) -> Result<Vec<u8>, anyhow::Error> {
//     #[cfg(not(target_os = "windows"))]
//     {
//         let child = tokio::process::Command::new(file_path)
//             .args(args)
//             .stdout(std::process::Stdio::piped())
//             .kill_on_drop(true)
//             .spawn()?;

//         let output = child.wait_with_output().await?;
//         Ok(output.stdout.as_slice().to_vec())
//     }

//     #[cfg(target_os = "windows")]
//     {
//         use crate::consts::PROCESS_CREATION_NO_WINDOW;
//         let child = tokio::process::Command::new(file_path)
//             .args(args)
//             .stdout(std::process::Stdio::piped())
//             .kill_on_drop(true)
//             .creation_flags(PROCESS_CREATION_NO_WINDOW)
//             .spawn()?;

//         let output = child.wait_with_output().await?;
//         Ok(output.stdout.as_slice().to_vec())
//     }
// }

pub async fn retry_with_backoff<T, R, E>(
    mut f: T,
    increment_in_secs: u64,
    max_retries: u64,
    operation_name: &str,
) -> anyhow::Result<R>
where
    T: FnMut() -> Pin<Box<dyn Future<Output = Result<R, E>> + Send>>,
    E: std::error::Error,
{
    let range_size = increment_in_secs * max_retries + 1;

    for i in (0..range_size).step_by(usize::try_from(increment_in_secs)?) {
        tokio::time::sleep(Duration::from_secs(i)).await;

        let result = f().await;
        match result {
            Ok(res) => return Ok(res),
            Err(e) => {
                if i == range_size - 1 {
                    return Err(anyhow::anyhow!(
                        "Max retries reached, {} failed. Last error: {:?}",
                        operation_name,
                        e
                    ));
                }
            }
        }
    }
    Err(anyhow::anyhow!(
        "Max retries reached, {} failed without capturing error",
        operation_name
    ))
}

pub fn write_pid_file(spec: &ProcessStartupSpec, id: u32) -> Result<(), String> {
    // Record the process start time alongside the PID. On the next launch this
    // lets cleanup tell our process apart from an unrelated one that reused the
    // PID after we exited (the start time would differ). Legacy single-line pid
    // files remain valid and simply fall back to path-only validation.
    // A freshly spawned process may not be visible to sysinfo for a few ms, so
    // retry briefly before falling back to a legacy (start-time-less) pid file.
    let mut sys = System::new();
    let mut start_time = None;
    for _ in 0..5 {
        sys.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(id)]));
        if let Some(process) = sys.process(Pid::from_u32(id)) {
            start_time = Some(process.start_time());
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let contents = match start_time {
        Some(start_time) => format!("{id}\n{start_time}"),
        None => {
            log::warn!(
                "Could not read start time for process {id}; writing legacy pid file without start-time hardening"
            );
            id.to_string()
        }
    };

    let mut file = fs::File::create(spec.data_dir.join(spec.pid_file_name.clone()))
        .map_err(|e| format!("Failed to create PID file: {e}"))?;
    file.write_all(contents.as_bytes())
        .map_err(|e| format!("Failed to write PID file: {e}"))?;
    file.flush()
        .map_err(|e| format!("Failed to flush PID file: {e}"))?;
    Ok(())
}

/// Time to wait for graceful shutdown before sending SIGKILL.
#[cfg(windows)]
const GRACEFUL_SHUTDOWN_WAIT_SECS: u64 = 10;

/// Must stay longer than process-wrapper's `GRACEFUL_SHUTDOWN_SECS` (10s) plus its
/// poll interval, so the wrapper SIGKILLs its child group before we SIGKILL the
/// wrapper; otherwise the child is orphaned on macOS (no PDEATHSIG there).
#[cfg(unix)]
const WRAPPER_SHUTDOWN_WAIT_SECS: u64 = 15;

/// Gracefully terminate a child process.
///
/// On Unix: Sends SIGTERM first (so the process-wrapper can catch it and clean up),
/// waits for graceful shutdown, then falls back to SIGKILL if needed.
///
/// On Windows: Uses taskkill /T to terminate the entire process tree (wrapper + child).
/// A non-forced attempt is made first, followed by a forced kill if needed.
/// Direct TerminateProcess (child.kill()) only kills the wrapper and orphans the child,
/// so taskkill /T is required to clean up the whole tree.
pub async fn graceful_kill(child: &mut tokio::process::Child) -> Result<(), std::io::Error> {
    if let Some(pid) = child.id() {
        #[cfg(unix)]
        terminate_wrapper(child, pid, Duration::from_secs(WRAPPER_SHUTDOWN_WAIT_SECS)).await?;

        #[cfg(windows)]
        {
            use crate::consts::PROCESS_CREATION_NO_WINDOW;

            let pid_str = pid.to_string();

            // Attempt non-forced tree kill first
            let _ = tokio::process::Command::new("taskkill")
                .args(["/T", "/PID", &pid_str])
                .creation_flags(PROCESS_CREATION_NO_WINDOW)
                .output()
                .await;

            // Wait for the process to exit
            let deadline =
                std::time::Instant::now() + Duration::from_secs(GRACEFUL_SHUTDOWN_WAIT_SECS);
            while std::time::Instant::now() < deadline {
                if let Ok(Some(_)) = child.try_wait() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }

            // Force kill the entire tree if still alive
            let _ = tokio::process::Command::new("taskkill")
                .args(["/F", "/T", "/PID", &pid_str])
                .creation_flags(PROCESS_CREATION_NO_WINDOW)
                .output()
                .await;

            if let Ok(Some(_)) = child.try_wait() {
                return Ok(());
            }

            // Last resort: TerminateProcess on the wrapper handle
            let _ = child.kill().await;
        }
    } else {
        child.kill().await?;
    }

    Ok(())
}

/// SIGTERMs the process-wrapper and waits up to `wait` for it to exit before
/// force-killing it and its children's process groups.
#[cfg(unix)]
async fn terminate_wrapper(
    child: &mut tokio::process::Child,
    pid: u32,
    wait: Duration,
) -> Result<(), std::io::Error> {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;

    let _ = kill(Pid::from_raw(pid.cast_signed()), Signal::SIGTERM);

    let deadline = std::time::Instant::now() + wait;
    while std::time::Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // The wrapper is stuck: kill its children's process groups ourselves before
    // they get reparented and become untraceable. A group whose id equals the
    // child's pid can only be the one that child created, never the app's own.
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::All);
    for (child_pid, _) in sys
        .processes()
        .iter()
        .filter(|(_, p)| p.parent() == Some(sysinfo::Pid::from_u32(pid)))
    {
        let _ = kill(
            Pid::from_raw(-(child_pid.as_u32().cast_signed())),
            Signal::SIGKILL,
        );
    }

    child.kill().await?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    use std::os::unix::process::ExitStatusExt;
    use tokio::io::AsyncBufReadExt;

    /// Spawns `sh -c script` and returns it with the first line it prints.
    async fn spawn_fake_wrapper(script: &str) -> (tokio::process::Child, String) {
        let mut wrapper = tokio::process::Command::new("sh")
            .args(["-c", script])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("spawn wrapper");
        let mut line = String::new();
        tokio::io::BufReader::new(wrapper.stdout.take().expect("stdout"))
            .read_line(&mut line)
            .await
            .expect("read wrapper output");
        (wrapper, line)
    }

    #[tokio::test]
    async fn graceful_kill_returns_once_wrapper_exits_on_its_own() {
        let (mut wrapper, _) = spawn_fake_wrapper(
            "trap 'sleep 0.5; exit 0' TERM; echo ready; while :; do sleep 0.1; done",
        )
        .await;

        let started = std::time::Instant::now();
        graceful_kill(&mut wrapper).await.expect("graceful_kill");

        assert!(started.elapsed() < Duration::from_secs(5));
        let status = wrapper.try_wait().expect("try_wait").expect("exited");
        assert_eq!(status.signal(), None, "wrapper was killed: {status:?}");
        assert_eq!(status.code(), Some(0));
    }

    #[tokio::test]
    async fn terminate_wrapper_kills_child_group_of_wrapper_that_ignores_sigterm() {
        // A wedged process-wrapper: ignores SIGTERM and runs its child in its own
        // process group. perl's setpgrp is used because sh job control (`set -m`)
        // is off without a tty in dash, and macOS has no setsid binary.
        let (mut wrapper, line) = spawn_fake_wrapper(
            "trap '' TERM; perl -e 'setpgrp; exec qw(sleep 1000)' & echo $!; while :; do sleep 1; done",
        )
        .await;
        let child_pid: i32 = line.trim().parse().expect("child pid");
        let child_group = Pid::from_raw(-child_pid);
        let mut has_own_group = false;
        for _ in 0..20 {
            if kill(child_group, None).is_ok() {
                has_own_group = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(has_own_group, "test setup: child is not in its own group");

        let wrapper_pid = wrapper.id().expect("wrapper pid");
        terminate_wrapper(&mut wrapper, wrapper_pid, Duration::from_secs(1))
            .await
            .expect("terminate_wrapper");

        assert!(wrapper.try_wait().expect("try_wait").is_some());
        // The orphaned child is reaped by init/launchd asynchronously.
        let mut child_gone = false;
        for _ in 0..20 {
            if kill(Pid::from_raw(child_pid), None).is_err() {
                child_gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !child_gone {
            let _ = kill(child_group, Signal::SIGKILL);
        }
        assert!(child_gone, "wrapper's child survived terminate_wrapper");
    }
}
