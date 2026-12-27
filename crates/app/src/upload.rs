//! Bounded metadata preflight for local SFTP drops, run on a blocking worker.
//! The sender must revalidate sources before opening them and check remote
//! collisions separately. A summary is never proof that a path is still safe.

use std::{
    collections::HashSet,
    fs::{self, Metadata},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) const MAX_ROOTS: usize = 32;
const MAX_ITEMS: usize = 4096;
const MAX_DEPTH: usize = 32;
const LIMIT: Duration = Duration::from_secs(15);
const INACCESSIBLE: &str = "无法读取本地文件信息，请检查路径和访问权限。";
const UNSUPPORTED: &str = "仅支持本地普通文件和目录，请移除链接、重解析点及特殊文件。";
const CONFLICT: &str = "选择内容存在同名或重叠路径，请分批上传。";
const TIMEOUT: &str = "目录扫描超过 15 秒，请分批上传。";
type Check<T> = Result<T, &'static str>;

/// Aggregate of a complete scan, including empty folders and zero-byte files.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    /// Number of regular files.
    pub(crate) files: usize,
    /// Number of folders, including selected top-level folders.
    pub(crate) directories: usize,
    /// Sum of logical file lengths, in bytes.
    pub(crate) bytes: u64,
}

pub(crate) fn name_key(path: &Path) -> Check<String> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(UNSUPPORTED)?;
    let stem = name
        .split('.')
        .next()
        .ok_or(UNSUPPORTED)?
        .trim_end()
        .to_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.chars().count() == 4
        && stem.ends_with(|c: char| c.is_numeric())
        || name.len() > 255
        || name
            .chars()
            .any(|c| matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        || name.contains([':', '\\', '/'])
        || name.chars().any(char::is_control)
        || name.ends_with(['.', ' '])
    {
        return Err(UNSUPPORTED);
    }
    Ok(name.to_lowercase())
}

#[cfg(windows)]
pub(crate) fn special(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_ATTRIBUTE_DEVICE: u32 = 0x40;
    metadata.file_attributes() & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE) != 0
}

#[cfg(not(windows))]
pub(crate) fn special(_: &Metadata) -> bool {
    false
}

fn inspect(path: &Path) -> Check<Metadata> {
    let info = fs::symlink_metadata(path).map_err(|_| INACCESSIBLE)?;
    if special(&info) || info.is_symlink() || !(info.is_file() || info.is_dir()) {
        return Err(UNSUPPORTED);
    }
    Ok(info)
}

fn check_time(start: Instant) -> Check<()> {
    if start.elapsed() >= LIMIT {
        Err(TIMEOUT)
    } else {
        Ok(())
    }
}

fn check_root(path: &Path, start: Instant) -> Check<()> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(UNSUPPORTED);
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::Disk(_)))
    {
        return Err(UNSUPPORTED);
    }
    // Check each ancestor before traversing it, including junctions above a dropped file.
    let mut parent = PathBuf::new();
    for part in path.parent().ok_or(UNSUPPORTED)?.components() {
        parent.push(part);
        if matches!(part, Component::Normal(_)) {
            check_time(start)?;
            name_key(&parent)?;
            if !inspect(&parent)?.is_dir() {
                return Err(UNSUPPORTED);
            }
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Item {
    source: PathBuf,
    pub relative: String,
    pub directory: bool,
    pub len: u64,
    modified: std::time::SystemTime,
    created: std::time::SystemTime,
}
pub(crate) const CHANGED: &str = "源文件已变化，请重新拖入。";
impl Item {
    fn snapshot(path: &Path, base: &Path, info: &Metadata) -> Check<Self> {
        let relative = path
            .strip_prefix(base)
            .map_err(|_| UNSUPPORTED)?
            .to_str()
            .ok_or(UNSUPPORTED)?
            .replace('\\', "/");
        Ok(Self {
            source: path.to_owned(),
            relative,
            directory: info.is_dir(),
            len: if info.is_dir() { 0 } else { info.len() },
            modified: info.modified().map_err(|_| INACCESSIBLE)?,
            created: info.created().map_err(|_| INACCESSIBLE)?,
        })
    }
    pub fn open(&self) -> Check<fs::File> {
        check_root(&self.source, Instant::now())?;
        let mut options = fs::OpenOptions::new();
        options.read(true);
        // Pin each ancestor against replacement while walking to the file.
        #[cfg(windows)]
        let _parents = {
            use std::os::windows::fs::OpenOptionsExt;
            const OPEN_REPARSE_POINT: u32 = 0x00200000;
            const BACKUP_SEMANTICS: u32 = 0x02000000;
            let mut pinned = Vec::new();
            let mut parent = PathBuf::new();
            for part in self.source.parent().ok_or(UNSUPPORTED)?.components() {
                parent.push(part);
                if matches!(part, Component::Normal(_)) {
                    let dir = fs::OpenOptions::new()
                        .read(true)
                        .access_mode(0x80)
                        .share_mode(3)
                        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
                        .open(&parent)
                        .map_err(|_| INACCESSIBLE)?;
                    let meta = dir.metadata().map_err(|_| INACCESSIBLE)?;
                    if special(&meta) || !meta.is_dir() {
                        return Err(UNSUPPORTED);
                    }
                    pinned.push(dir);
                }
            }
            options
                .share_mode(1)
                .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS);
            if self.directory {
                options.access_mode(0x80);
            }
            pinned
        };
        let file = options.open(&self.source).map_err(|_| INACCESSIBLE)?;
        let meta = file.metadata().map_err(|_| INACCESSIBLE)?;
        if special(&meta)
            || meta.is_symlink()
            || self.directory != meta.is_dir()
            || (!self.directory && (!meta.is_file() || meta.len() != self.len))
            || meta.modified().ok() != Some(self.modified)
            || meta.created().ok() != Some(self.created)
        {
            return Err(CHANGED);
        }
        Ok(file)
    }
}
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    pub total: Summary,
    pub items: Vec<Item>,
    path_bytes: usize,
}
fn visit(path: &Path, base: &Path, depth: usize, start: Instant, plan: &mut Plan) -> Check<()> {
    check_time(start)?;
    if depth > MAX_DEPTH {
        return Err("目录深度超过 32 层，请选择更小的目录。");
    }
    let total = &mut plan.total;
    if total.files + total.directories >= MAX_ITEMS {
        return Err("单批最多 4096 个文件和目录，请分批上传。");
    }
    let info = inspect(path)?;
    plan.path_bytes = plan
        .path_bytes
        .checked_add(path.as_os_str().len())
        .ok_or(UNSUPPORTED)?;
    if plan.path_bytes > 4 * 1024 * 1024 || path.as_os_str().len() > 4096 {
        return Err(UNSUPPORTED);
    }
    plan.items.push(Item::snapshot(path, base, &info)?);
    if info.is_file() {
        total.files += 1;
        total.bytes = total
            .bytes
            .checked_add(info.len())
            .ok_or("文件总大小超出支持范围。")?;
        return Ok(());
    }
    total.directories += 1;
    let mut siblings = HashSet::new();
    for child in fs::read_dir(path).map_err(|_| INACCESSIBLE)? {
        let path = child.map_err(|_| INACCESSIBLE)?.path();
        if !siblings.insert(name_key(&path)?) {
            return Err(CONFLICT);
        }
        visit(&path, base, depth + 1, start, plan)?;
    }
    Ok(())
}

/// Scans local drop roots without opening file contents or modifying any destination.
/// Returns no partial summary on ambiguity, inaccessible entries or exhausted budgets.
/// The time budget is cooperative between filesystem calls.
pub(crate) fn prepare(paths: Vec<PathBuf>) -> Result<Plan, &'static str> {
    if paths.is_empty() || paths.len() > MAX_ROOTS {
        return Err("请一次选择 1 至 32 个文件或目录。");
    }
    let start = Instant::now();
    let mut plan = Plan::default();
    let mut roots = Vec::<PathBuf>::new();
    let mut names = HashSet::new();
    for path in paths {
        check_root(&path, start)?;
        let key = PathBuf::from(path.to_str().ok_or(UNSUPPORTED)?.to_lowercase());
        if !names.insert(name_key(&path)?)
            || roots
                .iter()
                .any(|other| key.starts_with(other) || other.starts_with(&key))
        {
            return Err(CONFLICT);
        }
        roots.push(key);
        visit(
            &path,
            path.parent().ok_or(UNSUPPORTED)?,
            0,
            start,
            &mut plan,
        )?;
    }
    check_time(start)?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_roots_and_exhausted_budgets() {
        assert!(prepare(Vec::new()).is_err());
        assert!(prepare(vec![PathBuf::from("relative")]).is_err());
        assert!(prepare(vec![PathBuf::new(); MAX_ROOTS + 1]).is_err());
        let mut total = Plan::default();
        total.total.files = MAX_ITEMS;
        assert!(
            visit(
                Path::new("unused"),
                Path::new(""),
                0,
                Instant::now(),
                &mut total
            )
            .is_err()
        );
        assert!(
            visit(
                Path::new("unused"),
                Path::new(""),
                MAX_DEPTH + 1,
                Instant::now(),
                &mut Plan::default()
            )
            .is_err()
        );
        assert!(name_key(Path::new("data.txt:stream")).is_err());
    }

    #[test]
    fn counts_empty_dirs_and_rejects_collisions() -> Result<(), Box<dyn std::error::Error>> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("fdshell-drop-{}-{stamp}", std::process::id()));
        fs::create_dir(&root)?;
        let empty = root.join("empty");
        let file = root.join("test.log");
        fs::create_dir(&empty)?;
        fs::write(&file, b"test")?;
        let observed = prepare(vec![root.clone()]);
        let duplicate = prepare(vec![file.clone(), file.clone()]);
        let overlap = prepare(vec![root.clone(), empty.clone()]);
        let plan = observed.as_ref().map_err(|e| std::io::Error::other(*e))?;
        let source = plan
            .items
            .iter()
            .find(|i| !i.directory)
            .ok_or("missing item")?;
        drop(source.open()?);
        fs::write(&file, b"changed")?;
        assert!(source.open().is_err());
        assert!(name_key(Path::new("NUL.txt")).is_err());
        assert!(name_key(Path::new("x\u{202e}.txt")).is_err());
        fs::remove_file(file)?;
        fs::remove_dir(empty)?;
        fs::remove_dir(root)?;
        assert_eq!(
            observed.map(|plan| plan.total),
            Ok(Summary {
                files: 1,
                directories: 2,
                bytes: 4
            })
        );
        assert_eq!(duplicate, Err(CONFLICT));
        assert_eq!(overlap, Err(CONFLICT));
        Ok(())
    }
}
