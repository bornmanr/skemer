use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The parts of `pacman.conf` that change what an update plan contains.
///
/// Skemer does not parse the whole pacman configuration. It only needs the
/// repository list and the user's existing ignore rules so that a plan matches
/// what `pacman -Syu` would do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PacmanConf {
    pub repositories: Vec<String>,
    pub ignore_pkgs: Vec<String>,
    pub ignore_groups: Vec<String>,
}

/// Parse `pacman.conf` text, inlining `Include` directives.
pub fn parse(text: &str) -> PacmanConf {
    let mut conf = PacmanConf::default();
    parse_into(text, None, &mut conf, 0).ok();
    conf
}

/// Load and parse a pacman configuration file. A missing file is an error; the
/// caller decides whether to fall back to scanning the sync directory.
pub fn load(path: &Path) -> Result<PacmanConf> {
    let mut conf = PacmanConf::default();
    parse_file(path, &mut conf, 0)?;
    Ok(conf)
}

fn parse_file(path: &Path, conf: &mut PacmanConf, depth: usize) -> Result<()> {
    if depth > 16 {
        anyhow::bail!(
            "pacman.conf Include nesting is too deep at {}",
            path.display()
        );
    }
    let text = fs::read_to_string(path)
        .with_context(|| format!("read pacman configuration {}", path.display()))?;
    parse_into(&text, Some(path), conf, depth)
}

fn parse_into(text: &str, base: Option<&Path>, conf: &mut PacmanConf, depth: usize) -> Result<()> {
    let mut section: Option<String> = None;

    for raw_line in text.lines() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if let Some(name) = section_header(line) {
            let name = name.to_string();
            if !name.eq_ignore_ascii_case("options") && !conf.repositories.contains(&name) {
                conf.repositories.push(name.clone());
            }
            section = Some(name);
            continue;
        }

        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();

        if key.eq_ignore_ascii_case("Include") {
            for path in resolve_includes(value, base) {
                // Include files are inlined; a section opened in an included
                // file stays active for the lines that follow it.
                parse_file(&path, conf, depth + 1)?;
            }
            continue;
        }

        if section
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case("options"))
        {
            if key.eq_ignore_ascii_case("IgnorePkg") {
                push_words(&mut conf.ignore_pkgs, value);
            } else if key.eq_ignore_ascii_case("IgnoreGroup") {
                push_words(&mut conf.ignore_groups, value);
            }
        }
    }

    Ok(())
}

fn strip_comment(line: &str) -> &str {
    match line.find('#') {
        Some(index) => &line[..index],
        None => line,
    }
}

fn section_header(line: &str) -> Option<&str> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?;
    let inner = inner.trim();
    if inner.is_empty() {
        None
    } else {
        Some(inner)
    }
}

fn push_words(target: &mut Vec<String>, value: &str) {
    for word in value.split_whitespace() {
        if !target.iter().any(|existing| existing == word) {
            target.push(word.to_string());
        }
    }
}

/// Expand an `Include` value the way pacman does: a plain path is used as-is
/// and a path with wildcards is matched against the filesystem. Missing plain
/// includes are returned so the caller can report the read error.
pub fn resolve_includes(value: &str, base: Option<&Path>) -> Vec<PathBuf> {
    let value = value.split('#').next().unwrap_or(value).trim();
    if value.is_empty() {
        return Vec::new();
    }
    let path = PathBuf::from(value);
    let path = if path.is_absolute() {
        path
    } else {
        match base.and_then(|base| base.parent()) {
            Some(parent) => parent.join(path),
            None => return Vec::new(),
        }
    };

    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Vec::new();
    };
    if !file_name.contains(['*', '?', '[']) {
        return vec![path];
    }
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut matches: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            if wildcard_match(file_name, name) && entry.path().is_file() {
                Some(entry.path())
            } else {
                None
            }
        })
        .collect();
    matches.sort();
    matches
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    wildcard_match_at(&pattern, &text)
}

fn wildcard_match_at(pattern: &[char], text: &[char]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some('*') => {
            let rest = &pattern[1..];
            (0..=text.len()).any(|index| wildcard_match_at(rest, &text[index..]))
        }
        Some('?') => !text.is_empty() && wildcard_match_at(&pattern[1..], &text[1..]),
        Some('[') => {
            let Some(close) = pattern.iter().skip(1).position(|c| *c == ']') else {
                return !text.is_empty()
                    && text[0] == '['
                    && wildcard_match_at(&pattern[1..], &text[1..]);
            };
            let close = close + 1;
            if text.is_empty() {
                return false;
            }
            let mut class = &pattern[1..close];
            let negate = class.first() == Some(&'!') || class.first() == Some(&'^');
            if negate {
                class = &class[1..];
            }
            let mut found = false;
            let mut index = 0;
            while index < class.len() {
                if index + 2 < class.len() && class[index + 1] == '-' {
                    if text[0] >= class[index] && text[0] <= class[index + 2] {
                        found = true;
                    }
                    index += 3;
                } else {
                    if text[0] == class[index] {
                        found = true;
                    }
                    index += 1;
                }
            }
            (found != negate) && wildcard_match_at(&pattern[close + 1..], &text[1..])
        }
        Some(character) => {
            !text.is_empty()
                && text[0] == *character
                && wildcard_match_at(&pattern[1..], &text[1..])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_repositories_and_ignores() {
        let text = "\
            [options]\n\
            HoldPkg = pacman glibc\n\
            IgnorePkg = linux linux-firmware\n\
            IgnoreGroup = kde-applications\n\
            \n\
            [core]\n\
            Include = /etc/pacman.d/mirrorlist\n\
            \n\
            [extra]\n\
            Server = https://example.invalid/$repo/os/$arch\n";
        let conf = parse(text);
        assert_eq!(conf.repositories, vec!["core", "extra"]);
        assert_eq!(conf.ignore_pkgs, vec!["linux", "linux-firmware"]);
        assert_eq!(conf.ignore_groups, vec!["kde-applications"]);
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let text = "# [disabled]\n[core] # trailing\n#IgnorePkg = nope\n";
        let conf = parse(text);
        assert_eq!(conf.repositories, vec!["core"]);
        assert!(conf.ignore_pkgs.is_empty());
    }

    #[test]
    fn repeated_values_are_deduplicated() {
        let text = "[options]\nIgnorePkg = a b\nIgnorePkg = b c\n";
        let conf = parse(text);
        assert_eq!(conf.ignore_pkgs, vec!["a", "b", "c"]);
    }

    #[test]
    fn ignore_keys_are_case_insensitive() {
        let text = "[OPTIONS]\nignorepkg = linux\n";
        let conf = parse(text);
        assert!(conf.repositories.is_empty());
        assert_eq!(conf.ignore_pkgs, vec!["linux"]);
    }

    #[test]
    fn wildcard_matching_handles_common_patterns() {
        assert!(wildcard_match("*.conf", "extra.conf"));
        assert!(wildcard_match("extra-?.conf", "extra-1.conf"));
        assert!(wildcard_match("[ab]*.conf", "a1.conf"));
        assert!(!wildcard_match("[!a]*.conf", "a1.conf"));
        assert!(!wildcard_match("*.conf", "extra.conf.bak"));
    }

    #[test]
    fn include_files_are_inlined() {
        let directory =
            std::env::temp_dir().join(format!("skemer-pacman-conf-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("temp directory");
        let included = directory.join("extra.conf");
        let main = directory.join("pacman.conf");

        std::fs::write(&included, "[extra]\n[options]\nIgnorePkg = b\n").expect("write include");
        std::fs::write(
            &main,
            "[options]\nIgnorePkg = a\nInclude = extra.conf\n[core]\n",
        )
        .expect("write config");

        let conf = load(&main).expect("load config");
        assert_eq!(conf.repositories, vec!["extra", "core"]);
        assert_eq!(conf.ignore_pkgs, vec!["a", "b"]);

        std::fs::remove_dir_all(&directory).ok();
    }
}
