//! A paused transfer owns the original locked stage, source and SSH profile.
//! Only a fresh, strictly authenticated channel can resume it.
use super::*;
use crate::files::{ERROR, send};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::sync::{Semaphore, watch};

const DIFFERENT: &str = "续传校验失败，未合并文件。请刷新后重新下载。";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    Running,
    Pausing,
    Paused,
    Checking,
    Reading(u64),
}

pub(crate) struct Control(watch::Sender<Phase>);
impl Default for Control {
    fn default() -> Self {
        Self(watch::Sender::new(Phase::Running))
    }
}

impl Control {
    pub fn state(&self) -> Phase {
        *self.0.borrow()
    }
    pub fn pause(&self) {
        self.0.send_if_modified(|phase| {
            if matches!(phase, Phase::Running | Phase::Reading(_)) {
                *phase = Phase::Pausing;
                true
            } else {
                false
            }
        });
    }
    pub fn resume(&self) {
        self.0.send_if_modified(|phase| {
            if *phase == Phase::Paused {
                *phase = Phase::Checking;
                true
            } else {
                false
            }
        });
    }
    async fn wait(&self, progress: &mut Progress) -> Result<()> {
        let mut changes = self.0.subscribe();
        self.0.send_replace(Phase::Paused);
        progress.update(0, true);
        changes
            .wait_for(|s| *s == Phase::Checking)
            .await
            .map_err(|_| FAILED)?;
        Ok(())
    }
    fn advance(&self, next: Phase) -> Result<()> {
        self.0
            .send_if_modified(|phase| {
                if *phase == Phase::Pausing {
                    false
                } else {
                    *phase = next;
                    true
                }
            })
            .then_some(())
            .ok_or(ERROR)
    }
}

// Keep transport failures distinct from rejected metadata and malformed packets.
// Only the former can put a staged file back into the paused state.
async fn verify(c: &mut Channel, s: &Source, handle: Option<&[u8]>) -> Result<()> {
    let real = c.packet(16, s.parent.as_bytes(), &[], 16384).await?;
    Channel::verify_parent_path(&real, &s.parent).map_err(|_| DIFFERENT)?;
    let path = c.packet(7, s.path.as_bytes(), &[], 16384).await?;
    Channel::verify_entry(&path, &s.entry).map_err(|_| DIFFERENT)?;
    if let Some(h) = handle {
        let opened = c.packet(8, h, &[], 16384).await?;
        Channel::verify_entry(&opened, &s.entry).map_err(|_| DIFFERENT)?;
    }
    Ok(())
}

async fn open(c: &mut Channel, s: &Source) -> Result<Vec<u8>> {
    verify(c, s, None).await?;
    let reply = c
        .packet(3, s.path.as_bytes(), &[0, 0, 0, 1, 0, 0, 0, 0], 16384)
        .await?;
    let h = Channel::parse_handle(&reply).map_err(|_| DIFFERENT)?;
    let opened = c.packet(8, &h, &[], 16384).await?;
    Channel::verify_entry(&opened, &s.entry).map_err(|_| DIFFERENT)?;
    Ok(h)
}

async fn close(c: &mut Channel, s: &Source, h: &[u8]) -> Result<()> {
    verify(c, s, Some(h)).await?;
    if send::status(&c.packet(4, h, &[], 4096).await?)? != 0 {
        return Err(FAILED);
    }
    Ok(())
}

fn local_digest(file: &mut File, pos: u64, gate: &AtomicBool) -> Result<[u8; 32]> {
    use std::io::{Read, Seek};
    if file.metadata().map_err(|_| LOCAL)?.len() != pos {
        return Err(DIFFERENT);
    }
    file.rewind().map_err(|_| LOCAL)?;
    let mut digest = Sha256::new();
    let mut bytes = vec![0; 256 * 1024];
    let mut left = pos;
    while left > 0 {
        if gate.load(Ordering::Acquire) {
            return Err("已取消");
        }
        let n = left.min(bytes.len() as u64) as usize;
        file.read_exact(&mut bytes[..n]).map_err(|_| LOCAL)?;
        digest.update(&bytes[..n]);
        left -= n as u64;
    }
    Ok(digest.finalize().into())
}

pub(super) struct Download {
    draft: Draft,
    gate: Arc<AtomicBool>,
    stage: Option<Stage>,
    pos: u64,
}

impl Download {
    pub(super) fn new(draft: Draft, gate: Arc<AtomicBool>) -> Result<Self> {
        let s = &draft.source;
        if !draft.ready()
            || s.size > LIMIT
            || s.size != s.entry.size.ok_or(FAILED)?
            || Source::new(&s.parent, &s.entry)?.path != s.path
        {
            return Err(FAILED);
        }
        Ok(Self {
            draft,
            gate,
            stage: None,
            pos: 0,
        })
    }

    async fn validate(
        &mut self,
        c: &mut Channel,
        h: &[u8],
        control: &Control,
        progress: &mut Progress,
    ) -> Result<()> {
        let pos = self.pos;
        if pos == 0 {
            return Ok(());
        }
        let mut stage = self.stage.take().ok_or(LOCAL)?;
        let gate = self.gate.clone();
        let (stage, local) = spawn_blocking(move || {
            let digest = local_digest(stage.file.as_mut().ok_or(LOCAL)?, pos, &gate)?;
            Ok::<_, &'static str>((stage, digest))
        })
        .await
        .map_err(|_| LOCAL)??;
        // Restore ownership before the first fallible network await. In
        // particular a second disconnect during prefix validation is resumable.
        self.stage = Some(stage);
        let remote = if c.check_file {
            timeout(Duration::from_secs(120), c.remote_digest(h, pos, None))
                .await
                .map_err(|_| ERROR)??
        } else {
            None
        };
        let remote = if let Some(hash) = remote {
            hash
        } else {
            control.advance(Phase::Reading(0))?;
            progress.update(0, true);
            let mut reads = ReadAhead::new(h, 0, pos, READ_WINDOW)?;
            let mut left = pos;
            let mut digest = Sha256::new();
            while left > 0 {
                let data = timeout(WAIT, reads.next(c)).await.map_err(|_| ERROR)??;
                left = left.checked_sub(data.len() as u64).ok_or(DIFFERENT)?;
                digest.update(&data);
                control.advance(Phase::Reading(pos - left))?;
                progress.update(0, false);
            }
            digest.finalize().into()
        };
        if local != remote {
            return Err(DIFFERENT);
        }
        Ok(())
    }

    pub(super) async fn attempt(
        &mut self,
        c: &mut Channel,
        last: bool,
        progress: &mut Progress,
        control: Option<&Control>,
    ) -> Result<()> {
        let size = self.draft.source.size;
        let h = timeout(WAIT, open(c, &self.draft.source))
            .await
            .map_err(|_| ERROR)??;
        if self.stage.is_none() {
            let folder = self.draft.folder.clone();
            let name = self.draft.name.clone();
            self.stage = Some(
                spawn_blocking(move || Stage::create(&folder, &name))
                    .await
                    .map_err(|_| LOCAL)??,
            );
        } else {
            let control = control.ok_or(FAILED)?;
            self.validate(c, &h, control, progress).await?;
            control.advance(Phase::Running)?;
            progress.begin();
        }
        let mut reads = ReadAhead::new(&h, self.pos, size - self.pos, READ_WINDOW)?;
        while self.pos < size {
            if control.is_some_and(|c| c.state() == Phase::Pausing) {
                return Err(ERROR);
            }
            let data = timeout(WAIT, reads.next(c)).await.map_err(|_| ERROR)??;
            let n = data.len() as u64;
            let mut stage = self.stage.take().ok_or(LOCAL)?;
            self.stage = Some(
                spawn_blocking(move || {
                    stage
                        .file
                        .as_mut()
                        .ok_or(LOCAL)?
                        .write_all(&data)
                        .map_err(|_| LOCAL)?;
                    Ok::<_, &'static str>(stage)
                })
                .await
                .map_err(|_| LOCAL)??,
            );
            self.pos += n;
            progress.update(n, false);
        }
        timeout(WAIT, close(c, &self.draft.source, &h))
            .await
            .map_err(|_| ERROR)??;
        if control.is_some_and(|c| c.state() == Phase::Pausing) {
            return Err(ERROR);
        }
        let stage = self.stage.take().ok_or(LOCAL)?;
        let gate = self.gate.clone();
        spawn_blocking(move || stage.publish_checked(size, &gate, last))
            .await
            .map_err(|_| LOCAL)??;
        progress.done += 1;
        progress.update(0, true);
        Ok(())
    }
}

pub(in crate::files) async fn run(
    p: crate::Profile,
    d: Draft,
    gate: Arc<AtomicBool>,
    slots: Arc<Semaphore>,
    mut progress: Progress,
    control: Arc<Control>,
) -> Result<()> {
    let mut download = Download::new(d, gate)?;
    loop {
        let permit = slots.acquire().await.map_err(|_| FAILED)?;
        progress.begin();
        let result = match send::connect(p.clone()).await {
            Ok(mut c) => {
                download
                    .attempt(&mut c, true, &mut progress, Some(&control))
                    .await
            }
            Err(_) => Err(ERROR),
        };
        drop(permit);
        match result {
            Err(ERROR)
                if download.stage.is_some()
                    && (download.pos > 0 || control.state() != Phase::Running) =>
            {
                control.wait(&mut progress).await?
            }
            Err(ERROR | INVALID) => return Err(FAILED),
            Err(DIFFERENT) if download.stage.is_none() => return Err(FAILED),
            other => return other,
        }
    }
}

// Exercise the actual SFTP digest negotiation on the disposable VM channel.
#[cfg(test)]
pub(in crate::files) async fn vm_check(
    c: &mut Channel,
    draft: Draft,
    data: &[u8],
    progress: &mut Progress,
) -> Result<()> {
    use std::io::Seek;
    let control = Control::default();
    let mut download = Download::new(draft, Arc::new(AtomicBool::new(false)))?;
    let mut stage = Stage::create(&download.draft.folder, &download.draft.name)?;
    let mut prefix = data[..READ_WINDOW as usize].to_vec();
    prefix[128] ^= 1;
    stage
        .file
        .as_mut()
        .ok_or(LOCAL)?
        .write_all(&prefix)
        .map_err(|_| LOCAL)?;
    let temp = stage.temp.clone();
    let dest = stage.dest.clone();
    download.stage = Some(stage);
    download.pos = READ_WINDOW;
    let h = open(c, &download.draft.source).await?;
    assert_eq!(
        download.validate(c, &h, &control, progress).await,
        Err(DIFFERENT)
    );
    close(c, &download.draft.source, &h).await?;
    assert!(!dest.exists());
    let file = download
        .stage
        .as_mut()
        .and_then(|s| s.file.as_mut())
        .ok_or(LOCAL)?;
    file.rewind().map_err(|_| LOCAL)?;
    file.write_all(&data[..READ_WINDOW as usize])
        .map_err(|_| LOCAL)?;
    progress.update(READ_WINDOW, true);
    download.attempt(c, true, progress, Some(&control)).await?;
    assert!(!temp.exists());
    assert!(fs::read(&dest).map_err(|_| LOCAL)? == data);
    fs::remove_file(dest).map_err(|_| LOCAL)?;
    eprintln!(
        "SFTP resume: corrupt prefix rejected, verified {} bytes, {} bytes read for verification, {} remaining",
        READ_WINDOW,
        if c.check_file { 0 } else { READ_WINDOW },
        data.len() as u64 - READ_WINDOW
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_is_explicit_and_pause_survives_concurrent_progress() {
        let c = Control::default();
        c.resume();
        assert_eq!(c.state(), Phase::Running);
        c.pause();
        c.resume();
        assert_eq!(c.state(), Phase::Pausing);
        c.0.send_replace(Phase::Paused);
        c.resume();
        assert_eq!(c.state(), Phase::Checking);
        assert!(c.advance(Phase::Reading(5)).is_ok());
        c.pause();
        assert!(c.advance(Phase::Reading(10)).is_err());
        assert_eq!(c.state(), Phase::Pausing);
    }

    #[cfg(windows)]
    #[test]
    fn cancel_releases_only_the_locked_stage_and_never_overwrites() -> Result<()> {
        let folder = std::env::temp_dir().join(format!(
            "fdshell-stage-{:x}",
            RandomState::new().hash_one("resume")
        ));
        fs::create_dir(&folder).map_err(|_| LOCAL)?;
        let stage = Stage::create(&folder, "sample.bin")?;
        let temp = stage.temp.clone();
        let dest = stage.dest.clone();
        assert!(OpenOptions::new().write(true).open(&temp).is_err());
        fs::write(&dest, b"original").map_err(|_| LOCAL)?;
        drop(stage);
        assert!(!temp.exists());
        assert_eq!(fs::read(&dest).map_err(|_| LOCAL)?, b"original");
        fs::remove_file(dest).map_err(|_| LOCAL)?;
        fs::remove_dir(folder).map_err(|_| LOCAL)?;
        Ok(())
    }

    #[test]
    fn prefix_must_match_exact_length_and_position_before_append() -> std::io::Result<()> {
        let path = std::env::temp_dir().join(format!(
            "fdshell-check-{:x}",
            RandomState::new().hash_one("resume")
        ));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(b"verified")?;
        let gate = AtomicBool::new(false);
        assert_eq!(local_digest(&mut file, 7, &gate), Err(DIFFERENT));
        assert_eq!(
            local_digest(&mut file, 8, &gate),
            Ok(Sha256::digest(b"verified").into())
        );
        file.write_all(b"-tail")?;
        assert_eq!(fs::read(&path)?, b"verified-tail");
        gate.store(true, Ordering::Release);
        assert_eq!(local_digest(&mut file, 13, &gate), Err("已取消"));
        drop(file);
        fs::remove_file(path)
    }
}
