//! Safe subprocess execution without a shell (`MSCore/CommandRunner.swift`).
//!
//! Provides both `async` (`tokio::process::Command`) and blocking/sync execution with:
//! - Executable existence & permission check (`CommandFailure::Missing`),
//! - Argument list without shell interpolation,
//! - Optional isolated or extra environment variables,
//! - Optional `stdin` byte streaming (ignoring `EPIPE` if child exits early),
//! - Wall-clock timeout with child kill (`timed_out` / `CommandFailure::TimedOut`),
//! - Bounded `stdout` cap (default `4 MiB`, `CommandFailure::TooMuchOutput`),
//! - Bounded `stderr` rolling tail cap (default `4 KiB`).

use std::collections::VecDeque;
use std::ffi::CString;
use std::future::poll_fn;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub use crate::command_runner_sync::run_raw_sync;

/// Default maximum `stdout` bytes collected before aborting (`4 MiB`).
pub const DEFAULT_STDOUT_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Default maximum `stderr` tail bytes retained (`4 KiB`).
pub const DEFAULT_STDERR_TAIL_BYTES: usize = 4 * 1024;

/// Read buffer chunk size when streaming child pipes.
pub(crate) const READ_CHUNK_BYTES: usize = 8 * 1024;

/// Fallback exit code when a Unix process dies from a signal (`-1`).
pub(crate) const SIGNAL_EXIT_FALLBACK: i32 = -1;

/// Failure modes matching Swift `CommandFailure`.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CommandFailure {
    /// Executable file does not exist or does not have execute permission.
    #[error("executable is missing or not executable")]
    Missing,
    /// Process exceeded its timeout and was terminated.
    #[error("command timed out")]
    TimedOut,
    /// Process wrote more than `max_stdout_bytes` to stdout and was terminated.
    #[error("command produced too much output")]
    TooMuchOutput,
    /// Process exited with a non-zero status and captured `stderr` tail text.
    #[error("command failed with status {0}: {1}")]
    Failed(i32, String),
}

/// Configuration options for running a command via `CommandRunner`.
#[derive(Debug, Clone)]
pub struct CommandSpec<'a> {
    /// Path to executable binary (never passed through `/bin/sh`).
    pub executable: &'a Path,
    /// Arguments passed directly to `execve`.
    pub args: &'a [&'a str],
    /// Optional environment variable pairs `(key, value)`.
    pub env: &'a [(&'a str, &'a str)],
    /// When `true`, clears inherited environment before applying `env` (used by `SshProcess`).
    pub clear_env: bool,
    /// Optional bytes written to child `stdin` (when `None`, `stdin` is `/dev/null`).
    pub stdin: Option<&'a [u8]>,
    /// Maximum execution duration before killing child.
    pub timeout: Duration,
    /// Maximum `stdout` bytes allowed before killing child with `TooMuchOutput`.
    pub max_stdout_bytes: usize,
    /// Maximum trailing `stderr` bytes retained.
    pub max_stderr_tail_bytes: usize,
}

impl<'a> CommandSpec<'a> {
    /// Creates a `CommandSpec` with default caps (`4 MiB` stdout, `4 KiB` stderr tail) and inherited env.
    pub fn new(executable: &'a Path, args: &'a [&'a str], timeout: Duration) -> Self {
        Self {
            executable,
            args,
            env: &[],
            clear_env: false,
            stdin: None,
            timeout,
            max_stdout_bytes: DEFAULT_STDOUT_MAX_BYTES,
            max_stderr_tail_bytes: DEFAULT_STDERR_TAIL_BYTES,
        }
    }
}

/// Structured output returned by `run_raw_async` / `run_raw_sync` before mapping non-zero exit or timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    /// Exit status code (`0` on normal exit; `-1` if killed by signal without code).
    pub exit_code: i32,
    /// Captured `stdout` bytes (up to `max_stdout_bytes`).
    pub stdout: Vec<u8>,
    /// Captured trailing `stderr` bytes (up to `max_stderr_tail_bytes`).
    pub stderr: Vec<u8>,
    /// True if the process exceeded `timeout` and was killed.
    pub timed_out: bool,
}

impl CommandOutput {
    /// Lossily converts `stderr` tail bytes to UTF-8 text.
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }

    /// Lossily converts `stdout` bytes to UTF-8 text.
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// Checks `access(path, X_OK)` and confirms `path` is a regular file (matching `FileManager.isExecutableFile`).
pub fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a valid NUL-terminated C string pointing to owned memory.
    let rc = unsafe { libc::access(c_path.as_ptr(), libc::X_OK) };
    rc == 0
}

pub(crate) struct RollingTail {
    buf: VecDeque<u8>,
    limit: usize,
}

impl RollingTail {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(limit.min(DEFAULT_STDERR_TAIL_BYTES)),
            limit,
        }
    }

    pub(crate) fn append(&mut self, chunk: &[u8]) {
        if self.limit == 0 {
            return;
        }
        let keep = if chunk.len() >= self.limit {
            self.buf.clear();
            &chunk[chunk.len() - self.limit..]
        } else {
            chunk
        };
        let overflow = (self.buf.len() + keep.len()).saturating_sub(self.limit);
        for _ in 0..overflow {
            let _ = self.buf.pop_front();
        }
        self.buf.extend(keep.iter().copied());
    }

    pub(crate) fn into_vec(self) -> Vec<u8> {
        self.buf.into_iter().collect()
    }
}

/// Runs `spec` asynchronously using `tokio::process::Command` and returns `CommandOutput`
/// (setting `timed_out: true` on timeout, failing early on `Missing` or `TooMuchOutput`).
pub async fn run_raw_async(spec: &CommandSpec<'_>) -> Result<CommandOutput, CommandFailure> {
    if !is_executable_file(spec.executable) {
        return Err(CommandFailure::Missing);
    }
    let mut cmd = tokio::process::Command::new(spec.executable);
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
    cmd.kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|_| CommandFailure::Missing)?;
    if let Some(input_bytes) = spec.stdin {
        spawn_async_stdin(child.stdin.take(), input_bytes.to_vec());
    }
    let stdout_pipe = child.stdout.take().expect("stdout piped");
    let stderr_pipe = child.stderr.take().expect("stderr piped");

    let stderr_limit = spec.max_stderr_tail_bytes;
    let stderr_task =
        tokio::spawn(async move { collect_stderr_async(stderr_pipe, stderr_limit).await });
    let stdout_limit = spec.max_stdout_bytes;
    let stdout_task =
        tokio::spawn(async move { collect_stdout_async(stdout_pipe, stdout_limit).await });

    let wait_res = tokio::time::timeout(spec.timeout, async {
        let out_res = stdout_task.await.unwrap_or(Ok(Vec::new()));
        match out_res {
            Err(err) => Err(err),
            Ok(stdout_bytes) => {
                let status = child.wait().await.ok();
                Ok((stdout_bytes, status))
            }
        }
    })
    .await;

    match wait_res {
        Err(_elapsed) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let stderr_bytes = stderr_task.await.unwrap_or_default();
            Ok(CommandOutput {
                exit_code: SIGNAL_EXIT_FALLBACK,
                stdout: Vec::new(),
                stderr: stderr_bytes,
                timed_out: true,
            })
        }
        Ok(Err(failure)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let _ = stderr_task.await;
            Err(failure)
        }
        Ok(Ok((stdout_bytes, status_opt))) => {
            let stderr_bytes = stderr_task.await.unwrap_or_default();
            let exit_code = status_opt
                .and_then(|s| s.code())
                .unwrap_or(SIGNAL_EXIT_FALLBACK);
            Ok(CommandOutput {
                exit_code,
                stdout: stdout_bytes,
                stderr: stderr_bytes,
                timed_out: false,
            })
        }
    }
}

fn spawn_async_stdin(stdin_opt: Option<tokio::process::ChildStdin>, data: Vec<u8>) {
    let Some(mut pipe) = stdin_opt else {
        return;
    };
    tokio::spawn(async move {
        let mut offset = 0usize;
        while offset < data.len() {
            let written =
                poll_fn(|cx| Pin::new(&mut pipe).poll_write(cx, &data[offset..])).await;
            let Ok(n) = written else {
                break;
            };
            if n == 0 {
                break;
            }
            offset += n;
        }
        let _ = poll_fn(|cx| Pin::new(&mut pipe).poll_shutdown(cx)).await;
    });
}

async fn read_chunk_async<R: AsyncRead + Unpin>(pipe: &mut R, buf: &mut [u8]) -> usize {
    poll_fn(|cx| {
        let mut rbuf = ReadBuf::new(buf);
        match Pin::new(&mut *pipe).poll_read(cx, &mut rbuf) {
            std::task::Poll::Ready(Ok(())) => std::task::Poll::Ready(rbuf.filled().len()),
            std::task::Poll::Ready(Err(_)) => std::task::Poll::Ready(0),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    })
    .await
}

async fn collect_stdout_async(
    mut pipe: tokio::process::ChildStdout,
    max_bytes: usize,
) -> Result<Vec<u8>, CommandFailure> {
    let mut collected = Vec::new();
    let mut buf = [0u8; READ_CHUNK_BYTES];
    loop {
        let n = read_chunk_async(&mut pipe, &mut buf).await;
        if n == 0 {
            return Ok(collected);
        }
        collected.extend_from_slice(&buf[..n]);
        if collected.len() > max_bytes {
            return Err(CommandFailure::TooMuchOutput);
        }
    }
}

async fn collect_stderr_async(mut pipe: tokio::process::ChildStderr, tail_limit: usize) -> Vec<u8> {
    let mut tail = RollingTail::new(tail_limit);
    let mut buf = [0u8; READ_CHUNK_BYTES];
    loop {
        let n = read_chunk_async(&mut pipe, &mut buf).await;
        if n == 0 {
            return tail.into_vec();
        }
        tail.append(&buf[..n]);
    }
}

/// Namespace struct matching Swift `CommandRunner.run(...)` plus raw output helpers.
pub struct CommandRunner;

impl CommandRunner {
    /// Runs `spec` asynchronously, mapping timeout to `CommandFailure::TimedOut` and non-zero
    /// exit status to `CommandFailure::Failed(code, stderr_tail)`, returning `stdout` bytes on exit `0`.
    pub async fn run_async(spec: &CommandSpec<'_>) -> Result<Vec<u8>, CommandFailure> {
        let out = run_raw_async(spec).await?;
        Self::finish_checked(out)
    }

    /// Runs `spec` synchronously, mapping timeout and non-zero exit to `CommandFailure`.
    pub fn run_sync(spec: &CommandSpec<'_>) -> Result<Vec<u8>, CommandFailure> {
        let out = run_raw_sync(spec)?;
        Self::finish_checked(out)
    }

    /// Runs `spec` asynchronously and returns the full `CommandOutput` (`exit_code`, `stdout`, `stderr`, `timed_out`).
    pub async fn exec_async(spec: &CommandSpec<'_>) -> Result<CommandOutput, CommandFailure> {
        run_raw_async(spec).await
    }

    /// Runs `spec` synchronously and returns the full `CommandOutput` (`exit_code`, `stdout`, `stderr`, `timed_out`).
    pub fn exec_sync(spec: &CommandSpec<'_>) -> Result<CommandOutput, CommandFailure> {
        run_raw_sync(spec)
    }

    fn finish_checked(out: CommandOutput) -> Result<Vec<u8>, CommandFailure> {
        if out.timed_out {
            return Err(CommandFailure::TimedOut);
        }
        if out.exit_code != 0 {
            let stderr_text = out.stderr_text();
            return Err(CommandFailure::Failed(out.exit_code, stderr_text));
        }
        Ok(out.stdout)
    }
}
