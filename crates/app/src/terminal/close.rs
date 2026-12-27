//! Win32 OpenSSH and ConPTY share stdout with diagnostics. An observed
//! channel close can wake a blocked console read, but never decides status.
use zeroize::Zeroizing;

const PREFIX: &[u8] = b"debug2: ";
const MAX: usize = 512;

pub(super) struct CloseLine {
    pid: Option<String>,
    line: Zeroizing<Vec<u8>>,
}

impl CloseLine {
    pub(super) fn new(login: &str) -> Self {
        let pid = login.split_once("(pid=").and_then(|(_, tail)| {
            let (pid, _) = tail.split_once("):")?;
            pid.parse::<u32>()
                .ok()
                .map(|n| format!("(pid={n}): channel 0: rcvd close"))
        });
        Self {
            pid,
            line: Zeroizing::new(Vec::new()),
        }
    }

    pub(super) fn filter<'a>(
        &mut self,
        bytes: Option<&'a [u8]>,
        clean: &'a mut Vec<u8>,
        closing: &tokio::sync::Notify,
    ) -> &'a [u8] {
        clean.clear();
        let Some(bytes) = bytes else {
            self.flush(clean);
            return clean;
        };
        // Avoid allocating or copying the common path (ordinary PTY output).
        if !self.pending() && !bytes.contains(&b'd') {
            return bytes;
        }
        if self.feed(bytes, clean) {
            closing.notify_one();
        }
        clean
    }

    // Prefixes can cross any ConPTY read boundary, including single bytes.
    // Keep the candidate bounded even on malformed or binary terminal output.
    pub(super) fn feed(&mut self, mut bytes: &[u8], dst: &mut Vec<u8>) -> bool {
        let Some(suffix) = &self.pid else {
            dst.extend_from_slice(bytes);
            return false;
        };
        let mut matched = false;
        while !bytes.is_empty() {
            if self.line.is_empty() {
                let Some(pos) = bytes.iter().position(|&b| b == b'd') else {
                    dst.extend_from_slice(bytes);
                    break;
                };
                dst.extend_from_slice(&bytes[..pos]);
                bytes = &bytes[pos..];
            }
            if self.line.len() < PREFIX.len() {
                let rest = &PREFIX[self.line.len()..];
                let n = rest.len().min(bytes.len());
                if rest[..n] != bytes[..n] {
                    if self.line.is_empty() {
                        dst.push(bytes[0]);
                        bytes = &bytes[1..];
                    } else {
                        // The next byte may itself start another candidate.
                        dst.append(&mut self.line);
                    }
                    continue;
                }
                self.line.extend_from_slice(&bytes[..n]);
                bytes = &bytes[n..];
                if bytes.is_empty() {
                    break;
                }
            }
            let n = bytes
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |p| p + 1)
                .min(MAX - self.line.len());
            self.line.extend_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            if self.line.ends_with(b"\n") {
                let is_close = std::str::from_utf8(&self.line).is_ok_and(|text| {
                    text.contains("nchan.c:chan_rcvd_oclose():")
                        && text.trim_end().trim_end_matches("\x1b[K").ends_with(suffix)
                });
                if is_close {
                    matched = true;
                    self.line.clear();
                    continue;
                }
            } else if self.line.len() < MAX {
                break;
            }
            dst.append(&mut self.line);
        }
        matched
    }

    pub(super) fn pending_wait(&self) -> std::time::Duration {
        // Keep an ambiguous single 'd' echo below a frame.
        std::time::Duration::from_millis(if self.line.len() < PREFIX.len() {
            1
        } else {
            16
        })
    }

    pub(super) fn pending(&self) -> bool {
        !self.line.is_empty()
    }

    pub(super) fn flush(&mut self, dst: &mut Vec<u8>) {
        dst.append(&mut self.line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn close_line_handles_all_read_boundaries_and_console_erase() {
        let bytes = b"enddebug2: C:\\build\\nchan.c:chan_rcvd_oclose():270 (pid=42): channel 0: rcvd close\x1b[K\r\ntail";
        for width in 1..=bytes.len() {
            let mut filter = CloseLine::new("login (pid=42): ok");
            let signal = tokio::sync::Notify::new();
            let mut scratch = Vec::new();
            let mut output = Vec::new();
            for chunk in bytes.chunks(width) {
                output.extend_from_slice(filter.filter(Some(chunk), &mut scratch, &signal));
            }
            filter.flush(&mut output);
            assert_eq!(output, b"endtail", "chunk size {width}");
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(10), signal.notified())
                    .await
                    .is_ok(),
                "no close signal for chunk size {width}"
            );
        }
    }

    #[test]
    fn close_diagnostic_preserves_adjacent_output_and_foreign_logs() {
        let mut filter = CloseLine::new("ssh_userauth2():494 (pid=42): Authenticated to fixture");
        let mut dst = Vec::new();
        assert!(!filter.feed(
            b"done\r\ndebug2: nchan.c:chan_rcvd_oclose():270 (pid=",
            &mut dst
        ));
        assert!(filter.feed(b"42): channel 0: rcvd close\r\ntail", &mut dst));
        assert_eq!(dst, b"done\r\ntail");
        for line in [
            b"debug2: nchan.c:chan_rcvd_oclose():270 (pid=41): channel 0: rcvd close\r\n"
                .as_slice(),
            b"debug2: still here",
            b"d",
            b"no change\n",
        ] {
            dst.clear();
            assert!(!filter.feed(line, &mut dst));
            filter.flush(&mut dst);
            assert_eq!(dst, line);
        }
    }
}
