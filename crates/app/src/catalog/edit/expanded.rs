//! Fetch only a requested long value, using the original complete primary key.
use super::*;
pub const VALUE_LIMIT: usize = 1024 * 1024;
pub const TOO_BIG: &str = "单个字段编辑上限为 1 MiB。";
/// Manually typed but not applied. These values are never part of a SQL patch,
/// clipboard export or saved connection. Positions belong to one snapshot only.
pub(crate) struct FieldNote {
    pub text: String,
    pub null: bool,
    pub mode: usize,
    pub decoded: bool,
    pub source: Option<String>,
}
pub(crate) struct Scratch {
    pub revision: Instant,
    pub cells: std::collections::BTreeMap<(usize, usize), FieldNote>,
}
impl Default for Scratch {
    fn default() -> Self {
        Self {
            revision: Instant::now(),
            cells: Default::default(),
        }
    }
}
impl Browser {
    pub fn field_notes(&mut self, slot: u64, revision: Instant) -> Option<&mut Scratch> {
        let scratch = if self.slot() == Some(slot) {
            &mut self.scratch
        } else {
            &mut self.parked.get_mut(&slot)?.scratch
        };
        (scratch.revision == revision).then_some(scratch)
    }
}

pub(crate) struct Expanded {
    pub old: Option<String>,
    pub current: Option<String>,
    pub writable: bool,
    pub incomplete: bool,
}
impl Browser {
    pub fn expanded(
        &self,
        r: usize,
        c: usize,
        rt: &Runtime,
        ctx: &egui::Context,
    ) -> Result<crate::task::Task<Expanded>> {
        let v = self.preview.as_ref().ok_or(INVALID)?;
        let pos = (r, c);
        let original = self.editor.as_ref().and_then(|e| e.originals.get(&pos));
        let staged = self.editor.as_ref().and_then(|e| {
            if e.position() == pos {
                Some((!e.null).then(|| e.value.clone()))
            } else {
                e.other.get(&pos).cloned()
            }
        });
        if r >= v.rows.len()
            && r - v.rows.len() < self.editor.as_ref().map_or(0, |e| e.added)
            && v.excluded.get(c) == Some(&false)
        {
            let writable = !self.target.protect;
            return Ok(crate::task::Task::start(rt, ctx, CLOSED, async move {
                Ok(Expanded {
                    old: None,
                    current: staged.flatten(),
                    writable,
                    incomplete: false,
                })
            }));
        }
        let value = v.rows.get(r).and_then(|row| row.get(c)).ok_or(INVALID)?;
        let old = original
            .cloned()
            .unwrap_or_else(|| (!v.nulls[r][c]).then(|| value.clone()));
        let current = staged.unwrap_or_else(|| old.clone());
        let excluded = v.excluded[c];
        let has_key = v.has_row_key(r);
        let writable = !self.target.protect && has_key && !excluded;
        let partial = original.is_none() && old.as_ref().is_some_and(|s| s.chars().count() > 256);
        let p = self.authenticated().clone();
        let mut sql = None;
        if has_key && (partial || excluded) {
            let dm = p.driver == "dm";
            let pg = p.driver == "postgres";
            let patch = Patch::new(v, r, v.pk[0])?;
            let name = ident(&v.columns[c].0, pg || dm)?;
            let expression = if dm {
                name
            } else if pg {
                format!("{name}::pg_catalog.text")
            } else {
                crate::catalog::types::mysql_text(&name, &v.columns[c].1)
            };
            let filter = patch
                .keys
                .iter()
                .enumerate()
                .map(|(i, (key, ty, _))| {
                    let id = ident(key, pg || dm)?;
                    Ok(if dm {
                        format!("{id}=?")
                    } else if pg {
                        format!("{id}=(${}::text)::{ty}", i + 1)
                    } else {
                        format!("{id}={}", crate::catalog::paging::key_param(ty))
                    })
                })
                .collect::<Result<Vec<_>>>()?
                .join(" AND ");
            let projection = if dm {
                crate::catalog::dm::projection(&expression, &v.columns[c].1, VALUE_LIMIT + 1)
            } else {
                format!("LEFT({expression},1048577)")
            };
            let query = format!(
                "SELECT {projection} FROM {}.{} WHERE {filter} LIMIT 1",
                ident(&v.table.schema, pg || dm)?,
                ident(&v.table.name, pg || dm)?
            );
            sql = Some((query, patch.keys));
        }
        Ok(crate::task::Task::start(rt, ctx, CLOSED, async move {
            let Some((query, keys)) = sql else {
                return Ok(Expanded {
                    old,
                    current,
                    writable,
                    incomplete: partial || excluded,
                });
            };
            tokio::time::timeout(TIME, async move {
                let pass = p.password()?;
                let mut link = crate::adapter::resume_catalog(&p, &pass).await?;
                macro_rules! read {
                    ($db:expr) => {{
                        let mut q = sqlx::query_scalar::<_, Option<String>>(AssertSqlSafe(query));
                        for (_, _, value) in keys {
                            q = q.bind(value);
                        }
                        q.fetch_one($db).await.map_err(|_| CONFLICT)?
                    }};
                }
                let current = match &mut link {
                    Link::Dm(c) => {
                        let args = keys
                            .iter()
                            .map(|(_, _, value)| value.as_str())
                            .collect::<Vec<_>>();
                        c.rows(&query, &args)
                            .await?
                            .into_iter()
                            .next()
                            .and_then(|row| row.into_iter().next())
                            .ok_or(CONFLICT)?
                    }
                    Link::My(c) => read!(c),
                    Link::Pg(c) => read!(c),
                };
                if current.as_ref().is_some_and(|s| s.len() > VALUE_LIMIT) {
                    return Err(TOO_BIG);
                }
                if partial && cell(current.clone()) != old.unwrap_or_default() {
                    return Err(CONFLICT);
                }
                Ok(Expanded {
                    old: current.clone(),
                    current,
                    writable,
                    incomplete: false,
                })
            })
            .await
            .map_err(|_| TIMEOUT)?
        }))
    }
}
