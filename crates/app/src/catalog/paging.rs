//! Keyset navigation over visible, lossless primary key columns.
use super::{FAIL, Preview, Result, ident};
pub(crate) const SIZES: [usize; 3] = [300, 500, 1000];
pub(crate) const DEFAULT: usize = 300;
// Text identifiers must stay text. A numeric cast can collapse distinct keys
// such as "001" and "1" and defeat an indexed comparison.
pub(super) fn text_key(ty: &str) -> bool {
    matches!(
        ty,
        "varchar" | "text" | "char" | "bpchar" | "varchar2" | "nvarchar" | "nvarchar2" | "nchar"
    )
}

pub(super) fn key_param(ty: &str) -> &'static str {
    if text_key(ty) {
        "?"
    } else {
        "CAST(? AS DECIMAL(20,0))"
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Order {
    pub column: usize,
    pub descending: bool,
    field: (String, String),
}
impl Order {
    pub fn cycle(v: &Preview, column: usize) -> Option<Self> {
        let current = v.order.as_ref().filter(|o| o.column == column);
        if current.is_some_and(|o| o.descending) {
            return None;
        }
        Self::by(v, column, Some(current.is_some()))
    }
    pub fn by(v: &Preview, column: usize, direction: Option<bool>) -> Option<Self> {
        Some(Self {
            column,
            descending: direction?,
            field: v.columns.get(column)?.clone(),
        })
    }
}

#[derive(Clone, Default)]
pub(super) struct Window {
    pub size: usize,
    pub index: usize,
    pub edge: Option<Edge>,
    seek: Option<Seek>,
    order: Option<Order>,
}
#[derive(Clone)]
struct Seek {
    skip: usize,
    // Reverse ranges end at a known row. A partial final page must not
    // include rows from the preceding one.
    backwards: bool,
    take: usize,
    more: bool,
}

#[derive(Clone)]
pub(super) struct Edge {
    keys: Vec<usize>,
    values: Vec<String>,
    boundary: Option<String>,
    pub reverse: bool,
    columns: Vec<(String, String)>,
}
impl Edge {
    pub fn params(&self, pg: bool) -> impl Iterator<Item = &str> {
        let extra = self.boundary.as_deref().into_iter();
        let keys = self.values.iter().enumerate().flat_map(move |(i, _)| {
            let start = if pg { i } else { 0 };
            self.values[start..=i].iter().map(String::as_str)
        });
        // PostgreSQL references the same numbered parameter twice. MySQL
        // consumes both positional markers before the primary-key predicate.
        let before = extra
            .clone()
            .chain(extra.clone())
            .take(if pg { 0 } else { 2 });
        before.chain(keys).chain(extra.take(usize::from(pg)))
    }
}
pub(crate) const MAX_INDEX: usize = u32::MAX as usize - 1;
impl Window {
    pub fn ordered(size: usize, order: Option<Order>) -> Self {
        Self {
            order,
            ..Self::first(size)
        }
    }
    pub fn first(size: usize) -> Self {
        Self {
            size,
            ..Self::default()
        }
    }
    pub fn from_page(page: &Preview, reverse: bool) -> Option<Self> {
        if reverse && page.index == 0 || !reverse && !page.more {
            return None;
        }
        // Offset navigation is independent of whether this row can safely be
        // updated. It also handles a truncated sort key or a jump past EOF.
        let offset = || {
            let mut w = Self::ordered(page.size, page.order.clone());
            w.index = if reverse {
                page.index.checked_sub(1)?
            } else {
                page.index.checked_add(1)?
            };
            Some(w)
        };
        if page.pk.is_empty() || (reverse && page.rows.is_empty()) {
            return offset();
        }
        let row = if reverse {
            page.rows.first()
        } else {
            page.rows.last()
        }?;
        let mut values = Vec::with_capacity(page.pk.len());
        for &column in &page.pk {
            let value = row.get(column)?;
            let ty = page.columns.get(column)?.1.as_str();
            if text_key(ty) {
                if value.chars().nth(256).is_some() {
                    return offset();
                }
            } else if ty == "uuid" {
                if value.len() != 36
                    || !value.bytes().enumerate().all(|(i, b)| {
                        if matches!(i, 8 | 13 | 18 | 23) {
                            b == b'-'
                        } else {
                            b.is_ascii_hexdigit()
                        }
                    })
                {
                    return None;
                }
            } else if value.len() > 20
                || (value.parse::<i64>().is_err() && value.parse::<u64>().is_err())
            {
                return None;
            }
            values.push(value.clone());
        }
        let mut boundary = None;
        if let Some(order) = &page.order
            && page.pk.as_slice() != [order.column]
        {
            let i = if reverse { 0 } else { page.rows.len() - 1 };
            if !*page.nulls.get(i)?.get(order.column)? {
                let text = row.get(order.column)?;
                if text.chars().nth(256).is_some() {
                    return offset();
                }
                boundary = Some(text.clone());
            }
        }
        Some(Self {
            seek: None,
            order: page.order.clone(),
            size: page.size,
            index: if reverse {
                page.index.checked_sub(1)?
            } else {
                page.index.checked_add(1)?
            },
            edge: Some(Edge {
                keys: page.pk.clone(),
                boundary,
                values,
                reverse,
                columns: page.columns.clone(),
            }),
        })
    }
    pub fn jump(
        v: &Preview,
        index: usize,
        bounds: Option<&[Option<Window>; 2]>,
        positions: Option<&super::counts::Positions>,
    ) -> Self {
        let start = index * v.size;
        let finish = start.saturating_add(v.size);
        let mut w = Self::ordered(v.size, v.order.clone());
        w.index = index;
        let mut best = start;
        let reverse = index < v.index;
        let near = match bounds {
            Some(edges) => edges[usize::from(reverse)].clone(),
            None => Self::from_page(v, reverse),
        };
        if let Some(mut near) = near.filter(|w| w.edge.is_some()) {
            let skip = index.abs_diff(v.index).saturating_sub(1) * v.size;
            if skip == 0 {
                return near;
            }
            if skip < best {
                best = skip;
                near.index = index;
                near.seek = Some(Seek {
                    skip,
                    backwards: reverse,
                    take: v.size,
                    more: true,
                });
                w = near;
            }
        }
        // Reverse scans only make sense with a stable tiebreaker.
        if v.pk.is_empty() {
            return w;
        }
        let Some(p) = positions else { return w };
        let Ok(rows) = usize::try_from(p.rows) else {
            return w;
        };
        if start >= rows {
            return w;
        }
        let end = finish.min(rows);
        if rows - end < best {
            best = rows - end;
            w.edge = None;
            w.seek = Some(Seek {
                skip: best,
                backwards: true,
                take: end - start,
                more: end < rows,
            });
        }
        // Only a snapshot of exactly the same single primary key permits a
        // rank lookup. Gaps, negative keys and UUIDs need no interpolation.
        let [col] = v.pk.as_slice() else { return w };
        if v.columns.get(*col) != p.key.as_ref()
            || v.order.as_ref().is_some_and(|o| o.column != *col)
        {
            return w;
        }
        let desc = v.order.as_ref().is_some_and(|o| o.descending);
        let mut closest = None;
        for (pos, key) in &p.marks {
            let rank = if desc {
                rows - *pos as usize + 1
            } else {
                *pos as usize
            };
            let (backwards, skip) = if rank <= start {
                (false, start - rank)
            } else if rank > end {
                (true, rank - end - 1)
            } else {
                continue;
            };
            if skip >= best {
                continue;
            }
            best = skip;
            closest = Some((key, backwards, skip));
            if best == 0 {
                break;
            }
        }
        if let Some((key, backwards, skip)) = closest {
            w.edge = Some(Edge {
                keys: v.pk.clone(),
                values: vec![key.clone()],
                reverse: backwards,
                boundary: None,
                columns: v.columns.clone(),
            });
            w.seek = Some(Seek {
                skip,
                backwards,
                take: end - start,
                more: end < rows,
            });
        }
        w
    }
    pub fn reverse(&self) -> bool {
        self.seek.as_ref().map_or_else(
            || self.edge.as_ref().is_some_and(|e| e.reverse),
            |s| s.backwards,
        )
    }
    pub fn sql(
        &self,
        sql: &mut String,
        data: &mut Preview,
        keys: &[String],
        pg: bool,
    ) -> Result<()> {
        self.dialect_sql(sql, data, keys, pg, false)
    }
    pub fn dialect_sql(
        &self,
        sql: &mut String,
        data: &mut Preview,
        keys: &[String],
        pg: bool,
        dm: bool,
    ) -> Result<()> {
        if !(1..=1000).contains(&self.size) {
            return Err(FAIL);
        }
        let sizes = super::page_sizes(data.columns.len());
        data.size = if self.size > sizes[2] {
            sizes[2]
        } else {
            self.size
        };
        data.index = self.index;
        data.pk = keys
            .iter()
            .map(|key| {
                data.columns.iter().enumerate().position(|(i, (name, ty))| {
                    name == key
                        && !data.excluded[i]
                        && if dm && text_key(ty) {
                            true
                        } else if pg {
                            matches!(
                                ty.as_str(),
                                "int2" | "int4" | "int8" | "uuid" | "varchar" | "text" | "bpchar"
                            )
                        } else {
                            matches!(
                                ty.as_str(),
                                "int"
                                    | "integer"
                                    | "bigint"
                                    | "tinyint"
                                    | "smallint"
                                    | "mediumint"
                                    | "varchar"
                                    | "char"
                            )
                        }
                })
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        if let Some(edge) = &self.edge
            && (data.pk != edge.keys || edge.columns != data.columns)
        {
            return Err(FAIL);
        }
        let descending = self.reverse() ^ self.order.as_ref().is_some_and(|o| o.descending);
        let dir = if descending { "DESC" } else { "ASC" };
        let mut sort = None;
        if let Some(order) = &self.order {
            if data.columns.get(order.column) != Some(&order.field) || data.excluded[order.column] {
                return Err(FAIL);
            }
            // A primary key is already unique and non-null. Extra null
            // ordering and a redundant tie-break disqualify index scans.
            if data.pk.as_slice() != [order.column] {
                sort = Some(ident(&order.field.0, pg || dm)?);
            }
            data.order = Some(order.clone());
        }
        let mut ordering = Vec::new();
        if let Some(col) = &sort {
            let nulls = match (pg || dm, descending) {
                (true, true) => " NULLS LAST",
                (true, false) => " NULLS FIRST",
                _ => "",
            };
            ordering.push(format!("{col} {dir}{nulls}"));
        }
        let mut skip = if let Some(s) = &self.seek {
            s.skip
        } else if self.edge.is_some() {
            0
        } else {
            self.index.checked_mul(data.size).ok_or(FAIL)?
        };
        if !data.pk.is_empty() {
            let predicate_start = sql.len();
            let ids = keys
                .iter()
                .map(|k| ident(k, pg || dm))
                .collect::<Result<Vec<_>>>()?;
            if let Some(edge) = &self.edge {
                let cmp = if descending { "<" } else { ">" };
                let mut keys = String::new();
                if pg {
                    let markers = data
                        .pk
                        .iter()
                        .enumerate()
                        .map(|(n, &i)| format!("(${}::text)::{}", n + 1, data.columns[i].1))
                        .collect::<Vec<_>>();
                    keys.push_str(&format!(
                        "({}) {cmp} ({})",
                        ids.join(", "),
                        markers.join(", ")
                    ));
                } else {
                    // MySQL can use all index parts for explicit range branches.
                    let mut prefix = String::new();
                    let mut ranges = Vec::with_capacity(ids.len());
                    for (id, &i) in ids.iter().zip(&data.pk) {
                        let marker = key_param(&data.columns[i].1);
                        ranges.push(format!("({prefix}{id} {cmp} {marker})"));
                        prefix.push_str(&format!("{id} = {marker} AND "));
                    }
                    keys.push_str(&ranges.join(" OR "));
                }
                sql.push_str(" WHERE ");
                if let (Some(col), Some(order)) = (&sort, &self.order) {
                    let clause = if edge.boundary.is_some() {
                        let marker = if pg {
                            format!(
                                "(${}::text)::{}",
                                data.pk.len() + 1,
                                super::types::filter_cast(&order.field.1)?
                            )
                        } else {
                            match order.field.1.as_str() {
                                "tinyint" | "smallint" | "mediumint" | "int" | "bigint"
                                | "year" => "CAST(? AS DECIMAL(20,0))".into(),
                                _ => "?".into(),
                            }
                        };
                        let null = if descending {
                            format!(" OR {col} IS NULL")
                        } else {
                            String::new()
                        };
                        format!("{col} {cmp} {marker}{null} OR ({col} = {marker} AND ({keys}))")
                    } else if descending {
                        format!("{col} IS NULL AND ({keys})")
                    } else {
                        format!("{col} IS NOT NULL OR ({col} IS NULL AND ({keys}))")
                    };
                    sql.push_str(&clause);
                } else {
                    sql.push_str(&keys);
                }
            }
            // For long jumps, find just one index key first. Only project
            // and fetch wide rows in the outer, page-sized range scan.
            if skip >= 2048
                && !dm
                && sort.is_none()
                && data.table.base
                && let [id] = ids.as_slice()
            {
                let predicate = sql.split_off(predicate_start);
                let source = format!(
                    "{}{}.{}",
                    if pg { "ONLY " } else { "" },
                    ident(&data.table.schema, pg)?,
                    ident(&data.table.name, pg)?
                );
                let op = if descending { "<=" } else { ">=" };
                sql.push_str(&format!(" WHERE {id} {op} (SELECT src.{id} FROM {source} AS src{predicate} ORDER BY src.{id} {dir} LIMIT 1 OFFSET {skip})"));
                skip = 0;
            }
            for id in ids {
                if Some(&id) != sort.as_ref() {
                    ordering.push(format!("{id} {dir}"));
                }
            }
        }
        if data.pk.is_empty() {
            // Use the native key for ordering even when its type cannot be
            // round-tripped through a cell. Never invent a writable identity.
            for key in keys {
                let id = ident(key, pg || dm)?;
                if Some(&id) != sort.as_ref() {
                    ordering.push(format!("{id} {dir}"));
                }
            }
            if keys.is_empty() && pg && data.table.base {
                ordering.push(format!("ctid {dir}"));
            }
        }
        if !ordering.is_empty() {
            sql.push_str(&format!(" ORDER BY {}", ordering.join(", ")));
        }
        let take = self
            .seek
            .as_ref()
            .filter(|s| s.backwards)
            .map_or(data.size + 1, |s| s.take);
        sql.push_str(&format!(" LIMIT {take}"));
        if self.index > MAX_INDEX || (self.index != 0 && data.table.base && self.size != data.size)
        {
            return Err(FAIL);
        }
        if skip > 0 {
            sql.push_str(&format!(" OFFSET {skip}"));
        }
        Ok(())
    }
    pub fn finish(&self, data: &mut Preview) -> Result<()> {
        if data.rows.is_empty() {
            data.more = false;
        } else if self.reverse() {
            data.rows.reverse();
            data.nulls.reverse();
            data.more = self.seek.as_ref().is_none_or(|s| s.more);
        }
        Ok(())
    }
}

#[test]
fn page_turn_accepts_eof_and_reverses_nulls_with_values() -> Result<()> {
    for (pg, dm, ty) in [
        (true, false, "int4"),
        (false, false, "int"),
        (false, true, "integer"),
    ] {
        let mut data = Preview::fixture();
        data.columns[0].1 = ty.into();
        data.index = 1;
        data.more = true;
        for reverse in [false, true] {
            let window = Window::from_page(&data, reverse).ok_or(FAIL)?;
            let mut page = Preview::fixture();
            page.columns[0].1 = ty.into();
            window.dialect_sql(&mut String::new(), &mut page, &["field_0".into()], pg, dm)?;
            page.rows.clear();
            page.nulls.clear();
            Window::first(100).finish(&mut page)?;
            window.finish(&mut page)?;
            assert!(page.rows.is_empty() && !page.more);
            if !reverse {
                let back = Window::from_page(&page, true).ok_or(FAIL)?;
                assert_eq!(back.index, 1);
                assert!(back.edge.is_none());
            }
            page.rows.extend_from_slice(&data.rows[..2]);
            page.nulls.extend_from_slice(&data.nulls[..2]);
            page.nulls[0][1] = true;
            page.rows[0][1] = "NULL".into();
            window.finish(&mut page)?;
            let i = usize::from(reverse);
            assert_eq!(page.rows[i][1], "NULL");
            assert!(page.nulls[i][1] && !page.nulls[1 - i][1]);
            assert_eq!(page.more, reverse);
        }
    }
    Ok(())
}

#[test]
fn sparse_rank_seeks_and_partial_tail_use_bounded_ranges() -> Result<()> {
    use super::counts::Positions;
    let mut data = Preview::fixture();
    data.more = true;
    let mut p = Positions {
        rows: 2_000_017,
        key: Some(data.columns[0].clone()),
        marks: vec![(1_000_000, "4000003".into())],
    };
    for (index, back, skip) in [(9950, true, 4899), (10050, false, 5000), (20000, true, 0)] {
        let w = Window::jump(&data, index, None, Some(&p));
        let mut page = Preview::fixture();
        let mut sql = String::new();
        w.sql(&mut sql, &mut page, &["field_0".into()], true)?;
        assert_eq!(w.reverse(), back);
        if skip != 0 {
            assert!(sql.contains(&format!("LIMIT 1 OFFSET {skip})")));
            assert!(!sql.contains("4000003"));
        } else {
            assert!(sql.ends_with("DESC LIMIT 17"));
            page.rows.truncate(17);
            page.nulls.truncate(17);
            w.finish(&mut page)?;
            assert!(!page.more);
        }
    }
    p.key = Some(("not_the_key".into(), "int4".into()));
    let w = Window::jump(&data, 10050, None, Some(&p));
    assert!(w.edge.is_none());
    Ok(())
}

#[test]
fn text_keys_remain_bound_as_text_and_keyless_rows_can_turn() -> Result<()> {
    for (pg, dm, ty) in [
        (true, false, "varchar"),
        (false, false, "char"),
        (false, true, "varchar2"),
    ] {
        let mut data = Preview::fixture();
        data.columns[0].1 = ty.into();
        data.rows[99][0] = "0001'".into();
        data.more = true;
        let keys = ["field_0".into()];
        let mut sql = String::new();
        Window::first(100).dialect_sql(&mut sql, &mut data, &keys, pg, dm)?;
        assert!(data.has_row_key(99));
        let next = Window::from_page(&data, false).ok_or(FAIL)?;
        let mut page = Preview::fixture();
        page.columns.clone_from(&data.columns);
        sql.clear();
        next.dialect_sql(&mut sql, &mut page, &keys, pg, dm)?;
        assert!(!sql.contains("DECIMAL") && !sql.contains("0001") && !sql.contains("OFFSET"));
        assert_eq!(
            next.edge
                .as_ref()
                .ok_or(FAIL)?
                .params(pg)
                .collect::<Vec<_>>(),
            ["0001'"]
        );
        data.rows[99][0] = "文".repeat(257);
        assert!(!data.has_row_key(99));
        assert!(Window::from_page(&data, false).ok_or(FAIL)?.edge.is_none());
        data.pk.clear();
        let w = Window::from_page(&data, false).ok_or(FAIL)?;
        sql.clear();
        w.dialect_sql(&mut sql, &mut page, &[], pg, dm)?;
        assert!(page.pk.is_empty() && sql.ends_with("LIMIT 101 OFFSET 100"));
        assert_eq!(Window::from_page(&page, true).ok_or(FAIL)?.index, 0);
        assert!(
            !Window::jump(
                &data,
                447,
                None,
                Some(&super::counts::Positions {
                    rows: 44701,
                    ..Default::default()
                })
            )
            .reverse()
        );
    }
    Ok(())
}
