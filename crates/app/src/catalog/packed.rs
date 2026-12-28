//! In-memory snapshots only. Keep headers searchable without a heap allocation per small cell.
use super::Preview;

const NULL: u8 = 0x80;
const WIDE: u8 = 126;
const OWNED: u8 = 127;
const MOVE_AT: usize = 4096;

// Outgoing allocations live for one tab switch. No pool survives a close.
#[derive(Default)]
pub(crate) struct RowBuffers {
    rows: Vec<Vec<String>>,
    nulls: Vec<Vec<bool>>,
}

pub(crate) struct PackedRows {
    text: String,
    tags: Vec<u8>,
    wide: Vec<u16>,
    owned: Vec<String>,
    width: usize,
    has_nulls: bool,
}

impl PackedRows {
    pub(crate) fn pack(v: &mut Preview, reuse: &mut RowBuffers) -> Option<Self> {
        let width = v.rows.first()?.len();
        let cells = width.checked_mul(v.rows.len())?;
        // Below 64 cells the fixed snapshot cost dominates the saving.
        if cells < 64 || v.rows.iter().any(|r| r.len() != width) {
            return None;
        }
        // Preserve absent or irregular metadata in the preview verbatim.
        let has_nulls = v.nulls.len() == v.rows.len() && v.nulls.iter().all(|r| r.len() == width);
        let bytes = v
            .rows
            .iter()
            .flatten()
            .map(String::len)
            .filter(|&n| n < MOVE_AT)
            .sum();
        let mut text = String::with_capacity(bytes);
        let mut tags = Vec::with_capacity(cells);
        let mut wide = Vec::new();
        let mut owned = Vec::new();
        for (i, row) in v.rows.iter_mut().enumerate() {
            let flags = if has_nulls { &v.nulls[i][..] } else { &[] };
            for (j, value) in row.iter_mut().enumerate() {
                let len = value.len();
                let tag = if len >= MOVE_AT {
                    // Hand off large values without making a second copy at either end.
                    owned.push(std::mem::take(value));
                    OWNED
                } else {
                    text.push_str(value);
                    if len < usize::from(WIDE) {
                        len as u8
                    } else {
                        wide.push(len as u16);
                        WIDE
                    }
                };
                tags.push(if has_nulls && flags[j] {
                    tag | NULL
                } else {
                    tag
                });
            }
        }
        reuse.rows = std::mem::take(&mut v.rows);
        if has_nulls {
            reuse.nulls = std::mem::take(&mut v.nulls);
        }
        Some(Self {
            text,
            tags,
            wide,
            owned,
            width,
            has_nulls,
        })
    }

    pub(crate) fn restore(mut self, v: &mut Preview, reuse: RowBuffers) {
        let count = self.tags.len() / self.width;
        v.rows = grid(reuse.rows, count, self.width);
        if self.has_nulls {
            v.nulls = grid(reuse.nulls, count, self.width);
        }
        let mut wide = 0;
        let mut owned = 0;
        let mut offset = 0;
        for (i, tags) in self.tags.chunks_exact(self.width).enumerate() {
            let flags = if self.has_nulls {
                &mut v.nulls[i][..]
            } else {
                &mut []
            };
            for (j, (cell, &tag)) in v.rows[i].iter_mut().zip(tags).enumerate() {
                if self.has_nulls {
                    flags[j] = tag & NULL != 0;
                }
                let len = match tag & !NULL {
                    OWNED => {
                        *cell = std::mem::take(&mut self.owned[owned]);
                        owned += 1;
                        continue;
                    }
                    WIDE => {
                        let n = self.wide[wide];
                        wide += 1;
                        usize::from(n)
                    }
                    n => usize::from(n),
                };
                let value = &self.text[offset..offset + len];
                offset += len;
                if cell.capacity() > 1024 && cell.capacity() / 4 > len {
                    *cell = value.to_owned();
                } else {
                    value.clone_into(cell);
                }
            }
        }
    }
}
fn grid<T: Default + Clone>(rows: Vec<Vec<T>>, count: usize, width: usize) -> Vec<Vec<T>> {
    if rows.len() == count && rows.iter().all(|r| r.len() == width) {
        rows
    } else {
        vec![vec![T::default(); width]; count]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lengths_are_bytes_and_nulls_are_independent() -> Result<(), &'static str> {
        let mut v = Preview::fixture();
        for (i, n) in [
            0,
            1,
            125,
            126,
            127,
            128,
            255,
            256,
            MOVE_AT - 1,
            MOVE_AT,
            65536,
        ]
        .into_iter()
        .enumerate()
        {
            v.rows[0][i] = "x".repeat(n);
            v.rows[1][i] = "汉".repeat(n);
            v.nulls[0][i] = true;
        }
        v.rows[2][0].clear();
        v.rows[2][1] = "NULL".into();
        let large = v.rows[0][10].as_ptr();
        let expected = (v.rows.clone(), v.nulls.clone());
        let mut reuse = RowBuffers::default();
        let packed = PackedRows::pack(&mut v, &mut reuse).ok_or("fixture must pack")?;
        assert!(v.rows.is_empty() && v.nulls.is_empty());
        assert_eq!(packed.tags.len(), 2400);
        assert_eq!(packed.owned.len(), 5);
        assert_eq!(large, packed.owned[1].as_ptr());
        packed.restore(&mut v, reuse);
        assert_eq!(v.rows[0][10].as_ptr(), large);
        assert_eq!((v.rows, v.nulls), expected);
        Ok(())
    }
    #[test]
    fn missing_flags_do_not_inherit_other_tabs_nulls() -> Result<(), &'static str> {
        for flags in [vec![], vec![vec![true]], vec![vec![false; 23]; 100]] {
            let mut v = Preview::fixture();
            v.nulls = flags.clone();
            let packed =
                PackedRows::pack(&mut v, &mut RowBuffers::default()).ok_or("fixture must pack")?;
            let mut reuse = RowBuffers::default();
            let mut other = Preview::fixture();
            other.nulls[0][0] = true;
            PackedRows::pack(&mut other, &mut reuse).ok_or("fixture must pack")?;
            packed.restore(&mut v, reuse);
            assert_eq!(v.nulls, flags);
            assert_eq!(v.rows[0][0], "0");
        }
        Ok(())
    }
}
