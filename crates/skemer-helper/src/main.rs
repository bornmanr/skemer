mod dbus;
mod polkit;
mod system;

use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    dbus::serve().await
}

#[cfg(test)]
mod tests {
    const SERVICE_UNIT: &str = include_str!("../../../data/skemer-helper.service");

    fn directives(unit: &str) -> Vec<(String, String)> {
        let mut directives = Vec::new();
        let mut logical = String::new();
        for raw in unit.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some(prefix) = line.strip_suffix('\\') {
                logical.push_str(prefix);
                continue;
            }
            logical.push_str(line);
            if let Some((key, value)) = logical.split_once('=') {
                directives.push((key.trim().to_string(), value.trim().to_string()));
            }
            logical.clear();
        }
        directives
    }

    #[test]
    fn helper_service_unit_does_not_hide_kernel_modules() {
        let entries = directives(SERVICE_UNIT);
        let protect_modules = entries
            .iter()
            .filter(|(key, _)| key == "ProtectKernelModules")
            .map(|(_, value)| value.to_ascii_lowercase())
            .next_back();
        let enabled = protect_modules
            .as_deref()
            .is_some_and(|value| matches!(value, "yes" | "true" | "on" | "1"));
        assert!(
            !enabled,
            "ProtectKernelModules=yes hides /usr/lib/modules behind an empty read-only tmpfs; \
             libalpm then rejects kernel updates as not enough disk space"
        );

        let writable: Vec<&str> = entries
            .iter()
            .filter(|(key, _)| key == "ReadWritePaths")
            .flat_map(|(_, value)| value.split_whitespace())
            .map(|path| path.strip_prefix('-').unwrap_or(path))
            .collect();
        for path in ["/etc", "/usr", "/var"] {
            assert!(
                writable.contains(&path),
                "ReadWritePaths must keep {path} writable for pacman"
            );
        }
    }
}
