//! Explicit single-item changes over the authenticated SFTP v3 subsystem.
use super::{
    Channel, Entry, Frame, Result, destination,
    send::{status, string},
    valid_path,
};
use crate::{Profile, egui};
use std::time::Duration;
use tokio::{runtime::Runtime, time::timeout};

const REFUSED: &str = "服务器拒绝操作。请检查权限、目录内容或服务器支持。";
const UNKNOWN: &str = "无法确认操作结果，请刷新目录核对。";
pub(super) const STALE: &str = "文件或目录已变化，请刷新后重新选择。";
const INVALID_NAME: &str = "名称无效或已存在";
const UNSUPPORTED: &str = "仅支持普通文件和目录，不能修改特殊权限位。";
pub(super) const CHECK: &str = "无法复核目标属性，请刷新目录。";
pub(crate) const INVALID_MODE: &str = "请输入 3 位八进制数字（0–7）。";
const REVIEW: &str = "请再次确认此操作。";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    Rename,
    Permissions,
    Remove,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Folder => "新建目录",
            Self::File => "新建文件",
            Self::Rename => "重命名",
            Self::Permissions => "修改权限",
            Self::Remove => "删除文件或空目录",
        }
    }
}
#[derive(Clone)]
pub struct Draft {
    pub parent: String,
    pub original: Option<Entry>,
    pub kind: Kind,
    pub input: String,
    pub review: bool,
    pub focus: bool,
}
fn valid_component(value: &str) -> bool {
    valid_path(value)
        && value.len() <= 255
        && !value.contains(['\\', '/'])
        && !matches!(value, "." | "..")
}
pub fn parse_mode(input: &str) -> Result<u32> {
    if input.len() != 3 || !input.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        return Err(INVALID_MODE);
    }
    u32::from_str_radix(input, 8).map_err(|_| INVALID_MODE)
}
impl Draft {
    pub fn new(parent: &str, kind: Kind, item: Option<&Entry>) -> Self {
        let original = match kind {
            Kind::Folder | Kind::File => None,
            _ => item.cloned(),
        };
        let input = match (kind, &original) {
            (Kind::Rename, Some(e)) => e.name.clone(),
            (Kind::Permissions, Some(e)) => e
                .mode
                .map(|n| format!("{:03o}", n & 0o777))
                .unwrap_or_default(),
            _ => String::new(),
        };
        Self {
            parent: parent.into(),
            original,
            kind,
            input,
            focus: true,
            review: false,
        }
    }
    pub fn path(&self) -> Result<String> {
        if !self.parent.starts_with('/') || !valid_path(&self.parent) {
            return Err(STALE);
        }
        if let Some(e) = &self.original {
            if !valid_component(&e.name) {
                return Err(INVALID_NAME);
            }
            destination(&self.parent, &e.name).ok_or(INVALID_NAME)
        } else {
            Ok(self.parent.clone())
        }
    }
    fn target(&self) -> Result<String> {
        if !valid_component(&self.input) || self.input.trim() != self.input {
            return Err(INVALID_NAME);
        }
        destination(&self.parent, &self.input).ok_or(INVALID_NAME)
    }
    pub fn validate(&self) -> Result<()> {
        self.path()?;
        if matches!(self.kind, Kind::Folder | Kind::File | Kind::Rename) {
            self.target()?;
        }
        if matches!(self.kind, Kind::Folder | Kind::File) {
            return Ok(());
        }
        let e = self.original.as_ref().ok_or(STALE)?;
        let mode = e.mode.ok_or(CHECK)?;
        if !matches!(mode & 0o170000, 0o100000 | 0o040000) || mode & 0o7000 != 0 {
            return Err(UNSUPPORTED);
        }
        if e.modified.is_none() || e.owner.is_none() || (!e.directory && e.size.is_none()) {
            return Err(CHECK);
        }
        match self.kind {
            Kind::Rename if self.input == e.name => Err(INVALID_NAME),
            Kind::Permissions if parse_mode(&self.input)? == mode & 0o777 => Err("权限未变更"),
            _ => Ok(()),
        }
    }
    pub fn risky(&self) -> bool {
        self.kind == Kind::Remove
            || (self.kind == Kind::Permissions
                && parse_mode(&self.input).is_ok_and(|v| {
                    v & 0o022 != 0
                        || v & 0o400 == 0
                        || (self.original.as_ref().is_some_and(|e| e.directory) && v & 0o100 == 0)
                }))
    }
    fn authorized(&self) -> Result<()> {
        self.validate()?;
        if self.risky() && !self.review {
            return Err(REVIEW);
        }
        Ok(())
    }
}

impl Channel {
    async fn meta_packet(&mut self, kind: u8, arg: &[u8], tail: &[u8]) -> Result<Vec<u8>> {
        self.packet(kind, arg, tail, 16384)
            .await
            .map_err(|_| UNKNOWN)
    }
    pub(super) async fn require_absent(&mut self, path: &str) -> Result<()> {
        let reply = self.meta_packet(7, path.as_bytes(), &[]).await?;
        if reply[0] == 105 {
            return Err(INVALID_NAME);
        }
        if status(&reply)? != 2 {
            return Err(REFUSED);
        }
        Ok(())
    }
    pub(super) async fn verify(&mut self, kind: u8, arg: &[u8], expected: &Entry) -> Result<()> {
        let reply = self.meta_packet(kind, arg, &[]).await?;
        Self::verify_entry(&reply, expected)
    }
    pub(super) fn target_entry(reply: &[u8], name: &str) -> Result<Entry> {
        if reply.first() != Some(&105) {
            return Err(CHECK);
        }
        Frame(reply.get(5..).ok_or(CHECK)?).attributes(name)
    }
    pub(super) fn verify_entry(reply: &[u8], expected: &Entry) -> Result<()> {
        if Self::target_entry(reply, &expected.name)? != *expected {
            return Err(STALE);
        }
        Ok(())
    }
    pub(super) async fn apply_one(&mut self, kind: u8, arg: &[u8], tail: &[u8]) -> Result<()> {
        let reply = self.meta_packet(kind, arg, tail).await?;
        match status(&reply) {
            Ok(0) => Ok(()),
            Ok(_) => Err(REFUSED),
            Err(_) => Err(UNKNOWN),
        }
    }
    pub(super) async fn open_handle(&mut self, path: &str, tail: &[u8]) -> Result<Vec<u8>> {
        let reply = self.meta_packet(3, path.as_bytes(), tail).await?;
        Self::parse_handle(&reply)
    }
    pub(super) fn parse_handle(reply: &[u8]) -> Result<Vec<u8>> {
        if reply.first() != Some(&102) {
            return Err(REFUSED);
        }
        let handle = Frame(&reply[5..]).string()?;
        if handle.is_empty() || handle.len() > 256 {
            return Err(UNKNOWN);
        }
        Ok(handle.to_owned())
    }
    pub(super) async fn check_parent(&mut self, parent: &str) -> Result<()> {
        let real = self.meta_packet(16, parent.as_bytes(), &[]).await?;
        Self::verify_parent_path(&real, parent)
    }
    pub(super) fn verify_parent_path(real: &[u8], parent: &str) -> Result<()> {
        let mut names = Frame(&real[5..]);
        if real[0] != 104 || names.number()? != 1 || names.path()? != parent {
            return Err(STALE);
        }
        Ok(())
    }
    pub(super) async fn change(&mut self, d: &Draft) -> Result<()> {
        d.authorized()?;
        let path = d.path()?;
        self.check_parent(&d.parent).await?;
        let dst = if matches!(d.kind, Kind::File | Kind::Folder | Kind::Rename) {
            let dest = d.target()?;
            self.require_absent(&dest).await?;
            dest
        } else {
            String::new()
        };
        // LSTAT, never STAT, so a symlink replacement will not pass this check.
        if let Some(item) = &d.original {
            self.verify(7, path.as_bytes(), item).await?;
        }
        match d.kind {
            Kind::File => {
                let handle = self
                    .open_handle(&dst, &[0, 0, 0, 42, 0, 0, 0, 4, 0, 0, 1, 128])
                    .await?;
                self.apply_one(4, &handle, &[]).await.map_err(|_| UNKNOWN)?;
            }
            Kind::Folder => {
                self.apply_one(14, dst.as_bytes(), &[0, 0, 0, 4, 0, 0, 1, 192])
                    .await?
            }
            Kind::Rename => {
                self.apply_one(18, path.as_bytes(), &string(dst.as_bytes()))
                    .await?
            }
            Kind::Remove => {
                let dir = d.original.as_ref().ok_or(STALE)?.directory;
                self.apply_one(if dir { 15 } else { 13 }, path.as_bytes(), &[])
                    .await?;
            }
            Kind::Permissions => {
                let item = d.original.as_ref().ok_or(STALE)?;
                let bits = parse_mode(&d.input)?;
                // Open without writing, compare the handle and path before FSETSTAT.
                // No path-only fallback if this server cannot operate on the handle.
                let h = self.open_handle(&path, &[0, 0, 0, 1, 0, 0, 0, 0]).await?;
                self.verify(8, &h, item).await?;
                self.verify(7, path.as_bytes(), item).await?;
                let mut attrs = 4_u32.to_be_bytes().to_vec();
                attrs.extend(bits.to_be_bytes());
                self.apply_one(10, &h, &attrs).await?;
                let mut updated = item.clone();
                updated.mode = item.mode.map(|v| (v & !0o777) | bits);
                self.verify(8, &h, &updated).await.map_err(|_| UNKNOWN)?;
                self.apply_one(4, &h, &[]).await.map_err(|_| UNKNOWN)?;
            }
        }
        Ok(())
    }
}
struct Pending {
    task: crate::task::Task<()>,
    kind: Kind,
}
#[derive(Default)]
pub(crate) struct Editor {
    pub draft: Option<Draft>,
    pending: Option<Pending>,
    pub result: Option<Result<()>>,
}
impl Editor {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn submit(&mut self, rt: &Runtime, ctx: egui::Context, p: Profile, parent: &str) {
        if self.busy() {
            return;
        }
        let Some(d) = self.draft.take() else {
            return;
        };
        if d.parent != parent || p.driver != "ssh" || !p.valid() || d.authorized().is_err() {
            self.result = Some(Err(STALE));
            return;
        }
        let kind = d.kind;
        let task = crate::task::Task::start(rt, &ctx, UNKNOWN, async move {
            timeout(Duration::from_secs(20), async {
                let (cmd, _lease) = super::prepare(p, Default::default())
                    .await
                    .map_err(|_| REFUSED)?;
                Channel::connect(cmd)
                    .await
                    .map_err(|_| REFUSED)?
                    .change(&d)
                    .await
            })
            .await
            .unwrap_or(Err(UNKNOWN))
        });
        self.result = None;
        self.pending = Some(Pending { task, kind });
    }
    pub fn poll(&mut self) -> Option<(Kind, bool)> {
        let pending = self.pending.as_mut()?;
        let result = pending.task.poll()?;
        let kind = pending.kind;
        self.pending = None;
        self.result = Some(result);
        Some((kind, result.is_ok()))
    }
}

#[cfg(test)]
pub(crate) async fn vm_files(p: Profile) -> Result<()> {
    assert_eq!(p.port, crate::adapter::ssh_vm::activate()?);
    assert_eq!(p.user, "fixture");
    let (cmd, _) = super::prepare(p, Default::default()).await?;
    let mut c = Channel::connect(cmd).await?;
    let home = "/home/fixture";
    let mut folder = Draft::new(home, Kind::Folder, None);
    folder.input = format!("vm-{}", getrandom::u64().map_err(|_| CHECK)?);
    c.change(&folder).await?;
    let base = format!("{home}/{}", folder.input);
    let mut file = Draft::new(&base, Kind::File, None);
    file.input = "测试.txt".into();
    c.change(&file).await?;
    assert_eq!(c.change(&file).await, Err(INVALID_NAME));
    super::text::vm_edit(&mut c, &base, &file.input).await?;
    let item = c
        .list(&base)
        .await?
        .entries
        .into_iter()
        .find(|e| e.name == file.input)
        .ok_or(CHECK)?;
    let mut perm = Draft::new(&base, Kind::Permissions, Some(&item));
    perm.input = "640".into();
    c.change(&perm).await?;
    assert_eq!(c.change(&perm).await, Err(STALE));
    let updated = c
        .list(&base)
        .await?
        .entries
        .into_iter()
        .find(|e| e.name == file.input)
        .ok_or(CHECK)?;
    assert_eq!(updated.mode, Some(0o100640));
    let mut rename = Draft::new(&base, Kind::Rename, Some(&updated));
    rename.input = "new name.txt".into();
    c.change(&rename).await?;
    super::send::vm_transfer(&mut c, &base).await?;
    let entries = c.list(&base).await?.entries;
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|e| e.name == rename.input));
    for e in entries {
        let mut remove = Draft::new(&base, Kind::Remove, Some(&e));
        assert_eq!(c.change(&remove).await, Err(REVIEW));
        remove.review = true;
        c.change(&remove).await?;
    }
    let dir = c
        .list(home)
        .await?
        .entries
        .into_iter()
        .find(|e| e.name == folder.input)
        .ok_or(CHECK)?;
    let mut rm = Draft::new(home, Kind::Remove, Some(&dir));
    rm.review = true;
    c.change(&rm).await?;
    assert!(
        !c.list(home)
            .await?
            .entries
            .iter()
            .any(|e| e.name == folder.input)
    );
    eprintln!(
        "SFTP VM: mkdir, Unicode file, chmod 640, stale metadata, rename, reviewed removal and cleanup"
    );
    Ok(())
}

#[cfg(test)]
pub(crate) async fn loopback(cmd: std::process::Command) -> Result<()> {
    let mut c = Channel::connect(cmd).await?;
    let readme = c
        .list("/srv")
        .await?
        .entries
        .into_iter()
        .find(|e| e.name == "README.md")
        .ok_or(CHECK)?;
    let mut permission = Draft::new("/srv", Kind::Permissions, Some(&readme));
    permission.input = "640".into();
    c.change(&permission).await?;
    assert_eq!(c.change(&permission).await, Err(STALE));
    let mut file = Draft::new("/srv", Kind::File, None);
    file.input = "test.txt".into();
    c.change(&file).await?;
    assert_eq!(c.change(&file).await, Err(INVALID_NAME));
    let mut folder = Draft::new("/srv", Kind::Folder, None);
    folder.input = "空目录".into();
    c.change(&folder).await?;
    let item = |name: &str, dir: bool| Entry {
        name: name.into(),
        size: Some(0),
        mode: Some(if dir { 0o40700 } else { 0o100600 }),
        directory: dir,
        link_dir: None,
        owner: Some((1000, 1000)),
        modified: Some(123456),
    };
    let mut rename = Draft::new("/srv", Kind::Rename, Some(&item("test.txt", false)));
    rename.input = "data.txt".into();
    c.change(&rename).await?;
    for e in [item("data.txt", false), item("空目录", true)] {
        let mut remove = Draft::new("/srv", Kind::Remove, Some(&e));
        assert_eq!(c.change(&remove).await, Err(REVIEW));
        remove.review = true;
        c.change(&remove).await?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn entry(mode: u32) -> Entry {
        Entry {
            name: "sample".into(),
            mode: Some(mode),
            size: Some(64),
            link_dir: None,
            owner: Some((2, 3)),
            modified: Some(123),
            directory: mode & 0o170000 == 0o040000,
        }
    }
    #[test]
    fn risky_permissions_require_second_review() {
        for bits in ["777", "660", "606", "000", "001"] {
            let mut d = Draft::new("/srv", Kind::Permissions, Some(&entry(0o100644)));
            d.input = bits.into();
            assert_eq!(d.authorized(), Err(REVIEW));
            d.review = true;
            assert_eq!(d.authorized(), Ok(()));
        }
        let mut d = Draft::new("/", Kind::Permissions, Some(&entry(0o40755)));
        d.input = "644".into();
        assert_eq!(d.authorized(), Err(REVIEW));
        for v in ["7", "888", "+77", "0100", " 07", "７７７"] {
            assert!(parse_mode(v).is_err());
        }
    }
    #[test]
    fn reject_links_special_bits_and_ambiguous_targets() {
        for mode in [0o120777, 0o104755, 0o41777, 0o020666, 0o10000] {
            let mut d = Draft::new("/", Kind::Remove, Some(&entry(mode)));
            d.review = true;
            assert_eq!(d.authorized(), Err(UNSUPPORTED));
        }
        let mut d = Draft::new("/srv", Kind::File, None);
        for name in [
            ".",
            "..",
            "a/b",
            r"..\b",
            " a",
            "\n",
            "a\u{202e}",
            "",
            &"x".repeat(256),
        ] {
            d.input = name.into();
            assert_eq!(d.authorized(), Err(INVALID_NAME));
        }
        d.input = "文本 文件.txt".into();
        assert!(d.authorized().is_ok());
    }
}
