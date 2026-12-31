//! Verified small SFTP reads. Pipeline only within a verification boundary.
use super::{Channel, Frame, Result, preview::Source, send::status};
const CHUNK: usize = 32768;
const LIMIT: usize = 65536;
const FAILED: &str = "文件校验失败。";

impl Channel {
    async fn queue_close(&mut self, h: &[u8], s: &Source) -> Result<()> {
        self.send_request(8, h, &[]).await?;
        self.send_request(7, s.path.as_bytes(), &[]).await?;
        self.send_request(4, h, &[]).await
    }
    fn check_close(replies: &[Vec<u8>], s: &Source) -> Result<()> {
        let [handle, path, closed] = replies else {
            return Err(FAILED);
        };
        Self::verify_entry(handle, &s.entry)?;
        Self::verify_entry(path, &s.entry)?;
        if status(closed)? != 0 {
            return Err(FAILED);
        }
        Ok(())
    }
    pub(super) async fn finish_reader(&mut self, h: &[u8], s: &Source) -> Result<()> {
        self.queue_close(h, s).await?;
        Self::check_close(&self.read_batch(3, 16384).await?, s)
    }
    async fn queue_read(
        &mut self,
        h: &[u8],
        s: &Source,
        offset: u64,
        total: usize,
    ) -> Result<usize> {
        if total > LIMIT
            || offset
                .checked_add(total as u64)
                .is_none_or(|end| end > s.size)
        {
            return Err(FAILED);
        }
        for start in (0..total).step_by(CHUNK) {
            let mut tail = [0; 12];
            tail[..8].copy_from_slice(&(offset + start as u64).to_be_bytes());
            tail[8..].copy_from_slice(&((total - start).min(CHUNK) as u32).to_be_bytes());
            self.send_request(5, h, &tail).await?;
        }

        self.queue_close(h, s).await?;
        Ok(total.div_ceil(CHUNK) + 3)
    }
    async fn collect_read(
        &mut self,
        s: &Source,
        offset: u64,
        total: usize,
        packets: &[Vec<u8>],
    ) -> Result<Vec<u8>> {
        let (replies, checks) = packets.split_at(total.div_ceil(CHUNK));
        Self::check_close(checks, s)?;
        let mut bytes = Vec::with_capacity(total);
        for (i, r) in replies.iter().enumerate() {
            if r[0] != 103 {
                return Err(FAILED);
            }
            let mut frame = Frame(&r[5..]);
            let data = frame.string()?;
            if data.is_empty() || data.len() > (total - i * CHUNK).min(CHUNK) || !frame.0.is_empty()
            {
                return Err(FAILED);
            }
            bytes.extend_from_slice(data);
        }
        if bytes.len() == total {
            return Ok(bytes);
        }
        // A server may cap READ below 32 KiB. Reopen and use the bounded
        // short-read loop. Never splice snapshots or repeat a write.
        let h = self.checked_reader(s).await?;
        let data = super::receive::window(self, &h, offset, total).await?;
        self.finish_reader(&h, s).await?;
        Ok(data)
    }

    pub(super) async fn read_closed(
        &mut self,
        h: &[u8],
        s: &Source,
        offset: u64,
        total: usize,
    ) -> Result<Vec<u8>> {
        let n = self.queue_read(h, s, offset, total).await?;
        let replies = self.read_batch(n, CHUNK + 9).await?;
        self.collect_read(s, offset, total, &replies).await
    }
    // Only after LSTAT and parent checks. Both handles must match before READ.
    pub(super) async fn read_pair(&mut self, a: &Source, b: &Source) -> Result<(Vec<u8>, Vec<u8>)> {
        if a.size > LIMIT as u64
            || b.size > LIMIT as u64
            || (a.parent != b.parent && super::staging::parent(&a.parent)? != b.parent)
            || a.path == b.path
        {
            return Err(FAILED);
        }
        for s in [a, b] {
            self.send_request(3, s.path.as_bytes(), &[0, 0, 0, 1, 0, 0, 0, 0])
                .await?;
        }
        let opened = self.read_batch(2, 16384).await?;
        let first = Self::parse_handle(&opened[0])?;
        let second = Self::parse_handle(&opened[1])?;
        if first == second {
            return Err(FAILED);
        }
        self.send_request(8, &first, &[]).await?;
        self.send_request(8, &second, &[]).await?;
        let attrs = self.read_batch(2, 16384).await?;
        Self::verify_entry(&attrs[0], &a.entry)?;
        Self::verify_entry(&attrs[1], &b.entry)?;
        let n = self.queue_read(&first, a, 0, a.size as usize).await?;
        let m = self.queue_read(&second, b, 0, b.size as usize).await?;
        let replies = self.read_batch(n + m, CHUNK + 9).await?;
        let staged = self
            .collect_read(a, 0, a.size as usize, &replies[..n])
            .await?;
        let current = self
            .collect_read(b, 0, b.size as usize, &replies[n..])
            .await?;
        Ok((staged, current))
    }
}
