use anyhow::Result;
use skemer_core::models::{ApplyOutcome, UpdatePlan};
use skemer_core::sources::{flatpak_available, FlatpakCli, FlatpakScope, FlatpakSource};
use skemer_core::Settings;
use tauri::AppHandle;

use crate::user_job::{self, UserJob};

/// Add the enabled Flatpak scopes to a plan. Returns warnings for scopes that
/// could not be read.
pub fn add_flatpak(plan: &mut UpdatePlan, settings: &Settings) -> Vec<String> {
    let mut warnings = Vec::new();
    if !flatpak_available() {
        return warnings;
    }

    let mut scopes = Vec::new();
    if settings.include_flatpak_system {
        scopes.push(FlatpakScope::System);
    }
    if settings.include_flatpak_user {
        scopes.push(FlatpakScope::User);
    }

    for scope in scopes {
        match FlatpakCli.check(scope) {
            Ok(items) => plan.items.extend(items),
            Err(error) => warnings.push(format!("{}: {error}", scope.source().label())),
        }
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

/// Update the user Flatpak installation as the desktop user.
pub async fn apply_user(app: &AppHandle) -> Result<ApplyOutcome> {
    user_job::run(
        app,
        UserJob {
            program: "flatpak",
            args: &["--user", "update", "-y", "--noninteractive"],
            envs: &[],
            progress_message: "Updating Flatpak user apps",
            failure_message: "Flatpak user update failed",
        },
    )
    .await
}
