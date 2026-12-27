//! Offline command lookup for the quick reference and completion lists.
//!
//! Names and versions are reference data, not permissions or executable templates.
//! Use the driver and remote capability checks independently before any invocation.

use std::{collections::HashMap, sync::OnceLock};

/// A reference entry with no remote data or user input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command {
    /// Reference family. A family need not have a registered connection driver.
    pub driver: &'static str,
    /// Command spelling including any subcommand.
    pub name: &'static str,
    /// Functional group used for browsing.
    pub category: &'static str,
    /// Short explanation or argument hint. Never execute this string.
    pub description: &'static str,
    /// Redis introduction version, SQL reference version or shell tool family.
    pub version: &'static str,
    /// Common form, not executable input. Empty if not yet documented.
    pub syntax: &'static str,
    /// Copyable input, separate from the protocol field notation.
    pub example: &'static str,
    /// Specification section or tool reference for this entry.
    pub source: &'static str,
    /// Argument notes, separated by " · ". Empty if no syntax is available.
    pub options: &'static str,
}

const SOURCE: &str = include_str!("commands.tsv");
const USAGE: &str = include_str!("usage.tsv");
static INDEX: OnceLock<Box<[Command]>> = OnceLock::new();

type Help = (&'static str, &'static str, &'static str, &'static str);
type Pair = (&'static str, &'static str);

fn usage(row: &'static str) -> Option<(Pair, Help)> {
    let mut fields = row.split('\t');
    let key = (fields.next()?, fields.next()?);
    let help = (
        fields.next()?,
        fields.next()?,
        fields.next().unwrap_or_default(),
        fields.next().unwrap_or_default(),
    );
    fields.next().is_none().then_some((key, help))
}

fn parse(row: &'static str, hints: &HashMap<Pair, Help>) -> Option<Command> {
    let mut parts = row.split('\t');
    let driver = parts.next()?;
    let name = parts.next()?;
    let (syntax, options, example, source) =
        hints.get(&(driver, name)).copied().unwrap_or_default();
    let cmd = Command {
        driver,
        name,
        category: parts.next()?,
        description: parts.next()?,
        version: parts.next()?,
        syntax,
        options,
        example,
        source,
    };
    parts.next().is_none().then_some(cmd)
}

/// Parse the embedded catalog once, borrowing all text directly from the binary.
pub fn all() -> &'static [Command] {
    INDEX.get_or_init(|| {
        let hints = USAGE.lines().filter_map(usage).collect();
        SOURCE
            .lines()
            .filter_map(|row| parse(row, &hints))
            .collect()
    })
}

fn contains(text: &str, term: &str) -> bool {
    text.as_bytes()
        .windows(term.len())
        .any(|w| w.eq_ignore_ascii_case(term.as_bytes()))
}

fn rank(entry: &Command, query: &str) -> Option<u8> {
    if query.is_empty() || entry.name.eq_ignore_ascii_case(query) {
        return Some(0);
    }
    if entry
        .name
        .as_bytes()
        .get(..query.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(query.as_bytes()))
    {
        return Some(1);
    }
    if contains(entry.name, query) {
        return Some(2);
    }
    if query.split_whitespace().all(|t| {
        contains(entry.category, t)
            || contains(entry.name, t)
            || contains(entry.description, t)
            || contains(entry.example, t)
            || contains(entry.syntax, t)
            || contains(entry.options, t)
    }) {
        return Some(3);
    }
    // Chinese words may be separated by grammatical particles in the description.
    if !query.is_ascii() && query.chars().count() >= 2 {
        for field in [entry.description, entry.options] {
            let mut chars = field.chars();
            if query
                .chars()
                .filter(|c| !c.is_whitespace())
                .all(|c| chars.any(|v| v.eq_ignore_ascii_case(&c)))
            {
                return Some(4);
            }
        }
    }
    if query.len() >= 2 && query.is_ascii() {
        let mut bytes = entry.name.bytes();
        if query
            .bytes()
            .all(|b| bytes.any(|c| c.eq_ignore_ascii_case(&b)))
        {
            return Some(4);
        }
    }
    None
}

/// Returns up to `limit` entries. An empty driver means all supported drivers.
/// Exact names precede prefixes, substrings, description hits and fuzzy matches.
pub fn search(driver: &str, query: &str, limit: usize) -> Vec<Command> {
    let query = query.trim();
    if query.len() > 256 || limit == 0 {
        return Vec::new();
    }
    let mut matches = Vec::with_capacity(limit.min(all().len()));
    for entry in all()
        .iter()
        .filter(|item| driver.is_empty() || item.driver == driver)
    {
        let Some(score) = rank(entry, query) else {
            continue;
        };
        let at = matches.partition_point(|(other, _)| *other <= score);
        if at >= limit {
            continue;
        }
        if matches.len() == limit {
            matches.pop();
        }
        matches.insert(at, (score, *entry));
        if score == 0 && at + 1 == limit {
            break;
        }
    }
    matches.into_iter().map(|(_, entry)| entry).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    #[test]
    fn coverage_and_integrity() {
        let entries = all();
        assert_eq!(entries.len(), SOURCE.lines().count());
        let mut seen = HashSet::new();
        for entry in entries {
            assert!(
                entry.driver == "docker" || crate::SERVICES.iter().any(|s| s.id == entry.driver)
            );
            assert!(seen.insert((entry.driver, entry.name)));
            assert!(
                [entry.name, entry.category, entry.description, entry.version]
                    .iter()
                    .all(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
            );
        }
        for (driver, minimum) in [
            ("mysql", 160),
            ("postgres", 183),
            ("dm", 46),
            ("redis", 432),
            ("ssh", 160),
            ("docker", 30),
        ] {
            assert!(entries.iter().filter(|item| item.driver == driver).count() >= minimum);
        }
    }

    #[test]
    fn search_respects_context_and_limits() {
        for (driver, term, first) in [
            ("redis", "  Hget ", "HGET"),
            ("redis", "client getname", "CLIENT GETNAME"),
            ("mysql", "show tables", "SHOW TABLES"),
            ("postgres", "create extension", "CREATE EXTENSION"),
            ("ssh", "ls", "ls"),
        ] {
            let matches = search(driver, term, 1);
            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].name, first);
            assert_eq!(matches[0].driver, driver);
        }
        assert_eq!(search("docker", "docker ps", 1)[0].name, "docker ps");
        assert!(
            crate::SERVICES
                .iter()
                .any(|s| s.id == "docker" && s.surface == fdshell_contracts::Surface::Containers)
        );
        assert!(
            search("docker", "--no-stream", 20)
                .iter()
                .any(|c| c.name == "docker stats")
        );
        assert!(search("", "", 0).is_empty());
        assert_eq!(search("", "", 12).len(), 12);
        assert!(
            search("redis", "过期", 100)
                .iter()
                .any(|c| c.name == "EXPIRE")
        );
        assert!(
            search("postgres", "crtbl", 20)
                .iter()
                .any(|c| c.name == "CREATE TABLE")
        );
        assert!(search("ssh", &"x".repeat(257), 10).is_empty());
    }

    #[test]
    fn chinese_search_uses_description_and_option_meanings() {
        for (driver, query, expected) in [
            ("ssh", "根目录 运行", "chroot"),
            ("ssh", "ls 隐藏", "ls"),
            ("ssh", "根目录命令", "chroot"),
            ("docker", "容器 已停止", "docker ps"),
            ("mqtt", "多层通配符", "#"),
            ("redis", "剩余有效期", "TTL"),
            ("postgres", "重命名用户组", "ALTER GROUP"),
            ("dm", "自增 标识列", "IDENTITY"),
        ] {
            assert!(
                search(driver, query, 30).iter().any(|c| c.name == expected),
                "{query}"
            );
        }
        assert!(search("redis", "重命名用户组", 10).is_empty());
    }
    #[test]
    fn usage_references_existing_commands_once() -> Result<(), &'static str> {
        assert!(
            all()
                .iter()
                .filter(|c| matches!(c.driver, "mqtt" | "dm"))
                .all(|c| !c.source.is_empty() && !c.example.is_empty() && c.example != c.syntax)
        );
        let mut seen = HashSet::new();
        for line in USAGE.lines() {
            let (key, values) = usage(line).ok_or("Malformed usage row")?;
            assert!(seen.insert(key), "duplicate usage: {key:?}");
            assert!(!values.0.trim().is_empty() && !values.1.trim().is_empty());
            assert!(
                all().iter().any(|c| (c.driver, c.name) == key
                    && (c.syntax, c.options, c.example, c.source) == values),
                "unknown usage: {key:?}"
            );
        }
        assert!(
            all()
                .iter()
                .filter(|c| matches!(c.driver, "docker" | "mqtt"))
                .all(|c| !c.syntax.is_empty())
        );
        Ok(())
    }
}
