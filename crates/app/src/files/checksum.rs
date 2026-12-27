//! SFTP v3 check-file (handle form). Never invoke a shell for a checksum.
use super::{
    Channel, Frame, INVALID, Result,
    receive::READ_WINDOW,
    send::{status, string},
};

const NAME: &[u8] = b"check-file";
const SHA: &[u8] = b"sha256";

// Only negotiate the explicitly advertised v3 form, never assume that
// support for another SFTP extension implies a particular digest algorithm.
pub(super) fn offered(hello: &[u8]) -> Result<bool> {
    let mut frame = Frame(hello);
    let mut seen = false;
    let mut supported = false;
    while !frame.0.is_empty() {
        let name = frame.string()?;
        let list = frame.string()?;
        if name == NAME {
            if seen {
                return Ok(false);
            }
            seen = true;
            supported = list.split(|&b| b == b',').any(|item| item == SHA);
        }
    }
    Ok(supported)
}

fn decode(reply: &[u8], count: usize) -> Result<&[u8]> {
    if reply.first() != Some(&201) {
        return Err(INVALID);
    }
    let mut frame = Frame(reply.get(5..).ok_or(INVALID)?);
    if frame.string()? != NAME
        || frame.string()? != SHA
        || frame.0.len() != count.checked_mul(32).ok_or(INVALID)?
    {
        return Err(INVALID);
    }
    Ok(frame.0)
}

impl Channel {
    async fn hashes(
        &mut self,
        h: &[u8],
        bytes: u64,
        block: u32,
        count: usize,
    ) -> Result<Option<Vec<u8>>> {
        if count == 0 || count > 4096 || bytes == 0 {
            return Err(INVALID);
        }
        let mut args = string(h);
        args.extend(string(SHA));
        args.extend(0u64.to_be_bytes());
        args.extend(bytes.to_be_bytes());
        args.extend(block.to_be_bytes());
        let reply = self
            .packet(200, NAME, &args, (count * 32 + 64).max(4096))
            .await?;
        // Explicit OP_UNSUPPORTED is recoverable. A mismatch, malformed
        // response or transport error must stop the save.
        if status(&reply) == Ok(8) {
            self.check_file = false;
            return Ok(None);
        }
        Ok(Some(decode(&reply, count)?.to_vec()))
    }

    pub(super) async fn remote_digest(
        &mut self,
        h: &[u8],
        size: u64,
        blocks: Option<&mut Vec<[u8; 32]>>,
    ) -> Result<Option<[u8; 32]>> {
        let Some(raw) = self.hashes(h, size, 0, 1).await? else {
            return Ok(None);
        };
        let digest = raw.try_into().map_err(|_| INVALID)?;
        // The whole-file digest remains authoritative. Block digests merely
        // select copy-data candidates. Cap each reply and the total index.
        if self.copy_data
            && let Some(index) = blocks
        {
            let count = (size / READ_WINDOW).min(4096) as usize;
            if count > 0
                && let Some(data) = self
                    .hashes(h, count as u64 * READ_WINDOW, READ_WINDOW as u32, count)
                    .await?
            {
                index.extend_from_slice(data.as_chunks::<32>().0);
            }
        }
        Ok(Some(digest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_unambiguous_sha256_support() -> Result<()> {
        let ext = |v: &[u8]| [string(NAME), string(v)].concat();
        assert!(!offered(&ext(b"md5,sha1"))?);
        assert!(offered(&ext(b"sha1,sha256"))?);
        assert!(!offered(&[ext(SHA), ext(SHA)].concat())?);
        assert!(offered(&[1, 2]).is_err());
        Ok(())
    }

    #[test]
    fn rejects_truncated_extra_or_wrong_hash() -> Result<()> {
        let packet = |alg: &[u8], size: usize| {
            [
                vec![201, 0, 0, 0, 1],
                string(NAME),
                string(alg),
                vec![42; size],
            ]
            .concat()
        };
        assert_eq!(decode(&packet(SHA, 64), 2)?, &[42; 64]);
        for n in [0, 31, 33, 64] {
            assert!(decode(&packet(SHA, n), 1).is_err());
        }
        assert!(decode(&packet(b"sha1", 32), 1).is_err());
        Ok(())
    }
}
