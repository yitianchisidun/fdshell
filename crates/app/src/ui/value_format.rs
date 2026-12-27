//! Lexical formatting preserves JSON number spelling, member order, duplicate keys and escapes.
use crate::catalog::edit::VALUE_LIMIT;
use eframe::egui::{self, Ui};
// Detection is local to the fetched text and never authorizes a write.
pub(super) fn language(text: &str) -> &'static str {
    let raw = text.trim();
    if raw.starts_with(['{', '['])
        || matches!(raw, "true" | "false" | "null")
        || (raw.starts_with(|c: char| c == '"' || c == '-' || c.is_ascii_digit())
            && serde_json::from_str::<serde::de::IgnoredAny>(raw).is_ok())
    {
        "json"
    } else if raw.starts_with('<') && raw.ends_with('>') {
        "xml"
    } else {
        "纯文本"
    }
}

pub(super) fn styled(ui: &Ui, text: &str, lang: &str) -> egui::text::LayoutJob {
    super::viewer::syntax_job(
        text,
        lang,
        ui.visuals().dark_mode,
        ui.visuals().text_color(),
    )
}

pub(super) fn layout(
    ui: &Ui,
    buf: &dyn egui::TextBuffer,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let text = buf.as_str();
    let mut job = styled(ui, text, language(text));
    job.wrap.max_width = width;
    ui.fonts_mut(|f| f.layout_job(job))
}

pub(super) fn json(s: &str, compact: bool) -> Option<String> {
    let pretty = !compact;
    serde_json::from_str::<serde::de::IgnoredAny>(s).ok()?;
    let mut out = String::new();
    let mut depth = 0usize;
    let mut string = false;
    let mut escaped = false;
    let mut last = ' ';
    for ch in s.chars() {
        if string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                string = false;
            }
            continue;
        }
        if ch.is_ascii_whitespace() {
            continue;
        }
        let close = matches!(ch, ']' | '}');
        let opened = matches!(last, '[' | '{');
        if close {
            depth = depth.checked_sub(1)?;
        }
        if pretty && (close != opened || last == ',') {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', 2 * depth));
        }
        if ch == '"' {
            string = true;
        }
        out.push(ch);
        if pretty && ch == ':' {
            out.push(' ');
        }
        if matches!(ch, '[' | '{') {
            depth += 1;
        }
        if depth > 128 || out.len() > VALUE_LIMIT {
            return None;
        }
        last = ch;
    }
    Some(out)
}
pub(super) fn xml(text: &str, compact: bool) -> Option<String> {
    use quick_xml::{Reader, Writer, events::Event};
    let mut reader = Reader::from_str(text);
    let mut writer = if compact {
        Writer::new(Vec::new())
    } else {
        Writer::new_with_indent(Vec::new(), b' ', 2)
    };
    let mut depth = 0usize;
    let mut roots = 0;
    loop {
        let event = reader.read_event().ok()?;
        match &event {
            Event::Eof => break,
            Event::DocType(_) => return None,
            Event::Start(_) => {
                roots += usize::from(depth == 0);
                depth += 1;
            }
            Event::Empty(_) => roots += usize::from(depth == 0),
            Event::End(_) => depth = depth.checked_sub(1)?,
            Event::Text(t)
                if t.as_ref().iter().all(u8::is_ascii_whitespace)
                    && t.as_ref().contains(&b'\n') =>
            {
                continue;
            }
            Event::Text(t) if depth == 0 && !t.as_ref().iter().all(u8::is_ascii_whitespace) => {
                return None;
            }
            _ => {}
        }
        if depth > 128 {
            return None;
        }
        writer.write_event(event).ok()?;
        if writer.get_ref().len() > VALUE_LIMIT {
            return None;
        }
    }
    if depth != 0 || roots != 1 {
        return None;
    }
    String::from_utf8(writer.into_inner()).ok()
}
// Only parse inert values. PHP objects, classes, references and executable hooks are never loaded.
// Arrays use ordered key/value pairs so string keys and integer keys stay distinct.
pub(super) fn php(text: &str, compact: bool) -> Option<String> {
    if compact {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let mut out = String::new();
        serialize(&v, &mut out)?;
        return Some(out);
    }
    let mut raw = text;
    let v = parse(&mut raw, 0)?;
    if !raw.is_empty() {
        return None;
    }
    serde_json::to_string_pretty(&v).ok()
}
use serde_json::Value;
fn parse(raw: &mut &str, depth: usize) -> Option<Value> {
    if depth > 32 {
        return None;
    }
    if let Some(rest) = raw.strip_prefix("N;") {
        *raw = rest;
        return Some(Value::Null);
    }
    let (tag, rest) = raw.split_once(':')?;
    match tag {
        "s" => {
            let (n, rest) = rest.split_once(":\"")?;
            let n = n.parse().ok()?;
            let (v, rest) = rest.split_at_checked(n)?;
            *raw = rest.strip_prefix("\";")?;
            Some(Value::from(v))
        }
        "i" | "b" | "d" => {
            let (v, rest) = rest.split_once(';')?;
            *raw = rest;
            match tag {
                "b" => match v {
                    "1" => Some(true.into()),
                    "0" => Some(false.into()),
                    _ => None,
                },
                "i" => Some(v.parse::<i64>().ok()?.into()),
                _ => serde_json::Number::from_f64(v.parse().ok()?).map(Value::Number),
            }
        }
        "a" => {
            let (n, rest) = rest.split_once(":{")?;
            *raw = rest;
            let mut pairs = Vec::new();
            let count = n.parse::<usize>().ok()?;
            if count > 16384 {
                return None;
            }
            for _ in 0..count {
                let key = parse(raw, depth + 1)?;
                if !(key.is_i64() || key.is_string()) {
                    return None;
                }
                let val = parse(raw, depth + 1)?;
                pairs.push(Value::Array(vec![key, val]));
            }
            *raw = raw.strip_prefix('}')?;
            Some(Value::Array(pairs))
        }
        _ => None,
    }
}
fn serialize(v: &Value, out: &mut String) -> Option<()> {
    use std::fmt::Write;
    match v {
        Value::Null => out.push_str("N;"),
        Value::String(s) => write!(out, "s:{}:\"{}\";", s.len(), s).ok()?,
        Value::Bool(b) => out.push_str(if *b { "b:1;" } else { "b:0;" }),
        Value::Number(n) => write!(out, "{}:{n};", if n.is_i64() { "i" } else { "d" }).ok()?,
        Value::Array(a) => {
            write!(out, "a:{}:{{", a.len()).ok()?;
            for pair in a {
                let [k, v] = pair.as_array()?.as_slice() else {
                    return None;
                };
                if !(k.is_i64() || k.is_string()) {
                    return None;
                }
                serialize(k, out)?;
                serialize(v, out)?;
            }
            out.push('}');
        }
        _ => return None,
    }
    Some(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn value_layout_keeps_spelling_and_distinguishes_tokens() {
        let raw =
            r#"{"id":9007199254740993,"id":-3.90e+12,"text":"中\"文","flag":true,"missing":null}"#;
        assert_eq!(language(raw), "json");
        assert_eq!(language("00123"), "纯文本");
        assert_eq!(language("<item a='1'/>"), "xml");
        for dark in [false, true] {
            let job = super::super::viewer::syntax_job(raw, "json", dark, egui::Color32::GRAY);
            assert_eq!(job.text, raw);
            let color = |s: &str| {
                job.sections
                    .iter()
                    .find(|t| &job.text[t.byte_range.clone()] == s)
                    .map(|t| t.format.color)
            };
            let colors = [r#""id""#, r#""中\"文""#, "-3.90e+12", "true"].map(color);
            for (index, c) in colors.iter().enumerate() {
                assert!(c.is_some() && !colors[..index].contains(c), "{colors:?}");
            }
            assert_eq!(color("null"), color("true"));
        }
        assert_eq!(
            json(raw, false).and_then(|v| json(&v, true)).as_deref(),
            Some(raw)
        );
    }

    #[test]
    fn lossless_numbers_and_unicode() {
        let s = r#"{"n":12345678912345678912.120,"n":"中文\\\"","a":[true,{}]}"#;
        assert_eq!(
            json(s, false).and_then(|s| json(&s, true)).as_deref(),
            Some(s)
        );
        let php_value = "a:1:{i:7;s:6:\"中文\";}";
        assert_eq!(
            php(php_value, false).and_then(|s| php(&s, true)).as_deref(),
            Some(php_value)
        );
        assert!(php("O:1:\"C\":0:{}", false).is_none());
        assert!(xml("<root><x/></root>", false).is_some_and(|s| s.contains('\n')));
        assert!(xml("<root></b>", false).is_none());
    }
}
