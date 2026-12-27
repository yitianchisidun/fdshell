//! Bounded Linux mount usage over the existing read-only monitoring channel.
use super::{Channel, Frame, INVALID, Result, send::string, valid_path};
use std::sync::Arc;

pub(super) const STATVFS: &[u8] = b"statvfs@openssh.com";
const TARGETS: [&str; 5] = ["/", "/home", "/var", "/srv", "/data"];

pub(crate) struct Disk {
    pub device: String,
    pub mount: &'static str,
    pub used: u64,
    pub total: u64,
    pub available: u64,
}

// Never use remote strings as request paths. Skip stacked and network mounts.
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

fn usage(data: &[u8], mount: &'static str, device: &str) -> Option<Disk> {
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
    Some(Disk {
        device: device.into(),
        mount,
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

// One round for all eligible mounts, ordered by request ID before decoding.
pub(super) async fn read(c: &mut Channel, info: &str) -> Result<Arc<[Disk]>> {
    let mounts = targets(info);
    for (mount, _) in &mounts {
        c.send_request(200, STATVFS, &string(mount.as_bytes()))
            .await?;
    }
    let replies = c.read_batch(mounts.len(), 4096).await?;
    let mut disks = Vec::new();
    for ((mount, device), reply) in mounts.into_iter().zip(replies) {
        match reply[0] {
            101 => continue, // Permission denied or implementation unavailable.
            201 => {
                if let Some(disk) = usage(&reply[5..], mount, device) {
                    disks.push(disk);
                }
            }
            _ => return Err(INVALID),
        }
    }
    Ok(disks.into())
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let disk = usage(&data, "/", "overlay").ok_or(INVALID)?;
        assert_eq!(
            (disk.total, disk.used, disk.available),
            (409600, 172032, 225280)
        );
        Ok(())
    }
    #[test]
    fn invalid_stats_are_not_reported_as_zero() {
        assert!(usage(&[0; 87], "/", "overlay").is_none());
        for (n, free, avail) in [(u64::MAX, 1, 0), (1, 2, 0), (1, 1, 2), (0, 0, 0)] {
            let data = [8192u64, 4096, n, free, avail, 0, 0, 0, 0, 0, 0]
                .map(u64::to_be_bytes)
                .concat();
            assert!(usage(&data, "/", "overlay").is_none());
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
