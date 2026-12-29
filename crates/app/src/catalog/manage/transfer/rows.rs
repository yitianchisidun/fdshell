//! One encoder per table. Borrow SQLx values only until the line has been
//! produced. Preserve the sorted JSONL keys used by the original BTreeMap.
use super::{
    FORMAT, Field, LARGE, Result, SIZE, binary, mysql_geometry, valid_bits, valid_hex, wire,
};

pub(super) enum Dialect {
    Mysql,
    Postgres,
    Dm,
}

pub(super) struct Encoder<'a> {
    fields: &'a [Field],
    dialect: Dialect,
    keys: Option<Vec<(usize, Vec<u8>)>>,
    json: Vec<u8>,
    sql: String,
    prefix: usize,
}

fn hex(s: &mut String, value: &str) {
    const DIGITS: &[u8] = b"0123456789abcdef";
    s.reserve(value.len() * 2);
    for b in value.bytes() {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 15) as usize] as char);
    }
}

impl<'a> Encoder<'a> {
    pub(super) fn new(
        fields: &'a [Field],
        json: bool,
        dialect: Dialect,
        prefix: &str,
    ) -> Result<Self> {
        // Never export a driver-specific object through a fallback string
        // conversion when the same column is excluded from the data grid.
        if fields.iter().any(|f| match dialect {
            Dialect::Mysql => !crate::catalog::types::mysql_builtin(&f.ty),
            Dialect::Dm => !crate::catalog::dm::transferable(&f.ty),
            Dialect::Postgres => {
                !crate::catalog::types::pg_builtin(&f.ty)
                    && crate::catalog::types::named(&f.ty).is_none()
            }
        }) {
            return Err("表含不支持无损传输的字段类型。");
        }
        let keys = if json {
            let mut keys = Vec::with_capacity(fields.len());
            for (i, field) in fields.iter().enumerate() {
                let mut key = serde_json::to_vec(&field.name).map_err(|_| FORMAT)?;
                key.push(b':');
                keys.push((i, key));
            }
            keys.sort_unstable_by_key(|(i, _)| fields[*i].name.as_str());
            Some(keys)
        } else {
            None
        };
        Ok(Self {
            fields,
            dialect,
            keys,
            json: Vec::new(),
            sql: prefix.to_owned(),
            prefix: prefix.len(),
        })
    }

    pub(super) fn row<'v>(
        &mut self,
        mut value: impl FnMut(usize) -> Result<Option<&'v str>>,
    ) -> Result<&[u8]> {
        if let Some(keys) = &self.keys {
            let line = &mut self.json;
            line.clear();
            line.push(b'{');
            for (pos, (index, key)) in keys.iter().enumerate() {
                if pos != 0 {
                    line.push(b',');
                }
                line.extend_from_slice(key);
                let v = value(*index)?;
                if let Some(v) = v
                    && matches!(self.dialect, Dialect::Dm)
                {
                    wire::validate_dm(&self.fields[*index].ty, v)?;
                }
                if let Some(bits) = v
                    && matches!(self.dialect, Dialect::Mysql)
                    && self.fields[*index].ty == "bit"
                {
                    if !(1..=64).contains(&bits.len()) || !valid_bits(bits) {
                        return Err(FORMAT);
                    }
                    // Plain legacy strings are hex. Mark the new base explicitly.
                    line.extend_from_slice(b"\"b'");
                    line.extend_from_slice(bits.as_bytes());
                    line.extend_from_slice(b"'\"");
                } else {
                    serde_json::to_writer(&mut *line, &v).map_err(|_| FORMAT)?;
                }
                if line.len() as u64 >= SIZE - 1 {
                    return Err(LARGE);
                }
            }
            line.extend_from_slice(b"}\n");
            return Ok(line);
        }
        let line = &mut self.sql;
        line.truncate(self.prefix);
        for (i, field) in self.fields.iter().enumerate() {
            if i != 0 {
                line.push_str(", ");
            }
            match value(i)? {
                None => line.push_str("NULL"),
                Some(v) => match self.dialect {
                    Dialect::Postgres if !crate::catalog::types::pg_builtin(&field.ty) => {
                        // Type is inferred from the pre-existing destination column.
                        crate::catalog::types::named(&field.ty).ok_or(FORMAT)?;
                        crate::catalog::clipboard::literal(line, v, "postgres", &field.ty)?;
                    }
                    Dialect::Postgres => {
                        line.push_str("convert_from(decode('");
                        hex(line, v);
                        line.push_str("','hex'),'UTF8')::pg_catalog.");
                        line.push_str(if field.ty == "bit" {
                            "varbit"
                        } else {
                            &field.ty
                        });
                    }
                    Dialect::Mysql if field.ty == "timestamp" => {
                        crate::catalog::clipboard::literal(line, v, "mysql", &field.ty)?;
                    }
                    Dialect::Mysql if binary(field) => {
                        if !valid_hex(v) {
                            return Err(FORMAT);
                        }
                        line.push_str("X'");
                        line.push_str(v);
                        line.push('\'');
                    }
                    Dialect::Mysql if field.ty == "bit" => {
                        if !(1..=64).contains(&v.len()) || !valid_bits(v) {
                            return Err(FORMAT);
                        }
                        line.push_str("b'");
                        line.push_str(v);
                        line.push('\'');
                    }
                    Dialect::Mysql if mysql_geometry(&field.ty) => {
                        let (srid, wkb) = wire::geometry(v)?;
                        line.push_str("ST_GeomFromWKB(X'");
                        line.push_str(wkb);
                        line.push_str("',");
                        line.push_str(&srid.to_string());
                        line.push(')');
                    }
                    Dialect::Mysql => {
                        if field.ty == "vector" {
                            line.push_str("STRING_TO_VECTOR(");
                        }
                        line.push_str("CONVERT(X'");
                        hex(line, v);
                        line.push_str("' USING utf8mb4)");
                        if field.ty == "vector" {
                            line.push(')');
                        }
                    }
                    Dialect::Dm => {
                        wire::validate_dm(&field.ty, v)?;
                        crate::catalog::clipboard::literal(line, v, "dm", &field.ty)?;
                    }
                },
            }
            if line.len() as u64 >= SIZE - 2 {
                return Err(LARGE);
            }
        }
        line.push_str(");\n");
        Ok(line.as_bytes())
    }
}

#[test]
fn unsupported_objects_never_turn_into_strings_even_in_jsonl() {
    let fields = [Field {
        name: "v".into(),
        ty: "unsupported".into(),
        generated: false,
        nullable: true,
    }];
    for json in [true, false] {
        for dialect in [Dialect::Mysql, Dialect::Dm, Dialect::Postgres] {
            assert!(Encoder::new(&fields, json, dialect, "").is_err());
        }
    }
}

#[test]
fn reused_buffers_preserve_json_order_nulls_and_dialects() -> Result<()> {
    let fields = ["z", "a\""].map(|name| Field {
        name: name.into(),
        ty: "text".into(),
        nullable: true,
        generated: false,
    });
    let mut json = Encoder::new(&fields, true, Dialect::Mysql, "")?;
    let text = "a'\\\n中";
    let expected = serde_json::json!({"z":text,"a\"":null});
    assert_eq!(
        json.row(|i| Ok((i == 0).then_some(text)))?,
        format!("{expected}\n").as_bytes()
    );
    assert_eq!(json.row(|_| Ok(None))?, b"{\"a\\\"\":null,\"z\":null}\n");
    for (dialect, encoded) in [
        (Dialect::Mysql, "CONVERT(X'41' USING utf8mb4)"),
        (
            Dialect::Postgres,
            "convert_from(decode('41','hex'),'UTF8')::pg_catalog.text",
        ),
        (Dialect::Dm, "'A'"),
    ] {
        let mut sql = Encoder::new(&fields, false, dialect, "VALUES (")?;
        assert_eq!(
            sql.row(|i| Ok((i == 0).then_some("A")))?,
            format!("VALUES ({encoded}, NULL);\n").as_bytes()
        );
        assert_eq!(sql.row(|_| Ok(None))?, b"VALUES (NULL, NULL);\n");
    }
    Ok(())
}
