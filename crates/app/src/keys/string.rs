//! Bounded Redis string windows. Offsets always count source bytes.
//! Only a separate, complete and validated value may be submitted for editing.
use super::{LEASE, Link, PREVIEW_LIMIT, Pending, Profile, READ, Snapshot, valid_text};
use crate::egui;
use std::collections::VecDeque;

pub(crate) const INTERRUPTED: &str = "读取中断或键已变化，请重新读取。";

pub(crate) struct Part {
    pub start: usize,
    pub end: usize,
    pub more: bool,
    pub hex: bool,
    pub display: String,
}
impl Part {
    fn decode(start: usize, data: &[u8]) -> Self {
        Self::window(start, data, PREVIEW_LIMIT)
    }
    pub(crate) fn window(start: usize, data: &[u8], limit: usize) -> Self {
        let bytes = &data[..data.len().min(limit)];
        let more = data.len() > bytes.len();
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => Some(text),
            // A partial code point belongs to the next window. Never insert a
            // replacement character or advance past the lead byte.
            Err(err) if more && err.error_len().is_none() => {
                std::str::from_utf8(&bytes[..err.valid_up_to()]).ok()
            }
            _ => None,
        };
        if let Some(text) = text.filter(|s| valid_text(s)) {
            return Self {
                start,
                end: start + text.len(),
                more,
                hex: false,
                display: text.to_owned(),
            };
        }
        // Never render control sequences, bidi overrides or invalid UTF-8.
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let mut display = String::with_capacity(bytes.len() * 3);
        for (i, b) in bytes.iter().enumerate() {
            if i > 0 {
                display.push(if i % 16 == 0 { '\n' } else { ' ' });
            }
            display.push(char::from(HEX[usize::from(b >> 4)]));
            display.push(char::from(HEX[usize::from(b & 15)]));
        }
        Self {
            start,
            end: start + bytes.len(),
            more,
            hex: true,
            display,
        }
    }
}

pub(crate) struct Value {
    pub full: Option<String>,
    pub format_available: Option<bool>,
    // Only the visible layout. A layout change alone is never a pending write.
    pub formatted: Option<zeroize::Zeroizing<String>>,
    pub part: Part,
    previous: VecDeque<usize>,
    pending: Option<Pending<Part>>,
    pub error: Option<&'static str>,
}
impl Value {
    #[cfg(test)]
    pub(crate) fn fixture(text: &str) -> Self {
        Self::new(text.as_bytes().to_vec(), super::EDIT_LIMIT)
    }

    pub(super) fn new(bytes: Vec<u8>, limit: usize) -> Self {
        let part = Part::decode(0, &bytes);
        let full = if bytes.len() <= limit {
            String::from_utf8(bytes).ok().filter(|s| valid_text(s))
        } else {
            None
        };
        Self {
            full,
            formatted: None,
            format_available: None,
            part,
            previous: VecDeque::new(),
            pending: None,
            error: None,
        }
    }
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub fn needs_link(&self) -> bool {
        self.full.is_none() && (self.part.more || self.part.start > 0)
    }
    pub fn first_only(&self) -> bool {
        self.previous.is_empty() && self.part.start > 0
    }
    fn accept(&mut self, part: Part) {
        if part.start == 0 {
            self.previous.clear();
        } else if part.start > self.part.start {
            if self.previous.len() == 32 {
                self.previous.pop_front();
            }
            self.previous.push_back(self.part.start);
        } else {
            self.previous.pop_back();
        }
        self.formatted = None;
        self.format_available = None;
        self.part = part;
    }
}
// Only complete, WATCH-protected strings within the edit budget need a full copy.
// A large editable key should cost the same first window as a read-only one.
pub(super) async fn initial(
    link: &mut Link,
    key: &str,
    protected: bool,
) -> Result<Value, &'static str> {
    if protected {
        return Ok(Value::new(
            fetch(link, key, 0, PREVIEW_LIMIT).await?,
            PREVIEW_LIMIT,
        ));
    }
    let (size, head): (u64, redis::Value) = redis::pipe()
        .cmd("STRLEN")
        .arg(key)
        .cmd("GETRANGE")
        .arg(key)
        .arg(0)
        .arg(PREVIEW_LIMIT)
        .query_async(&mut link.inner)
        .await
        .map_err(|_| READ)?;
    let redis::Value::BulkString(mut bytes) = head else {
        return Err(READ);
    };
    if bytes.len() as u64 != size.min((PREVIEW_LIMIT + 1) as u64) {
        return Err(INTERRUPTED);
    }
    if size > super::EDIT_LIMIT as u64 {
        return Ok(Value::new(bytes, PREVIEW_LIMIT));
    }
    if bytes.len() < size as usize {
        let rest = fetch(link, key, bytes.len(), size as usize - bytes.len()).await?;
        if bytes.len() + rest.len() != size as usize {
            return Err(INTERRUPTED);
        }
        bytes.extend_from_slice(&rest);
    }
    Ok(Value::new(bytes, super::EDIT_LIMIT))
}
pub(crate) async fn fetch(
    link: &mut Link,
    key: &str,
    start: usize,
    limit: usize,
) -> Result<Vec<u8>, &'static str> {
    let end = start.checked_add(limit).ok_or(READ)?;
    let data = match redis::cmd("GETRANGE")
        .arg(key)
        .arg(start)
        .arg(end)
        .query_async::<redis::Value>(&mut link.inner)
        .await
        .map_err(|_| READ)?
    {
        redis::Value::BulkString(bytes) => bytes,
        redis::Value::SimpleString(s) => s.into_bytes(),
        redis::Value::Okay => b"OK".to_vec(),
        _ => return Err(READ),
    };
    if data.len() > limit + 1 {
        return Err(READ);
    }
    Ok(data)
}
impl Snapshot {
    pub fn turn_string(
        &mut self,
        p: &Profile,
        forward: bool,
        rt: &tokio::runtime::Runtime,
        ctx: &egui::Context,
    ) {
        let Some(value) = &mut self.string else {
            return;
        };
        if p != &self.target || self.edit.is_some() || value.loading() || value.error.is_some() {
            return;
        }
        let start = if forward && value.part.more {
            value.part.end
        } else if !forward && value.part.start > 0 {
            value.previous.back().copied().unwrap_or_default()
        } else {
            return;
        };
        if let Some(full) = &value.full {
            if let Some(bytes) = full.as_bytes().get(start..) {
                value.accept(Part::decode(start, bytes));
                ctx.request_repaint();
            }
            return;
        }
        let Some(remaining) = LEASE.checked_sub(self.started.elapsed()) else {
            return;
        };
        let Some(mut link) = self.connection.take() else {
            return;
        };
        let key = self.key.clone();
        value.pending = Some(super::read_task(rt, ctx, remaining, async move {
            link.begin_batch();
            let bytes = fetch(&mut link, &key, start, PREVIEW_LIMIT).await?;
            if bytes.is_empty() {
                return Err(INTERRUPTED);
            }
            Ok((link, Part::decode(start, &bytes)))
        }));
    }
    pub fn poll_string(&mut self) -> Option<bool> {
        let value = self.string.as_mut()?;
        let result = value.pending.as_mut()?.poll()?;
        value.pending = None;
        match result {
            Ok((link, part)) if self.started.elapsed() < LEASE => {
                self.connection = Some(link);
                value.accept(part);
                Some(true)
            }
            _ => {
                value.error = Some(INTERRUPTED);
                Some(false)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        adapter::{Report, run},
        keys::respond,
    };
    type Test = Result<(), Box<dyn std::error::Error>>;
    #[test]
    fn boundaries_keep_utf8_and_disallow_partial_edits() {
        let text = "x".repeat(PREVIEW_LIMIT - 1) + "中文😀";
        let value = Value::new(text.clone().into_bytes(), PREVIEW_LIMIT);
        assert_eq!(value.part.end, 4095);
        assert!(value.full.is_none() && value.needs_link());
        let part = Part::decode(value.part.end, &text.as_bytes()[value.part.end..]);
        assert!(!part.more && !part.hex);
        assert_eq!(value.part.display + &part.display, text);
        let small = Value::new(text.clone().into_bytes(), crate::keys::EDIT_LIMIT);
        assert_eq!(small.full.as_deref(), Some(text.as_str()));
        assert!(!small.needs_link());
        assert!(
            Value::new(vec![b'x'; 65537], crate::keys::EDIT_LIMIT)
                .full
                .is_none()
        );
    }
    #[test]
    fn binary_and_controls_stay_hex_only() {
        for bytes in [
            b"\xff".as_slice(),
            b"\x1b[0m",
            b"\0",
            "ab\u{202e}x".as_bytes(),
            &[0xe4],
        ] {
            let v = Value::new(bytes.to_vec(), PREVIEW_LIMIT);
            assert!(v.part.hex && v.full.is_none());
            assert!(
                v.part
                    .display
                    .chars()
                    .all(|ch| ch.is_ascii_hexdigit() || ch == ' ')
            );
            assert_eq!(v.part.end, bytes.len());
        }
        assert_eq!(Part::decode(0, b"\x00\xff").display, "00 FF");
        let bytes = (0..=255u8).collect::<Vec<_>>();
        let hex = Part::decode(0, &bytes).display;
        assert_eq!(hex.lines().count(), 16);
        assert!(
            hex.split_whitespace()
                .eq(bytes.iter().map(|b| format!("{b:02X}")))
        );
    }
    #[test]
    fn history_is_bounded_and_can_jump_home() {
        let mut v = Value::new(vec![b'x'; PREVIEW_LIMIT + 1], PREVIEW_LIMIT);
        for i in 1..48 {
            v.accept(Part::decode(i * PREVIEW_LIMIT, b"sample"));
        }
        assert_eq!(v.previous.len(), 32);
        while let Some(&offset) = v.previous.back() {
            v.accept(Part::decode(offset, b"earlier"));
        }
        assert!(v.first_only());
        v.accept(Part::decode(0, b"home"));
        assert!(!v.first_only());
    }
    #[test]
    fn loopback_segments_keep_offsets_and_reject_missing_tail() -> Test {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let mut p = Profile::new("redis");
            p.name = "fixture".into();
            p.host = "127.0.0.1".into();
            p.port = listener.local_addr()?.port();
            p.tls = false;
            p.protect = true;
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await?;
                respond(&mut stream, "TYPE key;TTL key", "+string\r\n:90\r\n").await?;
                let first = format!("$4097\r\n{}é\r\n", "x".repeat(4095));
                for (req, res) in [
                    ("GETRANGE key 0 4096", first.as_str()),
                    ("GETRANGE key 4095 8191", "$5\r\né中\r\n"),
                    ("GETRANGE key 0 4096", first.as_str()),
                    ("GETRANGE key 4095 8191", "$0\r\n\r\n"),
                ] {
                    respond(&mut stream, req, res).await?;
                }
                Ok::<_, std::io::Error>(())
            });
            let Report::Key(mut k) = run(&p, "", false, "key".into()).await? else {
                return Err("snapshot".into());
            };
            let ctx = egui::Context::default();
            for (forward, expected, start) in
                [(true, true, 4095), (false, true, 0), (true, false, 0)]
            {
                let mut other = p.clone();
                other.name = "other".into();
                k.turn_string(&other, forward, &rt, &ctx);
                assert!(!k.loading());
                k.turn_string(&p, forward, &rt, &ctx);
                k.turn_string(&p, forward, &rt, &ctx);
                assert!(k.loading() && k.connection.is_none());
                let ok = tokio::time::timeout(std::time::Duration::from_secs(2), async {
                    loop {
                        if let Some(ok) = k.poll_string() {
                            break ok;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await?;
                assert_eq!(ok, expected);
                let v = k.string.as_ref().ok_or("missing")?;
                assert_eq!(v.part.start, start);
                if start > 0 {
                    assert_eq!(v.part.display, "é中");
                }
                assert!(v.full.is_none());
                assert_eq!(v.error.is_none(), expected);
            }
            server.await??;
            Ok(())
        })
    }
}
