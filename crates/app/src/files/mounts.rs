//! Bounded Linux mount usage over the existing read-only monitoring channel.
use super::{Channel, Frame, INVALID, Result, send::string, valid_path};
use std::{collections::BTreeMap, sync::Arc};

pub(super) const STATVFS: &[u8] = b"statvfs@openssh.com";
const TARGETS: [&str; 5] = ["/", "/home", "/var", "/srv", "/data"];

const MAX_MOUNTS: usize = 512;
const CAPACITY_LIMIT: usize = 96;

pub(crate) struct Disk {
    pub device: String,
    pub mount: String,
    pub fs: String,
    pub local: bool,
    pub readonly: bool,
    pub space: Option<Space>,
}
pub(crate) struct Space {
    pub used: u64,
    pub total: u64,
    pub available: u64,
}

// MCP only queries fixed paths. Skip stacked and network mounts.
// Keep only short device labels and discard all flags and superblock options.
fn devices(text: &str) -> [Option<&str>; TARGETS.len()] {
    let mut found = [None; TARGETS.len()];
    let mut seen = [false; TARGETS.len()];
    for line in text.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let Some(path) = left.split_ascii_whitespace().nth(4) else {
            continue;
        };
        let Some(i) = TARGETS.iter().position(|t| *t == path) else {
            continue;
        };
        if std::mem::replace(&mut seen[i], true) {
            found[i] = None;
            continue;
        }
        let mut fields = right.split_ascii_whitespace();
        if !matches!(
            fields.next(),
            Some("ext2" | "ext3" | "ext4" | "xfs" | "btrfs" | "f2fs" | "overlay")
        ) {
            continue;
        }
        let Some(name) = fields.next() else { continue };
        if (name.starts_with("/dev/") || name == "overlay")
            && name.len() <= 80
            && valid_path(name)
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-+".contains(&b))
            && !name.split('/').any(|seg| matches!(seg, "." | ".."))
        {
            found[i] = Some(name);
        }
    }
    found
}

fn usage(data: &[u8]) -> Option<Space> {
    // OpenSSH statvfs v2 returns exactly eleven network-order uint64 fields.
    if data.len() != 88 {
        return None;
    }
    let mut f = Frame(data);
    let mut next = || Some(u64::from_be_bytes(f.take(8).ok()?.try_into().ok()?));
    let _block_size = next()?;
    let unit = next()?;
    let blocks = next()?;
    let free = next()?;
    let avail = next()?;
    if unit == 0 || blocks == 0 || avail > free {
        return None;
    }
    Some(Space {
        total: blocks.checked_mul(unit)?,
        used: blocks.checked_sub(free)?.checked_mul(unit)?,
        available: avail.checked_mul(unit)?,
    })
}

fn targets(info: &str) -> Vec<(&'static str, &str)> {
    TARGETS
        .into_iter()
        .zip(devices(info))
        .filter_map(|(mount, device)| Some((mount, device?)))
        .collect()
}

// Linux escapes whitespace and backslashes as octal. Reject malformed
// escapes, controls, relative and non-canonical paths before any SFTP I/O.
fn path(raw: &str) -> Option<String> {
    if !raw.starts_with('/') || raw.len() > 4096 {
        return None;
    }
    let mut text = String::with_capacity(raw.len());
    let mut chunks = raw.split('\\');
    text.push_str(chunks.next()?);
    for chunk in chunks {
        let (code, tail) = chunk.split_at_checked(3)?;
        text.push(match code {
            "040" => ' ',
            "134" => '\\',
            _ => return None,
        });
        text.push_str(tail);
    }
    (valid_path(&text)
        && (text == "/" || !text[1..].split('/').any(|s| matches!(s, "" | "." | ".."))))
    .then_some(text)
}

fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-+".contains(&c))
}

// The source may contain credentials for a remote filesystem. Only keep
// block device paths, or a short, single-component label for virtual mounts.
fn desktop_mounts(info: &str) -> Vec<Disk> {
    let mut paths = BTreeMap::new();
    for line in info.lines() {
        let Some((head, tail)) = line.split_once(" - ") else {
            continue;
        };
        let mut head = head.split_ascii_whitespace();
        let Some(mount) = head.nth(4).and_then(path) else {
            continue;
        };
        if let Some(duplicate) = paths.get_mut(&mount) {
            *duplicate = None;
            continue;
        }
        let mut fields = tail.split_ascii_whitespace();
        let (Some(flags), Some(fs), Some(source), Some(superflags)) =
            (head.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if !token(fs) {
            continue;
        }
        let device = if source.starts_with("/dev/") {
            let Some(name) = path(source) else { continue };
            name
        } else if token(source)
            && matches!(
                fs,
                "tmpfs"
                    | "devtmpfs"
                    | "proc"
                    | "sysfs"
                    | "ramfs"
                    | "overlay"
                    | "cgroup"
                    | "cgroup2"
            )
        {
            source.into()
        } else {
            fs.into()
        };
        let local = (device.starts_with("/dev/")
            && matches!(
                fs,
                "ext2"
                    | "ext3"
                    | "ext4"
                    | "xfs"
                    | "btrfs"
                    | "f2fs"
                    | "vfat"
                    | "exfat"
                    | "ntfs"
                    | "ntfs3"
                    | "bcachefs"
                    | "jfs"
                    | "reiserfs"
                    | "erofs"
                    | "udf"
                    | "iso9660"
            ))
            || fs == "zfs"
            || (mount == "/" && fs == "overlay");
        let readonly = flags
            .split(',')
            .chain(superflags.split(','))
            .any(|v| v == "ro");
        paths.insert(mount, Some((device, fs, local, readonly)));
    }
    let mut rows: Vec<_> = paths
        .into_iter()
        .filter_map(|(mount, row)| {
            let (device, fs, local, readonly) = row?;
            Some(Disk {
                device,
                mount,
                fs: fs.to_owned(),
                local,
                readonly,
                space: None,
            })
        })
        .collect();
    // Prioritize capacity-bearing local filesystems over pseudo mounts.
    rows.sort_by_key(|d| {
        (
            !d.local,
            !d.has_capacity(),
            TARGETS
                .iter()
                .position(|p| *p == d.mount)
                .unwrap_or(TARGETS.len()),
        )
    });
    rows.truncate(MAX_MOUNTS);
    rows
}

impl Disk {
    fn has_capacity(&self) -> bool {
        self.local
            || matches!(
                self.fs.as_str(),
                "tmpfs" | "devtmpfs" | "ramfs" | "squashfs" | "overlay"
            )
    }
}

pub(super) async fn read(c: &mut Channel, info: &str) -> Result<Arc<[Disk]>> {
    let mut disks: Vec<Disk> = if c.agent {
        targets(info)
            .into_iter()
            .map(|(mount, device)| Disk {
                device: device.into(),
                mount: mount.into(),
                fs: String::new(),
                local: true,
                readonly: false,
                space: None,
            })
            .collect()
    } else {
        desktop_mounts(info)
    };
    if c.statvfs {
        let count = disks
            .iter()
            .take(CAPACITY_LIMIT)
            .take_while(|d| d.has_capacity())
            .count();
        for batch in disks[..count].chunks_mut(24) {
            for disk in &*batch {
                c.send_request(200, STATVFS, &string(disk.mount.as_bytes()))
                    .await?;
            }
            let replies = c.read_batch(batch.len(), 4096).await?;
            for (disk, reply) in batch.iter_mut().zip(replies) {
                match reply[0] {
                    101 => continue,
                    201 => disk.space = usage(&reply[5..]),
                    _ => return Err(INVALID),
                }
            }
        }
    }
    if c.agent {
        disks.retain(|d| d.space.is_some());
    }
    Ok(disks.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_mounts_include_virtual_and_custom_paths_without_exposing_remote_sources() {
        let info = r"1 1 1:1 / / rw - ext4 /dev/sda1 rw
2 1 1:2 / /opt/jobs\040archive ro - xfs /dev/mapper/jobs rw
3 1 1:3 / /dev/shm rw - tmpfs tmpfs rw
4 1 1:4 / /snap/tool rw - squashfs /dev/loop4 ro
5 1 1:5 / /remote ro - cifs //user:pass@host/share ro
6 1 1:6 / /proc rw - proc proc rw
7 1 1:7 / /ambiguous rw - ext4 /dev/disk rw
8 1 1:8 / /ambiguous rw - nfs 10.1.2.3:/test rw
9 1 1:9 / /invalid/../etc rw - xfs /dev/sda2 rw";
        let rows = desktop_mounts(info);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].mount, "/");
        assert_eq!(rows[1].mount, "/opt/jobs archive");
        assert!(rows[1].local && rows[1].readonly);
        assert_eq!(rows[2].mount, "/dev/shm");
        assert!(rows[3].readonly && !rows[3].local);
        assert_eq!(rows[5].device, "cifs");
        assert!(rows[..4].iter().all(Disk::has_capacity));
        assert!(rows[4..].iter().all(|r| !r.has_capacity()));
        assert_eq!(targets(info), [("/", "/dev/sda1")]);
    }
    #[test]
    fn desktop_path_limits_and_table_budget_are_enforced() {
        assert_eq!(path(r"/home/a\134b").as_deref(), Some(r"/home/a\b"));
        for bad in [
            r"/a\011b",
            r"/a\012b",
            r"/a\12",
            "/.",
            "/a//b",
            "test",
            "/test/",
            "/\u{202e}abc",
            &format!("/{}", "a".repeat(4096)),
        ] {
            assert!(path(bad).is_none(), "{bad}");
        }
        let mut input = String::new();
        for i in 1..1000 {
            input.push_str(&format!("{i} 1 1:1 / /dev/{i} ro - tmpfs tmpfs ro\n"));
        }
        input.push_str("1001 1 1:1 / /z rw - ext4 /dev/sda1 rw\n");
        let rows = desktop_mounts(&input);
        assert_eq!(rows.len(), MAX_MOUNTS);
        assert_eq!(rows[0].mount, "/z");
    }
    #[test]
    fn only_unambiguous_local_devices_are_selected() {
        let s = "1 1 1:1 / / rw - ext4 /dev/sda1 rw\n2 1 1:2 / /home rw - ext4 /dev/vdb rw\n3 1 1:3 / /home rw - overlay overlay rw\n4 1 1:4 / /data rw - nfs /dev/a rw\n5 1 1:5 / /srv rw - xfs /dev/../fake rw\n6 1 1:6 / /other rw - ext4 /dev/other rw";
        assert_eq!(devices(s), [Some("/dev/sda1"), None, None, None, None]);
        assert_eq!(targets(s), [("/", "/dev/sda1")]);
    }
    #[test]
    fn mount_batch_is_bounded_and_ordered_by_fixed_paths() {
        let info = "1 1 1:1 / /data rw - xfs /dev/b rw\n2 1 1:2 / /home rw - ext4 /dev/a rw";
        assert_eq!(targets(info), [("/home", "/dev/a"), ("/data", "/dev/b")]);
        assert!(targets(&format!("{info}\n{info}")).is_empty());
    }
    #[test]
    fn reserved_blocks_are_not_available_to_users() -> Result<()> {
        let data = [8192u64, 4096, 100, 58, 55, 0, 0, 0, 0, 0, 0]
            .map(u64::to_be_bytes)
            .concat();
        let disk = usage(&data).ok_or(INVALID)?;
        assert_eq!(
            (disk.total, disk.used, disk.available),
            (409600, 172032, 225280)
        );
        Ok(())
    }
    #[test]
    fn invalid_stats_are_not_reported_as_zero() {
        assert!(usage(&[0; 87]).is_none());
        for (n, free, avail) in [(u64::MAX, 1, 0), (1, 2, 0), (1, 1, 2), (0, 0, 0)] {
            let data = [8192u64, 4096, n, free, avail, 0, 0, 0, 0, 0, 0]
                .map(u64::to_be_bytes)
                .concat();
            assert!(usage(&data).is_none());
        }
    }
    #[test]
    fn extension_version_and_uniqueness_are_required() -> Result<()> {
        let mut args = string(STATVFS);
        args.extend(string(b"2"));
        assert!(super::super::supports(&args, STATVFS, b"2")?);
        assert!(!super::super::supports(&args, STATVFS, b"1")?);
        args.extend(args.clone());
        assert!(!super::super::supports(&args, STATVFS, b"2")?);
        Ok(())
    }
}
