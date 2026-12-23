use anyhow::Result;
use skemer_core::models::{ApplyOutcome, UpdatePlan};
use skemer_core::sources::{npm_available, NpmCli, NpmSource};
use skemer_core::Settings;
use tauri::AppHandle;

use crate::user_job::{self, UserJob};

const NPM_ENV: [(&str, &str); 4] = [
    ("NO_COLOR", "1"),
    ("NPM_CONFIG_UPDATE_NOTIFIER", "false"),
    ("NPM_CONFIG_AUDIT", "false"),
    ("NPM_CONFIG_FUND", "false"),
];

/// Add user-owned global npm packages to a plan. Returns a warning when npm is
/// unavailable to update its global prefix safely.
pub fn add_npm(plan: &mut UpdatePlan, settings: &Settings) -> Vec<String> {
    let mut warnings = Vec::new();
    if !settings.include_npm || !npm_available() {
        return warnings;
    }

    match NpmCli.check() {
        Ok(items) => plan.items.extend(items),
        Err(error) => warnings.push(format!("npm global: {error}")),
    }

    plan.items.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.name.cmp(&right.name))
    });
    plan.total_download_bytes = plan.items.iter().map(|item| item.download_bytes).sum();
    plan.reboot_suggested =
        plan.reboot_suggested || plan.items.iter().any(|item| item.reboot_suggested);

    warnings
}

/// Update global npm packages as the desktop user.
pub async fn apply_global(app: &AppHandle) -> Result<ApplyOutcome> {
    user_job::run(
        app,
        UserJob {
            program: "npm",
            args: &["update", "-g", "--no-audit", "--no-fund"],
            envs: &NPM_ENV,
            progress_message: "Updating global npm packages",
            failure_message: "npm global update failed",
        },
    )
    .await
}
