//! Keyset navigation over visible, lossless primary key columns.
use super::{FAIL, Preview, Result, ident};
pub(crate) const SIZES: [usize; 3] = [300, 500, 1000];
pub(crate) const DEFAULT: usize = 300;
pub(crate) const SINGLE: &str = "缺少可用的分页主键，仅显示首批。";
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
    order: Option<Order>,
}
#[derive(Clone)]
pub(super) struct Edge {
    keys: Vec<usize>,
    values: Vec<String>,
    boundary: Option<String>,
    pg: bool,
    pub reverse: bool,
    columns: Vec<(String, String)>,
}
impl Edge {
    pub fn params(&self) -> impl Iterator<Item = &str> {
        let extra = self.boundary.as_deref().into_iter();
        let keys = self.values.iter().enumerate().flat_map(|(i, _)| {
            let start = if self.pg { i } else { 0 };
            self.values[start..=i].iter().map(String::as_str)
        });
        // PostgreSQL references the same numbered parameter twice. MySQL
        // consumes both positional markers before the primary-key predicate.
        let before = extra
            .clone()
            .chain(extra.clone())
            .take(if self.pg { 0 } else { 2 });
        before.chain(keys).chain(extra.take(usize::from(self.pg)))
    }
}
pub(crate) const MAX_INDEX: usize = u32::MAX as usize - 1;
pub(crate) const OUT_OF_RANGE: &str = "该页没有数据，请检查页码或刷新。";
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
        if page.pk.is_empty() {
            return None;
        }
        let row = if reverse {
            page.rows.first()
        } else {
            page.rows.last()
        }?;
        let mut values = Vec::with_capacity(page.pk.len());
        let mut pg = false;
        for &column in &page.pk {
            let value = row.get(column)?;
            let ty = page.columns.get(column)?.1.as_str();
            pg = matches!(ty, "uuid" | "int2" | "int4" | "int8");
            if ty == "uuid" {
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
        if let Some(order) = &page.order {
            let i = if reverse { 0 } else { page.rows.len() - 1 };
            if !*page.nulls.get(i)?.get(order.column)? {
                let text = row.get(order.column)?;
                if text.chars().count() > 256 {
                    return None;
                }
                boundary = Some(text.clone());
            }
        }
        Some(Self {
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
                pg,
                reverse,
                columns: page.columns.clone(),
            }),
        })
    }
    pub fn reverse(&self) -> bool {
        self.edge.as_ref().is_some_and(|e| e.reverse)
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
                        && if pg {
                            matches!(ty.as_str(), "int2" | "int4" | "int8" | "uuid")
                        } else {
                            matches!(
                                ty.as_str(),
                                "int" | "integer" | "bigint" | "tinyint" | "smallint" | "mediumint"
                            )
                        }
                })
            })
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        if let Some(edge) = &self.edge
            && (data.pk != edge.keys || pg != edge.pg || edge.columns != data.columns)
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
            sort = Some(ident(&order.field.0, pg || dm)?);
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
        if !data.pk.is_empty() {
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
                    for id in &ids {
                        ranges.push(format!("({prefix}{id} {cmp} CAST(? AS DECIMAL(20,0)))"));
                        prefix.push_str(&format!("{id} = CAST(? AS DECIMAL(20,0)) AND "));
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
            for id in ids {
                if Some(&id) != sort.as_ref() {
                    ordering.push(format!("{id} {dir}"));
                }
            }
        }
        if !ordering.is_empty() {
            sql.push_str(&format!(" ORDER BY {}", ordering.join(", ")));
        }
        sql.push_str(&format!(" LIMIT {}", data.size + 1));
        // Adjacent pages use keyset predicates. Only an explicit random seek (or
        // a view) uses OFFSET. Never fall back to unordered offsets for base tables.
        if self.edge.is_none() && self.index != 0 {
            if self.index > MAX_INDEX
                || (data.table.base && (data.pk.is_empty() || self.size != data.size))
            {
                return Err(FAIL);
            }
            sql.push_str(&format!(
                " OFFSET {}",
                self.index.checked_mul(data.size).ok_or(FAIL)?
            ));
        }
        Ok(())
    }
    pub fn finish(&self, data: &mut Preview) -> Result<()> {
        if self.edge.is_none() && self.index != 0 && data.rows.is_empty() {
            return Err(OUT_OF_RANGE);
        }
        if self.edge.is_some() && data.rows.is_empty() {
            return Err(FAIL);
        }
        if self.reverse() {
            data.rows.reverse();
            data.nulls.reverse();
            data.more = true;
        }
        Ok(())
    }
}

#[test]
fn page_turn_rejects_missing_rows_and_reverses_nulls_with_values() -> Result<()> {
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
            assert!(window.finish(&mut page).is_err());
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
