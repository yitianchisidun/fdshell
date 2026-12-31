//! Validate action-specific arguments before requesting a grant or issuing SQL.
use super::*;
use alter::{Change, Literal, Removal};

pub(in crate::mcp::providers::data) fn manage_schema(props: &mut Value) {
    props["operator"] = json!({"type":"string","enum":alter::OPERATORS});
    props["defaultFunction"] = json!({"type":"string","enum":["CURRENT_TIMESTAMP"]});
    props["value"] = json!({
        "type":["string","integer","boolean","array"], "maxLength":512,
        "minItems":1,"maxItems":32,"items":{"type":["string","integer","boolean"],"maxLength":512}
    });
}

fn literal(v: &Value) -> R<Literal<'_>> {
    match v {
        Value::String(s) if s.len() <= 512 && !s.chars().any(char::is_control) => {
            Ok(Literal::Text(s))
        }
        Value::Number(n) => n.as_i128().map(Literal::Integer).ok_or(INVALID),
        Value::Bool(b) => Ok(Literal::Bool(*b)),
        _ => Err(INVALID),
    }
}

fn check_values<'a>(operator: &str, value: &'a Value) -> R<Vec<Literal<'a>>> {
    match operator {
        "IN" | "BETWEEN" => {
            let items = value.as_array().ok_or(INVALID)?;
            if !(1..=32).contains(&items.len()) || operator == "BETWEEN" && items.len() != 2 {
                return Err(INVALID);
            }
            let first = std::mem::discriminant(&items[0]);
            items
                .iter()
                .map(|v| {
                    if std::mem::discriminant(v) != first {
                        return Err(INVALID);
                    }
                    literal(v)
                })
                .collect()
        }
        _ => Ok(vec![literal(value)?]),
    }
}

pub(in crate::mcp::providers::data) fn valid_manage(a: &Value) -> bool {
    change(a).is_ok()
}

fn requirements(action: &str) -> R<(bool, bool, bool)> {
    Ok(match action {
        "addCheck" | "renameColumn" => (true, true, false),
        "setNotNull" | "dropNotNull" | "setDefault" | "dropDefault" | "addUnique"
        | "addPrimary" | "dropColumn" => (true, false, false),
        "dropCheck" | "dropIndex" | "renameSchema" | "renameTable" | "copyTable" => {
            (false, true, false)
        }
        "createIndex" | "createUniqueIndex" => (false, true, true),
        "createTable" => (false, false, true),
        "createSchema" | "truncate" | "dropTable" => (false, false, false),
        _ => return Err(INVALID),
    })
}

// Derive discovery from the very same rules used to reject bad arguments.
// Fields required by the envelope but unused by an action stay empty.
pub(in crate::mcp) fn ddl_parameters(actions: &[Value]) -> Value {
    let mut details = json!({});
    for action in actions.iter().filter_map(Value::as_str) {
        let Ok((field, name, columns)) = requirements(action) else {
            continue;
        };
        let mut used = vec!["schema"];
        if !matches!(action, "createSchema" | "renameSchema") {
            used.push("table");
        }
        for (key, needed) in [("field", field), ("newName", name), ("columns", columns)] {
            if needed {
                used.push(key);
            }
        }
        if action == "addCheck" {
            used.extend(["operator", "value"]);
        }
        details[action] = json!({"use":used});
        if action == "setDefault" {
            details[action]["exactlyOneOf"] = json!(["value", "defaultFunction"]);
        }
    }
    details
}

// Legacy actions still use the desktop Plan. Reject stray or ambiguous
// parameters on both paths, even when they would have no effect on the SQL.
pub(super) fn change(a: &Value) -> R<Option<Change<'_>>> {
    let (action, field, name, raw) = (
        get(a, "action")?,
        get(a, "field")?,
        get(a, "newName")?,
        get(a, "columns")?,
    );
    let (needs_field, needs_name, needs_columns) = requirements(action)?;
    if get(a, "schema")?.is_empty()
        || matches!(action, "createSchema" | "renameSchema") != get(a, "table")?.is_empty()
        || needs_field == field.is_empty()
        || needs_name == name.is_empty()
        || needs_columns == raw.is_empty()
        || a.get("operator").is_some() != (action == "addCheck")
        || a.get("defaultFunction").is_some() && action != "setDefault"
        || a.get("value").is_some() && !matches!(action, "setDefault" | "addCheck")
    {
        return Err(INVALID);
    }
    Ok(Some(match action {
        "setNotNull" | "dropNotNull" => Change::Nullability {
            field,
            nullable: action == "dropNotNull",
        },
        "dropDefault" => Change::Default { field, value: None },
        "setDefault" => {
            let value = match (a.get("value"), a.get("defaultFunction")) {
                (Some(v), None) => literal(v)?,
                (None, Some(f)) if f == "CURRENT_TIMESTAMP" => Literal::CurrentTimestamp,
                _ => return Err(INVALID),
            };
            Change::Default {
                field,
                value: Some(value),
            }
        }
        "addCheck" => {
            let operator = get(a, "operator")?;
            if !alter::OPERATORS.contains(&operator) {
                return Err(INVALID);
            }
            Change::Check {
                field,
                name,
                operator,
                values: check_values(operator, &a["value"])?,
            }
        }
        "dropCheck" => Change::Remove(Removal::Check(name)),
        "dropIndex" => Change::Remove(Removal::Index(name)),
        "createIndex" | "createUniqueIndex" => {
            let columns: Vec<String> = serde_json::from_str(raw).map_err(|_| INVALID)?;
            if !(1..=16).contains(&columns.len())
                || columns.iter().enumerate().any(|(i, c)| {
                    c.is_empty()
                        || c.trim() != c
                        || c.contains(',')
                        || c.chars().any(char::is_control)
                        || columns[..i].contains(c)
                })
            {
                return Err(INVALID);
            }
            Change::Index {
                name,
                columns,
                unique: action == "createUniqueIndex",
            }
        }
        _ => return Ok(None),
    }))
}

pub(super) fn diagnostic(e: &'static str) -> &'static str {
    match e {
        alter::MISSING => {
            "FIELD_NOT_FOUND_OR_NOT_VISIBLE: check exact column names and permissions."
        }
        alter::CHANGED => {
            "OBJECT_CHANGED: check the table, object type and name, then preview again."
        }
        alter::MISMATCH => "TYPE_MISMATCH: check the field type, range and literal values.",
        alter::UNSUPPORTED => {
            "UNSUPPORTED_DDL: inspect the table definition and server capabilities. This change cannot safely preserve the column attributes or constraints."
        }
        alter::CHECK_VERSION => "UNSUPPORTED_DDL: CHECK requires MySQL 8.0.16 or later.",
        manage::INVALID | manage::PROTECTED => INVALID,
        manage::UNKNOWN | catalog::dm::IO | catalog::CLOSED | catalog::TIMEOUT => UNKNOWN,
        _ => {
            "DDL_REJECTED: check metadata access, dependent objects, existing rows, constraints and DDL privileges. Inspect the table before any further changes."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(action: &str, field: &str, name: &str) -> Value {
        json!({"schema":"sales","table":"scores","action":action,"field":field,"newName":name,"columns":"","confirmTarget":""})
    }

    #[test]
    fn managed_actions_are_discoverable_and_scoped_to_write_grants() -> R<()> {
        let tool = Kind::SqlManage.tool();
        let schema = Kind::SqlManage.schema();
        let actions = schema["properties"]["action"]["enum"]
            .as_array()
            .ok_or(INVALID)?;
        let mut default = request("setDefault", "points", "");
        default["value"] = json!(0);
        let mut rule = request("addCheck", "points", "ck_points");
        rule["operator"] = json!("BETWEEN");
        rule["value"] = json!([0, 100]);
        let mut index = request("createIndex", "", "ix_scores");
        index["columns"] = json!(r#"["points","batch"]"#);
        let mut unique = index.clone();
        unique["action"] = json!("createUniqueIndex");
        for cmd in [
            request("setNotNull", "points", ""),
            request("dropNotNull", "points", ""),
            default,
            request("dropDefault", "points", ""),
            rule,
            request("dropCheck", "", "ck_points"),
            index,
            unique,
            request("dropIndex", "", "ix_scores"),
            request("renameColumn", "points", "score"),
        ] {
            let line = cmd.to_string();
            assert!(actions.contains(&cmd["action"]));
            assert_eq!(tool.audit_command(&line), Some("fdshell_sql_manage(…)"));
            for driver in ["mysql", "postgres", "dm"] {
                let mut p = Profile::new(driver);
                p.database = "sales".into();
                p.mcp_access = true;
                p.protect = false;
                assert!(tool.permitted(&p, &line));
                p.mcp_read_only = true;
                assert!(!tool.permitted(&p, &line));
                p.mcp_read_only = false;
                p.protect = true;
                assert!(!tool.permitted(&p, &line));
                p.protect = false;
                p.mcp_access = false;
                assert!(!tool.permitted(&p, &line));
            }
        }
        Ok(())
    }

    #[test]
    fn reject_raw_sql_ambiguous_parameters_and_unbounded_lists() {
        assert_eq!(verify_ddl("DROP INDEX \"s\".\"x\u{200b}\""), Err(INVALID));
        assert_eq!(verify_ddl(&"x".repeat(5800)), Err(LARGE));
        let valid = |v: &Value| Kind::SqlManage.parse(&v.to_string()).is_some();
        let mut cmd = request("setDefault", "ts", "");
        assert!(!valid(&cmd));
        cmd["defaultFunction"] = json!("CURRENT_TIMESTAMP");
        assert!(valid(&cmd));
        cmd["value"] = json!(1);
        assert!(!valid(&cmd));
        cmd["defaultFunction"] = json!("now(); DROP TABLE x");
        if let Some(obj) = cmd.as_object_mut() {
            obj.remove("value");
        }
        assert!(!valid(&cmd));
        for v in [
            json!(null),
            json!(["x"]),
            json!({"sql":"now()"}),
            json!(1.23),
            json!("x\0y"),
            json!("x".repeat(513)),
        ] {
            let mut cmd = request("setDefault", "points", "");
            cmd["value"] = v;
            assert!(!valid(&cmd));
        }
        for (op, value) in [
            ("=", json!([1])),
            ("BETWEEN", json!([1])),
            ("IN", json!([1, "2"])),
            ("IN", json!([])),
            ("IN", json!(vec![1; 33])),
            ("IN", json!([[1]])),
            (">= 1 OR true --", json!(0)),
        ] {
            let mut cmd = request("addCheck", "points", "ck");
            cmd["operator"] = json!(op);
            cmd["value"] = value;
            assert!(!valid(&cmd));
        }
        for raw in [
            "[]",
            "a,b",
            r#"["a","a"]"#,
            r#"["a,b"]"#,
            r#"[" a"]"#,
            r#"[{"sql":"random()"}]"#,
        ] {
            let mut cmd = request("createIndex", "", "i");
            cmd["columns"] = json!(raw);
            assert!(!valid(&cmd));
        }
        for action in [
            "dropTable",
            "dropCheck",
            "dropIndex",
            "renameTable",
            "dropDefault",
        ] {
            let mut cmd = request(action, "", "extra");
            cmd["value"] = json!(false);
            assert!(!valid(&cmd));
        }
        let mut cmd = request("dropIndex", "", "idx");
        cmd["sql"] = json!("DROP TABLE t");
        assert!(!valid(&cmd));
    }
}
