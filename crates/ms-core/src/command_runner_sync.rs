//! Blocking (`std::process::Command`) implementation for `CommandRunner`.

use crate::command_runner::{
    is_executable_file, CommandFailure, CommandOutput, CommandSpec, RollingTail,
    READ_CHUNK_BYTES, SIGNAL_EXIT_FALLBACK,
};
use std::io::{Read, Write};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// Polling sleep interval for blocking `run_raw_sync` timeout loop (`5 ms`).
const SYNC_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Runs `spec` synchronously (`std::process::Command`) and returns `CommandOutput`.
pub fn run_raw_sync(spec: &CommandSpec<'_>) -> Result<CommandOutput, CommandFailure> {
    if !is_executable_file(spec.executable) {
        return Err(CommandFailure::Missing);
    }
    let mut cmd = std::process::Command::new(spec.executable);
    cmd.args(spec.args);
    if spec.clear_env {
        cmd.env_clear();
    }
    for (k, v) in spec.env {
        cmd.env(k, v);
    }
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.stdin(if spec.stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });

    let mut child = cmd.spawn().map_err(|_| CommandFailure::Missing)?;
    if let Some(input_bytes) = spec.stdin {
        spawn_sync_stdin(child.stdin.take(), input_bytes.to_vec());
    }
    let stdout_pipe = child.stdout.take().expect("stdout piped");
    let stderr_pipe = child.stderr.take().expect("stderr piped");
    let stdout_limit = spec.max_stdout_bytes;
    let stderr_limit = spec.max_stderr_tail_bytes;

    let stdout_handle = std::thread::spawn(move || collect_stdout_sync(stdout_pipe, stdout_limit));
    let stderr_handle = std::thread::spawn(move || collect_stderr_sync(stderr_pipe, stderr_limit));

    let deadline = Instant::now() + spec.timeout;
    let timed_out = wait_child_until_deadline(&mut child, &stdout_handle, deadline);

    if timed_out {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stdout_handle.join();
        let stderr_bytes = stderr_handle.join().unwrap_or_default();
        return Ok(CommandOutput {
            exit_code: SIGNAL_EXIT_FALLBACK,
            stdout: Vec::new(),
            stderr: stderr_bytes,
            timed_out: true,
        });
    }

    let stdout_res = stdout_handle.join().unwrap_or(Ok(Vec::new()));
    let Ok(stdout_bytes) = stdout_res else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = stderr_handle.join();
        return Err(CommandFailure::TooMuchOutput);
    };
    let status = child.wait().ok();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    let exit_code = status
        .and_then(|s| s.code())
        .unwrap_or(SIGNAL_EXIT_FALLBACK);
    Ok(CommandOutput {
        exit_code,
        stdout: stdout_bytes,
        stderr: stderr_bytes,
        timed_out: false,
    })
}

fn wait_child_until_deadline(
    child: &mut std::process::Child,
    stdout_handle: &std::thread::JoinHandle<Result<Vec<u8>, CommandFailure>>,
    deadline: Instant,
) -> bool {
    loop {
        if stdout_handle.is_finished() {
            let _ = child.try_wait();
            return false;
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            return false;
        }
        if Instant::now() >= deadline {
            return true;
        }
        std::thread::sleep(SYNC_POLL_INTERVAL);
    }
}

fn spawn_sync_stdin(stdin_opt: Option<std::process::ChildStdin>, data: Vec<u8>) {
    let Some(mut pipe) = stdin_opt else {
        return;
    };
    std::thread::spawn(move || {
        let _ = pipe.write_all(&data);
        drop(pipe);
    });
}

fn collect_stdout_sync(
    mut pipe: std::process::ChildStdout,
    max_bytes: usize,
) -> Result<Vec<u8>, CommandFailure> {
    let mut collected = Vec::new();
    let mut buf = [0u8; READ_CHUNK_BYTES];
    loop {
        let n = pipe.read(&mut buf).unwrap_or(0);
        if n == 0 {
            return Ok(collected);
        }
        collected.extend_from_slice(&buf[..n]);
        if collected.len() > max_bytes {
            return Err(CommandFailure::TooMuchOutput);
        }
    }
}

fn collect_stderr_sync(mut pipe: std::process::ChildStderr, tail_limit: usize) -> Vec<u8> {
    let mut tail = RollingTail::new(tail_limit);
    let mut buf = [0u8; READ_CHUNK_BYTES];
    loop {
        let n = pipe.read(&mut buf).unwrap_or(0);
        if n == 0 {
            return tail.into_vec();
        }
        tail.append(&buf[..n]);
    }
}
