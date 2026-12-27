//! Draft rows live outside the page and never become pagination keys.
use super::super::manage::{Field, transfer};
use super::*;
use std::collections::BTreeMap;
type Record = BTreeMap<String, Option<String>>;
pub(super) struct Inserts {
    pub table: Table,
    pub(super) rows: Vec<Record>,
}
impl Inserts {
    pub fn take(v: &Preview, e: &Editor, changes: &mut Changes) -> Result<Option<Self>> {
        let first = v.rows.len();
        let mut rows = vec![Record::new(); e.added];
        for ((r, c), value) in changes.split_off(&(first, 0)) {
            let field = v.columns.get(c).ok_or(CONFLICT)?;
            rows.get_mut(r - first)
                .ok_or(CONFLICT)?
                .insert(field.0.clone(), value);
        }
        let mut i = first;
        rows.retain(|_| {
            i += 1;
            !e.removed.contains(&(i - 1))
        });
        Ok((!rows.is_empty()).then(|| Self {
            table: v.table.clone(),
            rows,
        }))
    }
    pub fn checked(
        &self,
        t: &Table,
        meta: Vec<ColumnMeta>,
        pg: bool,
        expected: &[(String, String)],
    ) -> Result<Vec<Field>> {
        // Verify the locked column scales before submitting any batch.
        for field in &meta {
            if let Some(raw) = field.9.as_deref() {
                let signed;
                let scale = if pg && field.1 == "numeric" {
                    signed = transfer::precision::pg_scale(raw.parse().map_err(|_| INVALID)?)
                        .to_string();
                    signed.as_str()
                } else {
                    raw
                };
                for row in &self.rows {
                    if let Some(Some(value)) = row.get(&field.0) {
                        transfer::precision::check_dm(&field.1, scale, value)?;
                    }
                }
            }
        }
        let (_, fresh) = plan(t, metadata_parts(meta).0, pg)?;
        if &self.table != t || fresh.wide || fresh.columns != expected {
            return Err(CONFLICT);
        }
        // Reuse the import binder with the scalar allowlist from the locked table.
        Ok(fresh
            .columns
            .into_iter()
            .zip(fresh.excluded)
            .filter(|(_, skip)| !skip)
            .map(|((name, ty), _)| Field {
                name,
                ty,
                nullable: true,
                generated: false,
            })
            .collect())
    }
    pub fn statements<'a>(
        &'a self,
        fields: &'a [Field],
        pg: bool,
    ) -> impl Iterator<Item = Result<(String, Vec<Option<String>>, u64)>> + 'a {
        // Only coalesce adjacent rows with identical explicit columns. Omitted
        // columns retain server defaults, including identity and timestamps.
        self.rows
            .chunk_by(|a, b| a.keys().eq(b.keys()))
            .flat_map(move |group| {
                let n = group[0].len();
                let size = 4096usize.checked_div(n).unwrap_or(1).clamp(1, 32);
                group.chunks(size).map(move |rows| {
                    let (sql, args) = transfer::insert(&self.table, fields, rows.to_vec(), pg)?;
                    Ok((sql, args, rows.len() as u64))
                })
            })
    }
}
impl Browser {
    pub fn append_row(&mut self, p: &Profile) -> Result<()> {
        self.writable(p)?;
        let v = self.preview.as_ref().ok_or(INVALID)?;
        let row = v.rows.len() + self.editor.as_ref().map_or(0, |e| e.added);
        let col = (0..v.columns.len())
            .filter(|&c| !v.excluded[c])
            .min_by_key(|c| v.pk.contains(c))
            .ok_or(UNSUPPORTED)?;
        self.stage(row, col, None, true)?;
        self.actions.select(row, egui::Modifiers::NONE);
        Ok(())
    }
}
