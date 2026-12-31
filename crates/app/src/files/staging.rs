//! Shared directories require a private staging namespace. Keep it on the
//! target filesystem and use independent unpredictable directory and file names.
use super::{
    Channel, Entry, Result, destination,
    send::status,
    text::{ATTRS, CREATE_DENIED, STAGING},
};

pub(super) fn random_name(ext: &str) -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| STAGING)?;
    Ok(format!(
        ".fdshell-{:032x}.{ext}",
        u128::from_le_bytes(bytes)
    ))
}

pub(super) fn parent(path: &str) -> Result<&str> {
    let (dir, _) = path.rsplit_once('/').ok_or(STAGING)?;
    Ok(if dir.is_empty() { "/" } else { dir })
}

fn creator_allowed(uid: u32, owner: Option<(u32, u32)>) -> bool {
    owner.is_some_and(|(expected, _)| uid == expected || uid == 0)
}

impl Channel {
    pub(super) async fn private_directory(&mut self, dir: &str, original: &Entry) -> Result<()> {
        self.send_request(16, dir.as_bytes(), &[]).await?;
        self.send_request(7, dir.as_bytes(), &[]).await?;
        let replies = self.read_batch(2, 16384).await?;
        Self::check_private(dir, original, &replies)
    }
    fn check_private(dir: &str, original: &Entry, replies: &[Vec<u8>]) -> Result<()> {
        Self::verify_parent_path(&replies[0], dir).map_err(|_| STAGING)?;
        let info = Self::target_entry(&replies[1], "").map_err(|_| STAGING)?;
        // A setgid parent can propagate the group and setgid flag to its children.
        if !info.directory
            || !matches!(info.mode, Some(0o40700 | 0o42700))
            || !creator_allowed(info.owner.ok_or(STAGING)?.0, original.owner)
        {
            return Err(STAGING);
        }
        Ok(())
    }
    pub(super) async fn stage_directory(
        &mut self,
        base: &str,
        old: &Entry,
        isolate: bool,
    ) -> Result<String> {
        if !isolate {
            return Ok(base.to_owned());
        }
        if self.agent {
            return Err(super::text::SHARED);
        }
        let dir = destination(base, &random_name("tmp")?).ok_or(STAGING)?;
        let attrs = [4u32.to_be_bytes(), 0o700u32.to_be_bytes()].concat();
        let r = self.packet(14, dir.as_bytes(), &attrs, 16384).await?;
        match status(&r) {
            Ok(0) => (),
            Ok(3) => return Err(CREATE_DENIED),
            _ => return Err(STAGING),
        }
        self.private_directory(&dir, old).await?;
        Ok(dir)
    }

    pub(super) async fn check_creator(
        &mut self,
        dir: &str,
        base: &str,
        created: &Entry,
        old: &Entry,
    ) -> Result<()> {
        if !creator_allowed(created.owner.ok_or(ATTRS)?.0, old.owner)
            || (self.agent && created.owner != old.owner)
        {
            return Err(ATTRS);
        }
        if dir != base {
            self.private_directory(dir, created).await?;
        }
        Ok(())
    }

    // Change the new file by handle only. Never change permissions on the
    // original, its parent, or a path obtained from the remote directory list.
    pub(super) async fn restore_stage_owner(
        &mut self,
        handle: &[u8],
        created: &Entry,
        old: &Entry,
    ) -> Result<()> {
        if created.owner == old.owner {
            return Ok(());
        }
        let (uid, gid) = old.owner.ok_or(ATTRS)?;
        if self.agent || !creator_allowed(created.owner.ok_or(ATTRS)?.0, old.owner) {
            return Err(ATTRS);
        }
        let attrs = [2u32.to_be_bytes(), uid.to_be_bytes(), gid.to_be_bytes()].concat();
        self.apply_one(10, handle, &attrs).await.map_err(|_| ATTRS)
    }

    /// Recheck both directories and names in one round trip immediately
    /// before rename. A private parent becoming shared invalidates flat staging.
    pub(super) async fn publication_entries(
        &mut self,
        path: &str,
        old: &Entry,
        partial: &str,
    ) -> Result<Entry> {
        let dir = parent(partial)?;
        let base = parent(path)?;
        let nested = dir != base;
        if nested {
            if self.agent || parent(dir)? != base {
                return Err(STAGING);
            }
            self.send_request(16, dir.as_bytes(), &[]).await?;
            self.send_request(7, dir.as_bytes(), &[]).await?;
        }
        self.send_request(16, base.as_bytes(), &[]).await?;
        for name in [base, path, partial] {
            self.send_request(7, name.as_bytes(), &[]).await?;
        }
        let replies = self.read_batch(if nested { 6 } else { 4 }, 16384).await?;
        let checks = if nested {
            Self::check_private(dir, old, &replies[..2])?;
            &replies[2..]
        } else {
            &replies[..]
        };
        Self::verify_parent_path(&checks[0], base)?;
        if self.destination_policy(&checks[1], old)? && !nested {
            return Err(STAGING);
        }
        Self::verify_entry(&checks[2], old)?;
        Self::target_entry(&checks[3], partial.rsplit('/').next().ok_or(STAGING)?)
    }

    pub(super) async fn remove_staging_dir(&mut self, dir: &str, old: &Entry) -> Result<()> {
        // Only RMDIR for the just-created empty directory. No recursive cleanup.
        self.private_directory(dir, old).await?;
        self.apply_one(15, dir.as_bytes(), &[]).await
    }
}
