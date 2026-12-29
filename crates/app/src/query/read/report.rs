//! Structured read plans for joins, grouping and multi-column predicates.
use super::{BLOCK, Filter, Input, Plan, Result, Table, quote};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Field {
    pub owner: Option<String>,
    pub name: String,
}
impl Field {
    pub fn sql(&self, pg: bool) -> String {
        let name = if self.name == "*" {
            "*".into()
        } else {
            quote(&self.name, pg)
        };
        self.owner
            .as_ref()
            .map_or(name.clone(), |a| format!("{}.{name}", quote(a, pg)))
    }
}
#[derive(Clone)]
pub(crate) struct Item {
    pub field: Field,
    pub aggregate: Option<&'static str>,
    pub alias: Option<String>,
}
#[derive(Clone)]
pub(crate) struct Source {
    pub table: Table,
    pub alias: String,
    pub join: Option<(&'static str, Field, Field)>,
}
#[derive(Clone)]
pub(crate) struct Report {
    pub explain: bool,
    pub distinct: bool,
    pub sources: Vec<Source>,
    pub fields: Vec<Item>,
    pub filters: Vec<(&'static str, Field, Filter)>,
    pub group: Vec<Field>,
    pub order: Vec<(Field, bool)>,
    pub limit: usize,
    pub range: super::Range,
}
impl Input<'_> {
    fn field(&mut self) -> Result<Field> {
        let first = self.name()?;
        if self.symbol('.') {
            Ok(Field {
                owner: Some(first),
                name: self.name()?,
            })
        } else {
            Ok(Field {
                owner: None,
                name: first,
            })
        }
    }
    fn source(&mut self, tables: &[&Table]) -> Result<(Table, String)> {
        let first = self.name()?;
        let (schema, name) = if self.symbol('.') {
            (Some(first), self.name()?)
        } else {
            (self.dialect.schema(), first)
        };
        let t = tables
            .iter()
            .copied()
            .find(|t| t.base && name == t.name && schema.as_ref().is_none_or(|s| s == &t.schema))
            .ok_or(BLOCK)?;
        let alias = if self.keyword("AS") {
            self.name()?
        } else {
            let saved = self.rest;
            match self.name() {
                Ok(a)
                    if !matches!(
                        a.to_ascii_uppercase().as_str(),
                        "JOIN"
                            | "LEFT"
                            | "INNER"
                            | "ON"
                            | "WHERE"
                            | "ORDER"
                            | "LIMIT"
                            | "FETCH"
                            | "GROUP"
                            | "FOR"
                            | "UNION"
                            | "RIGHT"
                            | "HAVING"
                            | "OFFSET"
                            | "INTO"
                    ) =>
                {
                    a
                }
                _ => {
                    self.rest = saved;
                    name
                }
            }
        };
        Ok((t.clone(), alias))
    }
}

pub(super) fn parse(mut p: Input<'_>, tables: &[&Table]) -> Result<Plan> {
    let explain = p.explain();
    if !p.keyword("SELECT") {
        return Err(BLOCK);
    }
    let distinct = p.keyword("DISTINCT");
    let mut fields = vec![];
    loop {
        let before = p.rest;
        let aggregate = ["SUM", "COUNT", "AVG", "MIN", "MAX", "LOWER", "UPPER"]
            .into_iter()
            .find(|word| p.keyword(word));
        let aggregate = if aggregate.is_some() && p.symbol('(') {
            aggregate
        } else {
            p.rest = before;
            None
        };
        let field = if p.symbol('*') {
            if aggregate.is_some_and(|a| a != "COUNT") {
                return Err(BLOCK);
            }
            Field {
                owner: None,
                name: "*".into(),
            }
        } else {
            let f = p.field()?;
            if f.name == "*" {
                return Err(BLOCK);
            }
            f
        };
        if aggregate.is_some() && !p.symbol(')') {
            return Err(BLOCK);
        }
        let alias = if p.keyword("AS") {
            Some(p.name()?)
        } else {
            None
        };
        if fields.len() >= crate::catalog::FIELDS
            || fields
                .iter()
                .any(|i: &Item| i.field == field && i.aggregate == aggregate && i.alias == alias)
        {
            return Err(BLOCK);
        }
        fields.push(Item {
            field,
            aggregate,
            alias,
        });
        if !p.symbol(',') {
            break;
        }
    }
    if !p.keyword("FROM") {
        return Err(BLOCK);
    }
    let (table, alias) = p.source(tables)?;
    let mut sources = vec![Source {
        table,
        alias,
        join: None,
    }];
    loop {
        let kind = if p.keyword("LEFT") {
            p.keyword("OUTER");
            "LEFT JOIN"
        } else if p.keyword("INNER") {
            "INNER JOIN"
        } else if p.keyword("JOIN") {
            ""
        } else {
            break;
        };
        if sources.len() >= 4 || (!kind.is_empty() && !p.keyword("JOIN")) {
            return Err(BLOCK);
        }
        let (table, alias) = p.source(tables)?;
        if sources.iter().any(|s| s.alias.eq_ignore_ascii_case(&alias)) || !p.keyword("ON") {
            return Err(BLOCK);
        }
        let left = p.field()?;
        if !p.symbol('=') {
            return Err(BLOCK);
        }
        let right = p.field()?;
        let existing = |f: &Field| sources.iter().any(|s| Some(&s.alias) == f.owner.as_ref());
        if !(existing(&left) && right.owner.as_ref() == Some(&alias)
            || existing(&right) && left.owner.as_ref() == Some(&alias))
        {
            return Err(BLOCK);
        }
        sources.push(Source {
            table,
            alias,
            join: Some((if kind.is_empty() { "JOIN" } else { kind }, left, right)),
        });
    }
    let mut filters = Vec::new();
    if p.keyword("WHERE") {
        let mut bindings = 0;
        let mut op = "WHERE";
        loop {
            if filters.len() >= 32 {
                return Err(BLOCK);
            }
            let before = p.rest;
            let lower = p.keyword("LOWER") && p.symbol('(');
            if !lower {
                p.rest = before;
            }
            let field = p.field()?;
            if lower && !p.symbol(')') {
                return Err(BLOCK);
            }
            let neg = p.keyword("NOT");
            let mut filter = if p.keyword("IN") {
                if !p.symbol('(') {
                    return Err(BLOCK);
                }
                let mut list = Vec::new();
                loop {
                    if list.len() >= 64 {
                        return Err(BLOCK);
                    }
                    list.push(p.scalar_value()?);
                    if !p.symbol(',') {
                        break;
                    }
                }
                if !p.symbol(')') {
                    return Err(BLOCK);
                }
                Filter {
                    field: field.name.clone(),
                    op: if neg { "NOT IN" } else { "IN" },
                    value: None,
                    lower,
                    list,
                }
            } else {
                if neg {
                    return Err(BLOCK);
                }
                p.comparison(field.name.clone())?
            };
            filter.lower = lower;
            bindings += filter.list.len() + usize::from(filter.value.is_some());
            if bindings > 128 {
                return Err(BLOCK);
            }
            filters.push((op, field, filter));
            if p.keyword("AND") {
                op = "AND"
            } else if p.keyword("OR") {
                op = "OR"
            } else {
                break;
            }
        }
    }
    let mut group = vec![];
    if p.keyword("GROUP") {
        if !p.keyword("BY") {
            return Err(BLOCK);
        }
        loop {
            group.push(p.field()?);
            if !p.symbol(',') {
                break;
            }
        }
    }
    let mut order = vec![];
    if p.keyword("ORDER") {
        if !p.keyword("BY") {
            return Err(BLOCK);
        }
        loop {
            let field = p.field()?;
            let desc = p.keyword("DESC");
            if !desc {
                p.keyword("ASC");
            }
            order.push((field, desc));
            if !p.symbol(',') {
                break;
            }
        }
    }
    let range = p.limit()?;
    p.symbol(';');
    if !p.rest.is_empty() {
        return Err(BLOCK);
    }
    Ok(Plan::Report(Box::new(Report {
        distinct,
        explain,
        sources,
        fields,
        filters,
        group,
        order,
        limit: range.initial(),
        range,
    })))
}
impl Report {
    pub fn render(
        &self,
        pg: bool,
        projection: &str,
        values: &[String],
        execute: bool,
        display: bool,
    ) -> String {
        let mut sql = if !self.explain {
            String::new()
        } else if !pg && execute {
            "EXPLAIN FORMAT=JSON ".into()
        } else {
            "EXPLAIN ".into()
        };
        sql.push_str(if self.distinct {
            "SELECT DISTINCT "
        } else {
            "SELECT "
        });
        sql.push_str(projection);
        for s in &self.sources {
            let kind = s.join.as_ref().map_or("FROM", |j| j.0);
            let only = if pg && execute { "ONLY " } else { "" };
            sql.push_str(&format!(
                "\n{kind} {only}{}.{} AS {}",
                quote(&s.table.schema, pg),
                quote(&s.table.name, pg),
                quote(&s.alias, pg)
            ));
            if let Some((_, a, b)) = &s.join {
                sql.push_str(&format!(" ON {} = {}", a.sql(pg), b.sql(pg)));
            }
        }
        for ((op, f, filter), value) in self.filters.iter().zip(values) {
            let mut expr = f.sql(pg);
            if filter.lower {
                expr = format!("LOWER({expr})");
            }
            sql.push_str(&format!("\n{op} {expr} {}{value}", filter.op));
        }
        if !self.group.is_empty() {
            sql.push_str("\nGROUP BY ");
            sql.push_str(
                &self
                    .group
                    .iter()
                    .map(|f| f.sql(pg))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        if !self.order.is_empty() {
            sql.push_str("\nORDER BY ");
            sql.push_str(
                &self
                    .order
                    .iter()
                    .map(|(f, d)| {
                        let mut expr = f.sql(pg);
                        if execute
                            && f.owner.is_none()
                            && let Some(i) = self
                                .fields
                                .iter()
                                .find(|i| i.alias.as_ref() == Some(&f.name))
                        {
                            expr = i.field.sql(pg);
                            if let Some(a) = i.aggregate {
                                expr = format!("{a}({expr})");
                            }
                        }
                        format!("{expr} {}", if *d { "DESC" } else { "ASC" })
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        let clause = if display {
            self.range.display()
        } else {
            self.range.clause(self.limit)
        };
        sql.push_str(&clause);
        sql
    }
    pub fn formatted(&self, pg: bool) -> String {
        let projection = self
            .fields
            .iter()
            .map(|i| {
                let mut x = i.field.sql(pg);
                if let Some(a) = i.aggregate {
                    x = format!("{a}({x})")
                }
                if let Some(alias) = &i.alias {
                    x.push_str(&format!(" AS {}", quote(alias, pg)))
                }
                x
            })
            .collect::<Vec<_>>()
            .join(", ");
        let values = self
            .filters
            .iter()
            .map(|(_, _, f)| {
                let quote = |v: &String| format!("'{}'", v.replace('\'', "''"));
                if f.list.is_empty() {
                    f.value
                        .as_ref()
                        .map_or_else(String::new, |v| format!(" {}", quote(v)))
                } else {
                    format!(
                        " ({})",
                        f.list.iter().map(quote).collect::<Vec<_>>().join(", ")
                    )
                }
            })
            .collect::<Vec<_>>();
        self.render(pg, &projection, &values, false, true) + ";"
    }
}
