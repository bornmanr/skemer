use anyhow::Result;
use skemer_core::{Settings, UpdatePlan};

use crate::{flatpak, helper, npm};

/// Build one complete plan: the helper's system plan plus the enabled user
/// sources (Flatpak and global npm). Used by the Tauri command and the
/// periodic checker.
pub async fn build() -> Result<UpdatePlan> {
    let settings = Settings::load().unwrap_or_default();
    let mut plan = helper::check().await?;
    let mut warnings = plan.warnings.clone();

    let (plan, user_warnings) = tokio::task::spawn_blocking(move || {
        let mut warnings = flatpak::add_flatpak(&mut plan, &settings);
        warnings.extend(npm::add_npm(&mut plan, &settings));
        (plan, warnings)
    })
    .await?;

    warnings.extend(user_warnings);
    let mut plan = plan;
    plan.warnings = warnings;
    Ok(plan)
}
