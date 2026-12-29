//! Editor completions use only already loaded names. Never run SQL while typing.
use super::{egui, theme};
use crate::{
    catalog::Browser,
    query::{self, Draft},
};
use egui::{Key, Modifiers, Ui, vec2};
const WORDS: &[&str] = &[
    "SELECT ",
    "EXPLAIN ",
    "SELECT * FROM ",
    "FROM ",
    "WHERE ",
    "ORDER BY ",
    "LIMIT ",
    "COUNT(*)",
    "JOIN ",
    "LEFT JOIN ",
    "GROUP BY ",
    "DISTINCT ",
    "AND ",
    "OR ",
    "SUM(",
    "AVG(",
    "MAX(",
    "MIN(",
    "AS ",
    "ON ",
    "ASC",
    "DESC",
    "IS NULL",
    "IS NOT NULL",
    "LIKE ",
];

fn candidates(d: &mut Draft, b: &Browser, manual: bool) {
    d.suggestions.clear();
    d.choice = 0;
    if !d.range.is_empty() {
        return;
    }
    let Some(left) = d.doc.text.get(..d.range.start) else {
        return;
    };
    let dm = b.target().driver == "dm";
    let start = left
        .trim_end_matches(|c: char| {
            c.is_alphanumeric() || c == '_' || (dm && matches!(c, '$' | '#'))
        })
        .len();
    let token = left[start..].to_lowercase();
    if token.is_empty() && !manual {
        return;
    }
    let prefix = &left[..start];
    let pg = b.target().driver != "mysql";
    // Share the formatter's dialect handling for comments, literal escapes and dollar quotes.
    let mut rest = prefix;
    while !rest.is_empty() {
        let Ok(n) = query::layout::scan_span(rest, &b.target().driver) else {
            return;
        };
        if n == rest.len()
            && !rest.ends_with('\n')
            && (rest.starts_with("--") || (!pg && rest.starts_with('#')))
        {
            return;
        }
        rest = &rest[n..];
    }
    d.token = start;
    let from = prefix
        .split_whitespace()
        .next_back()
        .is_some_and(|w| w.eq_ignore_ascii_case("FROM") || w.eq_ignore_ascii_case("JOIN"));
    let mut push = |name: &str, text: String| {
        if d.suggestions.len() < 8
            && name.to_lowercase().starts_with(&token)
            && !d.suggestions.contains(&text)
        {
            d.suggestions.push(text);
        }
    };
    if !from {
        for word in WORDS {
            let word = if dm && *word == "EXPLAIN " {
                "EXPLAIN FOR "
            } else {
                *word
            };
            push(word, word.into());
        }
        if dm {
            for word in [
                "HEXTORAW('",
                "DATE '",
                "TIMESTAMP '",
                "FETCH FIRST 50 ROWS ONLY",
            ] {
                push(word, word.to_owned());
            }
        }
        for name in b.known_columns() {
            push(name, query::quote(name, pg));
        }
    }
    for t in b.tables().filter(|t| t.base) {
        let name = query::quote(&t.name, pg);
        let text = if from {
            format!("{}.{}", query::quote(&t.schema, pg), name)
        } else {
            name
        };
        push(&t.name, text);
    }
}
pub(super) fn keys(ui: &Ui, d: &mut Draft, editor: egui::Id) -> (bool, bool) {
    if !ui.memory(|m| m.has_focus(editor)) || d.busy || !super::database::shortcuts(ui) {
        return (false, false);
    }
    let manual = crate::ui::shortcuts::Action::Complete.take(ui.ctx());
    ui.input_mut(|i| {
        if d.suggestions.is_empty() {
            return (manual, false);
        }
        let n = d.suggestions.len();
        if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
            d.choice = (d.choice + 1) % n;
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
            d.choice = (d.choice + n - 1) % n;
        }
        if i.consume_key(Modifiers::NONE, Key::Escape) {
            d.suggestions.clear();
        }
        (
            manual,
            i.consume_key(Modifiers::NONE, Key::Tab)
                || (!i.modifiers.command && i.consume_key(Modifiers::NONE, Key::Enter)),
        )
    })
}
pub(super) fn show(
    ui: &Ui,
    d: &mut Draft,
    b: &Browser,
    mut out: egui::text_edit::TextEditOutput,
    keys: (bool, bool),
) {
    if out.response.changed() || keys.0 {
        candidates(d, b, keys.0);
    }
    if egui::Popup::is_any_open(ui.ctx()) || ui.ctx().memory(|m| m.top_modal_layer().is_some()) {
        d.suggestions.clear();
        return;
    }
    if d.suggestions.is_empty() || d.busy {
        return;
    }
    let menu = out.response.id.with("completion");
    if ui.is_enabled() && super::controls::choosing_completion(ui, &out.response, menu) {
        out.response.request_focus();
    }
    if !out.response.has_focus() || out.response.clicked() || !ui.is_enabled() {
        d.suggestions.clear();
        return;
    }
    // TextEditOutput omits the cursor on the exact frame focus changed.
    let Some(cursor) = out
        .cursor_range
        .or_else(|| out.state.cursor.range(&out.galley))
        .map(|v| v.primary)
    else {
        d.suggestions.clear();
        return;
    };
    let r = out
        .galley
        .pos_from_cursor(cursor)
        .translate(out.galley_pos.to_vec2());
    if !out.text_clip_rect.intersects(r) {
        d.suggestions.clear();
        return;
    }
    let mut apply = keys.1;
    let bounds = ui.ctx().content_rect();
    let height = 27. * d.suggestions.len() as f32 + 18.;
    let above = bounds.bottom() - r.bottom() < height
        && r.top() - bounds.top() > bounds.bottom() - r.bottom();
    let (pivot, position) = if above {
        (egui::Align2::LEFT_BOTTOM, r.left_top() - vec2(0., 3.))
    } else {
        (egui::Align2::LEFT_TOP, r.left_bottom() + vec2(0., 3.))
    };
    egui::Area::new(menu)
        .order(egui::Order::Foreground)
        .movable(false)
        .pivot(pivot)
        .fixed_pos(position)
        .show(ui.ctx(), |ui| {
            theme::popup(ui).show(ui, |ui| {
                ui.set_width(244.);
                ui.spacing_mut().item_spacing.y = 1.;
                for (j, s) in d.suggestions.iter().enumerate() {
                    if super::row(ui, "query", s, j == d.choice, 26.).clicked() {
                        d.choice = j;
                        apply = true;
                    }
                }
            });
        });
    if apply
        && let Some(value) = d.suggestions.get(d.choice)
        && d.range.is_empty()
        && d.doc.text.get(d.token..d.range.start).is_some()
    {
        let end = d.token + value.len();
        d.doc.text.replace_range(d.token..d.range.start, value);
        d.range = end..end;
        let c = egui::text::CCursor::new(d.doc.text[..end].chars().count());
        out.state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(c)));
        out.state.store(ui.ctx(), out.response.id);
        out.response.request_focus();
        d.edited();
        d.suggestions.clear();
        ui.ctx().request_repaint();
    } else if ui.input(|i| {
        i.pointer.any_released() || i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::ArrowRight)
    }) {
        d.suggestions.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn click_completes_and_returns_to_sql_editor() -> crate::ui::ops_lab::TestResult {
        use crate::ui::ops_lab::{click, frame, scene};
        let ctx = scene();
        let p = crate::Profile::new("postgres");
        let page = crate::catalog::List {
            tables: vec![crate::catalog::Preview::fixture().table],
            stats: vec![],
            more: false,
            index: 0,
        };
        let b = Browser::from_page(page, None, &p, 0);
        let mut ws = query::Workspace::default();
        let id = ws.insert(query::Document::new(&p, None, "test".into()))?;
        let d = ws.open.get_mut(&id).ok_or("missing")?;
        let editor = egui::Id::new("test-editor");
        d.doc.text = "sel".into();
        d.range = 3..3;
        ctx.memory_mut(|m| m.request_focus(editor));
        candidates(d, &b, false);
        let mut paint = |ui: &mut Ui| {
            let keys = keys(ui, d, editor);
            let out = egui::TextEdit::multiline(&mut d.doc.text)
                .id(editor)
                .code_editor()
                .show(ui);
            show(ui, d, &b, out, keys);
        };
        frame(&ctx, vec![], &mut paint);
        click(&ctx, "SELECT ", &mut paint)?;
        assert!(ctx.memory(|m| m.has_focus(editor)));
        frame(&ctx, vec![egui::Event::Text("*".into())], &mut paint);
        assert_eq!(d.doc.text, "SELECT *");
        Ok(())
    }

    #[test]
    fn dm_uses_ansi_identifiers_and_local_functions() -> Result<(), &'static str> {
        let mut p = crate::Profile::new("dm");
        p.database = "SALES".into();
        let mut v = crate::catalog::Preview::fixture();
        v.table.schema = "SALES".into();
        v.table.name = "V$ORDER".into();
        let page = crate::catalog::List {
            tables: vec![v.table.clone()],
            stats: vec![],
            more: false,
            index: 0,
        };
        let browser = Browser::from_page(page, None, &p, 0);
        let mut ws = query::Workspace::default();
        let id = ws.insert(query::Document::new(&p, None, "test".into()))?;
        let d = ws.open.get_mut(&id).ok_or("missing")?;
        for (sql, first) in [
            ("SELECT * FROM v$o", r#""SALES"."V$ORDER""#),
            ("expl", "EXPLAIN FOR "),
            ("INSERT INTO t VALUES (hex", "HEXTORAW('"),
        ] {
            d.doc.text = sql.into();
            d.range = sql.len()..sql.len();
            candidates(d, &browser, false);
            assert_eq!(d.suggestions.first().map(String::as_str), Some(first));
        }
        Ok(())
    }
    #[test]
    fn local_names_only_outside_literals() -> Result<(), &'static str> {
        let p = crate::Profile::new("postgres");
        let v = crate::catalog::Preview::fixture();
        let page = crate::catalog::List {
            tables: vec![v.table.clone()],
            stats: vec![],
            more: false,
            index: 0,
        };
        let mut browser = Browser::from_page(page, None, &p, 0);
        browser.preview = Some(v);
        let mut ws = query::Workspace::default();
        let id = ws.insert(query::Document::new(&p, None, "test".into()))?;
        let d = ws.open.get_mut(&id).ok_or("missing")?;
        for (sql, first) in [
            ("sel", Some("SELECT ")),
            ("SELECT * FROM it", Some("\"public\".\"items\"")),
            ("SELECT field_0", Some("\"field_0\"")),
            ("SELECT * FROM items WHERE a='中文 sel", None),
            ("SELECT -- sel", None),
            ("SELECT /* sel", None),
            ("SELECT $$ sel", None),
            ("-- example\nsel", Some("SELECT ")),
        ] {
            d.doc.text = sql.into();
            d.range = sql.len()..sql.len();
            candidates(d, &browser, false);
            assert_eq!(d.suggestions.first().map(String::as_str), first);
        }
        Ok(())
    }
}
