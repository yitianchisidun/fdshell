//! Compare a bounded in-memory draft against a newly verified read-only snapshot.
use super::*;
use crate::{files::picker, task::Task};
use std::ops::Range;
use tokio::runtime::Runtime;

const TOO_LARGE: &str = "仅支持比较 1 MiB、32768 行以内的完整文本。";
const UNAVAILABLE: &str = "无法读取可比较的远端版本，草稿已保留。";
const EXPORT_FAILED: &str = "另存失败，请选择新的本地文件。";
const MAX: usize = super::super::preview::INLINE_BYTES;

#[derive(Default)]
pub(crate) struct Review {
    pub reason: Option<&'static str>,
    pub loading: Option<Task<Comparison>>,
    pub view: Option<Comparison>,
    pub export: Option<Task<bool>>,
}

pub(crate) struct Comparison {
    source: Source,
    remote: String,
    crlf: bool,
    left: Vec<Range<usize>>,
    right: Vec<Range<usize>>,
    pub rows: Vec<(Option<usize>, Option<usize>, bool)>,
    pub changes: Vec<Range<usize>>,
    pub current: usize,
    pub jump: bool,
}

fn lines(text: &str) -> Result<Vec<Range<usize>>> {
    let mut offset = 0;
    let mut out = Vec::new();
    for line in text.split_inclusive('\n') {
        if out.len() == 32768 {
            return Err(TOO_LARGE);
        }
        out.push(offset..offset + line.len());
        offset += line.len();
    }
    Ok(out)
}

// Trim equal runs first. Limit the alignment table to 2 MiB. Beyond that,
// keep the entire differing middle as a single block rather than omit lines.
fn anchors(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let end = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let mut matched: Vec<_> = (0..start).map(|i| (i, i)).collect();
    let (n, m) = (a.len() - start - end, b.len() - start - end);
    if n > 0 && m > 0 && (n + 1) * (m + 1) <= 1_048_576 {
        let stride = m + 1;
        let mut lens = vec![0u16; (n + 1) * stride];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                let ix = i * stride + j;
                lens[ix] = if a[start + i] == b[start + j] {
                    1 + lens[ix + stride + 1]
                } else {
                    lens[ix + 1].max(lens[ix + stride])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            let ix = i * stride + j;
            if a[start + i] == b[start + j] {
                matched.push((start + i, start + j));
                i += 1;
                j += 1;
            } else if lens[ix + 1] > lens[ix + stride] {
                j += 1;
            } else {
                i += 1;
            }
        }
    }
    matched.extend((0..=end).map(|i| (a.len() - end + i, b.len() - end + i)));
    matched
}
impl Comparison {
    #[cfg(test)]
    pub(crate) fn source_copy(&self) -> Source {
        self.source.clone()
    }
    pub(crate) fn new(source: Source, draft: &str, bytes: &str) -> Result<Self> {
        if draft.len() > MAX || bytes.len() > MAX {
            return Err(TOO_LARGE);
        }
        let remote = bytes.replace("\r\n", "\n");
        let crlf = remote != bytes;
        if crlf && remote.replace('\n', "\r\n") != bytes {
            return Err(INVALID);
        }
        validate(&remote)?;
        let left = lines(draft)?;
        let right = lines(&remote)?;
        let mut changes = Vec::new();
        let mut rows = Vec::new();
        let (mut x, mut y) = (0, 0);
        for (i, j) in anchors(
            &draft.split_inclusive('\n').collect::<Vec<_>>(),
            &remote.split_inclusive('\n').collect::<Vec<_>>(),
        ) {
            if i > x || j > y {
                let first = rows.len();
                for k in 0..(i - x).max(j - y) {
                    rows.push((
                        (x + k < i).then_some(x + k),
                        (y + k < j).then_some(y + k),
                        true,
                    ));
                }
                changes.push(first..rows.len());
            }
            if i < left.len() {
                rows.push((Some(i), Some(j), false));
            }
            (x, y) = (i + 1, j + 1);
        }
        Ok(Self {
            source,
            remote,
            crlf,
            left,
            right,
            rows,
            changes,
            current: 0,
            jump: true,
        })
    }
    pub fn line<'a>(&'a self, draft: &'a str, local: bool, i: usize) -> &'a str {
        if local {
            &draft[self.left[i].clone()]
        } else {
            &self.remote[self.right[i].clone()]
        }
    }
    pub fn block(&self, draft: &str, local: bool) -> String {
        let Some(range) = self.changes.get(self.current) else {
            return String::new();
        };
        self.rows[range.clone()]
            .iter()
            .filter_map(|&(a, b, _)| if local { a } else { b })
            .map(|i| self.line(draft, local, i))
            .collect()
    }
    pub fn endings(&self) -> &'static str {
        if self.crlf { "CRLF" } else { "LF" }
    }
}

impl Channel {
    pub(super) async fn read_revision(&mut self, s: &Source) -> Result<(Source, String)> {
        let entry = self.properties(7, s.path.as_bytes(), &s.entry.name).await?;
        if !eligible(&entry) || entry.owner != s.entry.owner || entry.mode != s.entry.mode {
            return Err(UNAVAILABLE);
        }
        let mut now = Source::new(&s.parent, &entry)?;
        if now.path != s.path {
            return Err(UNAVAILABLE);
        }
        if now.size > MAX as u64 {
            return Err(TOO_LARGE);
        }
        now.continuous = true;
        let (_, bytes) = now
            .read_at(self, 0, super::super::preview::Access::View)
            .await?;
        self.verify(7, now.path.as_bytes(), &now.entry).await?;
        Ok((now, bytes))
    }
}
impl Draft {
    pub fn compare(
        &mut self,
        rt: &Runtime,
        ctx: &egui::Context,
        p: &Profile,
        s: &Source,
        browser: &super::super::Browser,
    ) {
        if self.saving()
            || self.wide.is_some()
            || s.pages() != 1
            || self.text.len() > MAX
            || s.size > MAX as u64
        {
            self.notice = Some(Err(TOO_LARGE));
            return;
        }
        let lease = browser.checkout(p, s);
        let profile = p.clone();
        let source = s.clone();
        let draft = self.text.clone();
        self.review.get_or_insert_with(Default::default).loading =
            Some(Task::start(rt, ctx, UNAVAILABLE, async move {
                let (now, bytes) = tokio::time::timeout(Duration::from_secs(15), async {
                    let (mut c, back) = Checkout::acquire(lease, profile)
                        .await
                        .map_err(connection_error)?;
                    let result = c.read_revision(&source).await?;
                    if let Some(back) = back {
                        let _ = back.send(c);
                    }
                    Ok::<_, &'static str>(result)
                })
                .await
                .map_err(|_| UNAVAILABLE)??;
                tokio::task::spawn_blocking(move || Comparison::new(now, &draft, &bytes))
                    .await
                    .map_err(|_| UNAVAILABLE)?
            }));
    }
    pub fn comparing(&self) -> bool {
        self.review
            .as_ref()
            .is_some_and(|r| r.view.is_some() || r.loading.is_some())
    }
    pub fn adopt(&mut self, source: &mut Source, page: &mut Option<Result<Page>>) {
        let Some(v) = self.review.take().and_then(|r| r.view) else {
            return;
        };
        *source = v.source;
        self.original = v.remote;
        self.crlf = v.crlf;
        *page = Some(Ok(Page::new(self.encode(&self.original))));
        self.save_again = false;
    }
    pub fn export_draft(&mut self, rt: &Runtime, ctx: &egui::Context) -> Result<()> {
        if self.wide.is_some() {
            return Err(TOO_LARGE);
        }
        let selection = picker::Pick::SaveAs.open(ctx.clone())?;
        let bytes = self.encode(&self.text);
        self.review.get_or_insert_with(Default::default).export =
            Some(Task::start(rt, ctx, EXPORT_FAILED, async move {
                let Some(path) = selection
                    .await
                    .map_err(|_| EXPORT_FAILED)?
                    .and_then(|v| v.into_iter().next())
                else {
                    return Ok(false);
                };
                tokio::task::spawn_blocking(move || {
                    super::super::receive::save_draft(&path, bytes.as_bytes())?;
                    Ok(true)
                })
                .await
                .map_err(|_| EXPORT_FAILED)?
            }));
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn sample(draft: &str, remote: &str) -> Result<Comparison> {
    let src = Source::new(
        "/srv",
        &Entry {
            name: "server.conf".into(),
            directory: false,
            size: Some(remote.len() as u64),
            link_dir: None,
            mode: Some(0o100600),
            owner: Some((1000, 1000)),
            modified: Some(1),
        },
    )?;
    Comparison::new(src, draft, remote)
}
#[test]
fn compare_preserves_line_endings_and_copies_only_one_block() -> Result<()> {
    let draft = "A\nold\nB\nC\n";
    let mut diff = sample(draft, "A\r\nnew\r\nnew\r\nB\r\nC")?;
    assert_eq!(diff.changes, vec![1..3, 4..5]);
    assert_eq!(diff.block(draft, true), "old\n");
    assert_eq!(diff.block(draft, false), "new\nnew\n");
    diff.current = 1;
    assert_eq!(diff.block(draft, false), "C");
    assert_eq!(diff.endings(), "CRLF");
    assert!(sample("A\n", "A\r\n")?.changes.is_empty());
    assert!(sample("A\n", "A\r\nB\n").is_err());
    assert!(sample("", &"\n".repeat(32769)).is_err());
    assert!(sample("", "x\0").is_err());
    assert_eq!(
        sample(&"A\n".repeat(3000), &"B\n".repeat(3000))?.rows.len(),
        3000
    );
    assert_eq!(sample("a\n", "")?.block("a\n", false), "");
    Ok(())
}
