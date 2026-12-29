//! Copy only the visible selection and never serialize a partial preview as a real value.
use super::{Grid, Preview, Ui, l};
use crate::ui::{MenuWidth, feedback};
const PARTIAL: &str = "选中内容不完整或过大，请减少选择或导出数据。";
const LIMIT: usize = 1024 * 1024;
type Result<T> = std::result::Result<T, &'static str>;

fn cell<'a>(v: &'a Preview, grid: &'a Grid<'_>, row: usize, col: usize) -> Result<Option<&'a str>> {
    if let Some(e) = grid.editor.as_ref() {
        if e.removed.contains(&row) {
            return Err(PARTIAL);
        }
        if let Some(staged) = e.pending_cell(row, col) {
            return Ok(staged);
        }
    }
    let x = v
        .rows
        .get(row)
        .and_then(|line| line.get(col))
        .ok_or(PARTIAL)?;
    if v.excluded[col] || v.columns[col].1 != "plan" && x.chars().nth(256).is_some() {
        return Err(PARTIAL);
    }
    Ok((!v.nulls[row][col]).then_some(x.as_str()))
}

fn rows(v: &Preview, grid: &Grid<'_>, showing: &[usize], row: usize, json: bool) -> Result<String> {
    let selection = grid
        .actions
        .as_ref()
        .map(|a| &a.rows)
        .filter(|s| s.contains(&row));
    let names: Vec<_> = v.columns.iter().map(|c| c.0.as_str()).collect();
    if json && names.iter().collect::<std::collections::HashSet<_>>().len() != names.len() {
        return Err("存在重名列，请先为列设置不同的别名。");
    }
    let mut out = String::new();
    if json {
        out.push('[');
    } else {
        for (i, name) in names.iter().enumerate() {
            if i != 0 {
                out.push('\t');
            }
            crate::query::exchange::csv(name, &mut out);
        }
    }
    let mut count = 0;
    for &r in showing {
        if !selection.map_or(r == row, |s| s.contains(&r)) {
            continue;
        }
        if json {
            if count > 0 {
                out.push(',');
            }
            out.push('{');
        } else {
            out.push_str("\r\n");
        }
        count += 1;
        for (j, name) in names.iter().enumerate() {
            let value = cell(v, grid, r, j)?;
            if j > 0 {
                out.push(if json { ',' } else { '\t' });
            }
            if json {
                out.push_str(&serde_json::to_string(name).map_err(|_| PARTIAL)?);
                out.push(':');
                out.push_str(&serde_json::to_string(&value).map_err(|_| PARTIAL)?);
            } else if let Some(v) = value {
                crate::query::exchange::csv(v, &mut out);
            }
            if out.len() >= LIMIT {
                return Err(PARTIAL);
            }
        }
        if json {
            out.push('}');
        }
    }
    if count == 0 {
        return Err(PARTIAL);
    }
    if json {
        out.push(']');
    }
    (out.len() <= LIMIT).then_some(out).ok_or(PARTIAL)
}

pub(super) fn menu(
    ui: &mut Ui,
    v: &Preview,
    grid: &Grid<'_>,
    showing: &[usize],
    row: usize,
    col: usize,
) {
    let labels = [l("复制单元格"), l("复制行 · 含列名"), l("复制行 · JSON")];
    let menu = MenuWidth::fit(ui, &labels);
    for (i, label) in labels.into_iter().enumerate() {
        if menu
            .item(ui, ["copy", "copy-path", "copy-ddl"][i], label)
            .clicked()
        {
            let content = if i == 0 {
                cell(v, grid, row, col).map(|x| x.unwrap_or("NULL").to_string())
            } else {
                rows(v, grid, showing, row, i == 2)
            };
            match content {
                Ok(text) => ui.ctx().copy_text(text),
                Err(e) => feedback::post(ui.ctx(), feedback::Tone::Failure, e),
            }
            ui.close();
        }
    }
}

#[test]
fn clipboard_respects_display_order_nulls_duplicates_and_width() -> Result<()> {
    let mut v = Preview::fixture();
    v.rows[0][0] = "=1+2".into();
    v.nulls[1][0] = true;
    v.rows[0][1] = "\"a\tb\"".into();
    let mut actions = crate::catalog::edit::Actions::default();
    actions.rows.extend([0, 1, 2]);
    let grid = Grid {
        actions: Some(&mut actions),
        ..Default::default()
    };
    let text = rows(&v, &grid, &[1, 0], 0, true)?;
    let decoded: serde_json::Value = serde_json::from_str(&text).map_err(|_| "json")?;
    assert_eq!(decoded.as_array().ok_or("list")?.len(), 2);
    assert_eq!(decoded[0]["field_0"], serde_json::Value::Null);
    assert_eq!(decoded[1]["field_0"], "=1+2");
    assert!(rows(&v, &grid, &[0], 0, false)?.contains("\"'=1+2\"\t\"\"\"a\tb\"\"\""));
    v.columns[0].0 = "field_1".into();
    assert!(rows(&v, &grid, &[0], 0, true).is_err());
    v.excluded[0] = true;
    assert!(rows(&v, &grid, &[0], 0, false).is_err());
    Ok(())
}
