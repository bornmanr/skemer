use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;

const LOCAL_DB: &str = "/var/lib/pacman/local";
const FS_ROOT: &str = "/";
const MAX_ICON_BYTES: u64 = 1024 * 1024;

/// Prefer small raster/scalable app icons that read well in the list rows.
const ICON_SIZES: &[&str] = &[
    "scalable", "64x64", "128x128", "48x48", "256x256", "32x32", "24x24", "16x16",
];

/// Resolve an installed package's desktop icon from the local pacman database
/// and the system icon theme. Returns a data URI so the WebView can display it
/// without filesystem access or network requests.
pub fn resolve(name: &str) -> Option<String> {
    if !skemer_core::packages::is_valid_name(name) {
        return None;
    }

    let mut icon_roots = vec![
        PathBuf::from("/usr/share/icons"),
        PathBuf::from("/usr/local/share/icons"),
    ];
    let mut pixmap_dirs = vec![
        PathBuf::from("/usr/share/pixmaps"),
        PathBuf::from("/usr/local/share/pixmaps"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        icon_roots.push(home.join(".local/share/icons"));
        icon_roots.push(home.join(".icons"));
        icon_roots.push(home.join(".local/share/flatpak/exports/share/icons"));
        pixmap_dirs.push(home.join(".local/share/pixmaps"));
    }
    icon_roots.push(PathBuf::from("/var/lib/flatpak/exports/share/icons"));

    resolve_in(
        name,
        Path::new(LOCAL_DB),
        Path::new(FS_ROOT),
        &icon_roots,
        &pixmap_dirs,
    )
}

fn resolve_in(
    name: &str,
    local_db: &Path,
    fs_root: &Path,
    icon_roots: &[PathBuf],
    pixmap_dirs: &[PathBuf],
) -> Option<String> {
    let package_dir = find_package_dir(local_db, name)?;
    let files = fs::read_to_string(package_dir.join("files")).ok()?;

    let mut entries: Vec<(bool, PathBuf)> = files
        .lines()
        .map(str::trim)
        .filter(|line| is_desktop_entry(line))
        .map(PathBuf::from)
        .map(|path| {
            let hidden = fs::read_to_string(rooted(fs_root, &path))
                .map(|desktop| parse_desktop_metadata(&desktop).no_display)
                .unwrap_or(true);
            (hidden, path)
        })
        .collect();
    entries.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));

    for (_, path) in entries {
        let Ok(desktop) = fs::read_to_string(rooted(fs_root, &path)) else {
            continue;
        };
        let Some(icon) = parse_desktop_metadata(&desktop).icon else {
            continue;
        };
        if let Some(uri) = resolve_icon(&icon, fs_root, icon_roots, pixmap_dirs) {
            return Some(uri);
        }
    }

    None
}

fn rooted(fs_root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        if fs_root == Path::new("/") {
            path.to_path_buf()
        } else {
            fs_root.join(path.strip_prefix("/").unwrap_or(path))
        }
    } else {
        fs_root.join(path)
    }
}

fn is_desktop_entry(line: &str) -> bool {
    if !line.ends_with(".desktop") || !line.contains("/applications/") {
        return false;
    }
    let path = Path::new(line);
    !line.starts_with('/')
        && !path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
}

fn find_package_dir(local_db: &Path, name: &str) -> Option<PathBuf> {
    let prefix = format!("{name}-");
    for entry in fs::read_dir(local_db).ok()?.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(dir_name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if !dir_name.starts_with(&prefix) {
            continue;
        }
        let Ok(desc) = fs::read_to_string(path.join("desc")) else {
            continue;
        };
        if parse_desc_name(&desc).as_deref() == Some(name) {
            return Some(path);
        }
    }
    None
}

fn parse_desc_name(desc: &str) -> Option<String> {
    let mut lines = desc.lines();
    while let Some(line) = lines.next() {
        if line.trim() == "%NAME%" {
            return lines.next().map(|value| value.trim().to_string());
        }
    }
    None
}

#[derive(Default)]
struct DesktopEntry {
    icon: Option<String>,
    no_display: bool,
}

fn parse_desktop_metadata(contents: &str) -> DesktopEntry {
    let mut entry = DesktopEntry::default();
    let mut in_desktop_entry = false;
    for raw in contents.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Icon" => entry.icon = Some(value.trim().to_string()),
            "NoDisplay" => entry.no_display = value.trim().eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    entry
}

fn resolve_icon(
    icon: &str,
    fs_root: &Path,
    icon_roots: &[PathBuf],
    pixmap_dirs: &[PathBuf],
) -> Option<String> {
    let icon = icon.trim();
    if icon.is_empty() {
        return None;
    }
    if icon.starts_with('/') {
        if !is_safe_absolute(icon) {
            return None;
        }
        return icon_data_uri(&rooted(fs_root, Path::new(icon)));
    }
    if icon.contains('/') || icon.contains('\\') || icon == "." || icon == ".." {
        return None;
    }

    let has_extension = supported_extension(icon).is_some();
    for root in icon_roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut themes: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        themes.sort_by_key(|path| {
            let is_hicolor = path.file_name().and_then(|name| name.to_str()) == Some("hicolor");
            (!is_hicolor, path.clone())
        });

        for theme in themes {
            for size in ICON_SIZES {
                let apps = theme.join(size).join("apps");
                if let Some(path) = find_icon_file(&apps, icon, has_extension) {
                    if let Some(uri) = icon_data_uri(&path) {
                        return Some(uri);
                    }
                }
            }
        }
    }

    for directory in pixmap_dirs {
        if let Some(path) = find_icon_file(directory, icon, has_extension) {
            if let Some(uri) = icon_data_uri(&path) {
                return Some(uri);
            }
        }
    }

    None
}

fn is_safe_absolute(path: &str) -> bool {
    if path.contains('\0') {
        return false;
    }
    Path::new(path)
        .components()
        .all(|component| !matches!(component, std::path::Component::ParentDir))
}

fn find_icon_file(directory: &Path, icon: &str, has_extension: bool) -> Option<PathBuf> {
    if has_extension {
        let path = directory.join(icon);
        return path.is_file().then_some(path);
    }
    for extension in ["svg", "png", "webp"] {
        let path = directory.join(format!("{icon}.{extension}"));
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn supported_extension(path: &str) -> Option<String> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    matches!(extension.as_str(), "png" | "svg" | "jpg" | "jpeg" | "webp").then_some(extension)
}

fn icon_data_uri(path: &Path) -> Option<String> {
    let extension = supported_extension(path.to_str()?)?;
    let mime = match extension.as_str() {
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => return None,
    };
    let metadata = fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > MAX_ICON_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_root() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "skemer-icons-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn write(path: &Path, contents: impl AsRef<[u8]>) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn install_package(root: &Path, name: &str, desktop_files: &[&str]) {
        let package_dir = root.join("local").join(format!("{name}-1.0-1"));
        write(
            &package_dir.join("desc"),
            format!("%NAME%\n{name}\n\n%VERSION%\n1.0-1\n"),
        );
        let mut files = String::from("%FILES%\n");
        for desktop in desktop_files {
            files.push_str(desktop);
            files.push('\n');
        }
        write(&package_dir.join("files"), files);
    }

    #[test]
    fn resolves_desktop_icon_from_package() {
        let root = temp_root();
        let db = root.join("local");
        install_package(&root, "demo", &["usr/share/applications/demo.desktop"]);
        write(
            &root.join("usr/share/applications/demo.desktop"),
            "[Desktop Entry]\nType=Application\nName=Demo\nIcon=demo-icon\n",
        );
        write(
            &root.join("usr/share/icons/hicolor/scalable/apps/demo-icon.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        );

        let uri = resolve_in(
            "demo",
            &db,
            &root,
            &[root.join("usr/share/icons")],
            &[root.join("usr/share/pixmaps")],
        )
        .unwrap();
        assert!(uri.starts_with("data:image/svg+xml;base64,"));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn skips_hidden_desktop_entries_and_uses_pixmaps() {
        let root = temp_root();
        let db = root.join("local");
        install_package(
            &root,
            "demo",
            &[
                "usr/share/applications/a-hidden.desktop",
                "usr/share/applications/b-visible.desktop",
            ],
        );
        write(
            &root.join("usr/share/applications/a-hidden.desktop"),
            "[Desktop Entry]\nIcon=hidden-icon\nNoDisplay=true\n",
        );
        write(
            &root.join("usr/share/applications/b-visible.desktop"),
            "[Desktop Entry]\nIcon=visible-icon\n",
        );
        write(&root.join("usr/share/pixmaps/hidden-icon.png"), b"hidden");
        write(&root.join("usr/share/pixmaps/visible-icon.png"), b"visible");

        let uri = resolve_in("demo", &db, &root, &[], &[root.join("usr/share/pixmaps")]).unwrap();
        assert!(uri.starts_with("data:image/png;base64,"));
        assert_eq!(uri, "data:image/png;base64,dmlzaWJsZQ==");

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn roots_relative_paths_under_the_filesystem_root() {
        assert_eq!(
            rooted(
                Path::new("/"),
                Path::new("usr/share/applications/demo.desktop")
            ),
            PathBuf::from("/usr/share/applications/demo.desktop")
        );
        assert_eq!(
            rooted(Path::new("/tmp/root"), Path::new("/usr/share/demo.png")),
            PathBuf::from("/tmp/root/usr/share/demo.png")
        );
    }

    #[test]
    fn resolves_absolute_icon_paths() {
        let root = temp_root();
        let db = root.join("local");
        install_package(&root, "demo", &["usr/share/applications/demo.desktop"]);
        write(
            &root.join("usr/share/applications/demo.desktop"),
            "[Desktop Entry]\nIcon=/opt/demo/icon.png\n",
        );
        write(&root.join("opt/demo/icon.png"), b"icon");

        let uri = resolve_in("demo", &db, &root, &[], &[]).unwrap();
        assert!(uri.starts_with("data:image/png;base64,"));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ignores_missing_packages_and_unsafe_names() {
        let root = temp_root();
        let db = root.join("local");
        install_package(&root, "demo", &["usr/share/applications/demo.desktop"]);
        write(
            &root.join("usr/share/applications/demo.desktop"),
            "[Desktop Entry]\nIcon=demo-icon\n",
        );
        assert!(resolve_in("missing", &db, &root, &[], &[]).is_none());
        assert!(resolve_in("../etc", &db, &root, &[], &[]).is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
