use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};

use anyhow::{anyhow, Context, Result};
use skemer_core::models::ApplyOutcome;
use skemer_core::{plan, CancelHandle};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

static USER_CANCEL: OnceLock<Mutex<Option<CancelHandle>>> = OnceLock::new();

fn user_cancel() -> &'static Mutex<Option<CancelHandle>> {
    USER_CANCEL.get_or_init(|| Mutex::new(None))
}

struct CancelGuard;

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = user_cancel().lock() {
            *slot = None;
        }
    }
}

/// A command that updates a user-owned source. It runs as the desktop user in
/// the window child process, never through the root helper.
pub struct UserJob<'a> {
    pub program: &'a str,
    pub args: &'a [&'a str],
    pub envs: &'a [(&'a str, &'a str)],
    pub progress_message: &'a str,
    pub failure_message: &'a str,
}

pub async fn run(app: &AppHandle, job: UserJob<'_>) -> Result<ApplyOutcome> {
    let cancel = CancelHandle::default();
    {
        let mut slot = user_cancel()
            .lock()
            .map_err(|_| anyhow!("the user update cancel lock is poisoned"))?;
        *slot = Some(cancel.clone());
    }
    let _guard = CancelGuard;

    let _ = app.emit(
        "skemer://update-progress",
        serde_json::json!({
            "percent": 95,
            "message": job.progress_message,
        }),
    );

    let mut command = tokio::process::Command::new(job.program);
    command
        .args(job.args)
        .envs(job.envs.iter().copied())
        .env("LC_ALL", "C")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = command
        .spawn()
        .with_context(|| format!("run {}", job.program))?;
    cancel.set_pid(child.id());
    if cancel.is_cancelled() {
        cancel.cancel();
    }

    let (line_tx, mut line_rx) = mpsc::channel::<String>(256);
    if let Some(stdout) = child.stdout.take() {
        let sender = line_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if sender.send(line).await.is_err() {
                    break;
                }
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let sender = line_tx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if sender.send(line).await.is_err() {
                    break;
                }
            }
        });
    }
    drop(line_tx);

    let wait = tokio::spawn(async move { child.wait().await });

    let mut log_tail: VecDeque<String> = VecDeque::with_capacity(200);
    while let Some(line) = line_rx.recv().await {
        let line = line.trim_end().to_string();
        if line.is_empty() {
            continue;
        }
        let _ = app.emit("skemer://update-log", serde_json::json!({ "line": line }));
        if log_tail.len() == 200 {
            log_tail.pop_front();
        }
        log_tail.push_back(line);
    }

    let status = wait.await.context("join the update wait task")??;
    let cancelled = cancel.is_cancelled() && !status.success();
    cancel.set_pid(None);

    let log = log_tail.into_iter().collect::<Vec<_>>().join("\n");
    let success = status.success() && !cancelled;
    let error = if success {
        None
    } else if cancelled {
        Some("Update cancelled.".to_string())
    } else {
        Some(plan::failure_message(&log))
    };

    let _ = app.emit(
        "skemer://update-progress",
        serde_json::json!({
            "percent": if success { 100 } else { 95 },
            "message": if success {
                "Update complete"
            } else if cancelled {
                "Update cancelled"
            } else {
                job.failure_message
            },
        }),
    );

    Ok(ApplyOutcome {
        success,
        cancelled,
        held_packages: Vec::new(),
        reboot_suggested: false,
        log_tail: log,
        error,
        candidates: Vec::new(),
    })
}

/// Ask the running user-side update to stop.
pub fn cancel() {
    if let Ok(slot) = user_cancel().lock() {
        if let Some(handle) = slot.as_ref() {
            handle.cancel();
        }
    }
}

pub fn combine_logs(first: String, second: String) -> String {
    if first.is_empty() {
        second
    } else if second.is_empty() {
        first
    } else {
        format!("{first}\n{second}")
    }
}
