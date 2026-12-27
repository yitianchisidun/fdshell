//! Decode the server's estimated plan once on the reader, without ANALYZE.
use serde_json::Value;

#[derive(Default)]
pub(crate) struct Step {
    pub depth: usize,
    pub label: String,
    pub access: String,
    pub index: String,
    pub rows: String,
    pub cost: String,
    pub detail: Vec<(String, String)>,
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}
fn visit(v: &Value, name: &str, depth: usize, out: &mut Vec<Step>) {
    if let Some(items) = v.as_array() {
        for item in items {
            visit(item, "", depth, out);
        }
        return;
    }
    let Some(obj) = v.as_object() else { return };
    let label = match name {
        "query_block" => "查询",
        "nested_loop" => "嵌套循环",
        "ordering_operation" => "排序",
        "grouping_operation" => "分组",
        "duplicates_removal" => "去重",
        "table" => v["table_name"].as_str().unwrap_or("表"),
        _ => name,
    };
    let mut child_depth = depth;
    if !label.is_empty() {
        let mut step = Step {
            depth,
            label: label.into(),
            access: text(&v["access_type"]),
            index: text(&v["key"]),
            rows: text(&v["rows_examined_per_scan"]),
            cost: text(&v["cost_info"]["query_cost"]),
            ..Default::default()
        };
        if step.cost.is_empty() {
            step.cost = text(&v["cost_info"]["prefix_cost"]);
        }
        for (k, val) in obj {
            if matches!(
                k.as_str(),
                "table_name" | "access_type" | "key" | "rows_examined_per_scan"
            ) {
                continue;
            }
            if k == "cost_info" {
                if let Some(costs) = val.as_object() {
                    for (key, n) in costs {
                        step.detail.push((key.clone(), text(n)));
                    }
                }
            } else if let Some(a) = val.as_array() {
                if a.iter().all(|v| !v.is_object() && !v.is_array()) {
                    step.detail
                        .push((k.clone(), a.iter().map(text).collect::<Vec<_>>().join(", ")));
                }
            } else if !val.is_object() {
                step.detail.push((k.clone(), text(val)));
            }
        }
        out.push(step);
        child_depth += 1;
    }
    for (k, c) in obj {
        if k != "cost_info" && (c.is_array() || c.is_object()) {
            visit(c, k, child_depth, out);
        }
    }
}
pub(super) fn parse(rows: &[Vec<String>]) -> Vec<Step> {
    let mut out = Vec::new();
    for line in rows.iter().filter_map(|r| r.first()) {
        if let Ok(obj) = serde_json::from_str::<Value>(line)
            && obj.is_object()
        {
            visit(&obj, "", 0, &mut out);
        } else if let Some((node, spec)) = line.split_once("(cost=") {
            let (name, table) = node
                .trim()
                .trim_start_matches("->")
                .trim()
                .split_once(" on ")
                .unwrap_or((node.trim().trim_start_matches("->").trim(), ""));
            let (method, index) = name.split_once(" using ").unwrap_or((name, ""));
            let mut tokens = spec.split_whitespace();
            let cost = tokens.next().unwrap_or("").split("..").last().unwrap_or("");
            let count = tokens.find_map(|s| s.strip_prefix("rows=")).unwrap_or("");
            out.push(Step {
                depth: line.find("->").map_or(0, |n| 1 + n / 6),
                label: if table.is_empty() { method } else { table }.into(),
                access: if table.is_empty() { "" } else { method }.into(),
                index: index.into(),
                cost: cost.into(),
                rows: count.into(),
                detail: vec![("Plan".into(), line.trim().into())],
            });
        } else if let Some(step) = out.last_mut() {
            let (k, v) = line.trim().split_once(": ").unwrap_or(("", line.trim()));
            step.detail.push((k.into(), v.into()));
        }
    }
    out
}

#[test]
fn explain_dialects() {
    let v=parse(&[vec![r#"{"query_block":{"cost_info":{"query_cost":"1.95"},"nested_loop":[{"table":{"table_name":"a","access_type":"index","key":"k","rows_examined_per_scan":17,"used_key_parts":["col"]}}]}}"#.into()]]);
    assert_eq!(v.len(), 2);
    assert_eq!(
        (&v[1].label[..], &v[1].rows[..], &v[1].index[..]),
        ("a", "17", "k")
    );
    let pg = parse(&[
        vec!["  ->  Index Scan using idx on demo  (cost=0.00..2.45 rows=4 width=24)".into()],
        vec!["        Index Cond: (val = 1)".into()],
    ]);
    assert_eq!(pg[0].detail.len(), 2);
    assert_eq!(pg[0].rows, "4");
    assert_eq!(pg[0].index, "idx");
}
