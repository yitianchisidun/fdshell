//! Detailed catalog pages for read-only clients. Preserve server declarations,
// not just the storage type that the data editor uses for conversion.
use super::{Link, LookupError, Table};
use crate::catalog::dm;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Detail {
    field: String,
    #[serde(rename = "type")]
    ty: String,
    declaration: String,
    nullable: bool,
    generated: bool,
    length: Option<u64>,
    precision: Option<u64>,
    scale: Option<i64>,
    time_precision: Option<u64>,
    default: Option<String>,
    comment: Option<String>,
    comment_available: bool,
}
type Record = (
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);
impl From<Record> for Detail {
    fn from(
        (
            field,
            ty,
            declaration,
            nullable,
            extra,
            length,
            precision,
            scale,
            time_precision,
            default,
            comment,
        ): Record,
    ) -> Self {
        Self {
            field,
            ty,
            declaration,
            nullable: nullable == "YES",
            generated: extra == "ALWAYS" || extra.to_ascii_uppercase().contains(" GENERATED"),
            length: length.and_then(|s| s.parse().ok()),
            precision: precision.and_then(|s| s.parse().ok()),
            scale: scale.and_then(|s| s.parse().ok()),
            time_precision: time_precision.and_then(|s| s.parse().ok()),
            default,
            comment,
            comment_available: true,
        }
    }
}
fn dm_detail(row: &dm::Values) -> Detail {
    let ty = dm::column_type(row);
    let length = match ty.as_str() {
        "varchar" | "varchar2" | "char" | "nvarchar" | "nvarchar2" | "nchar" | "binary"
        | "varbinary" | "raw"
            if !matches!(dm::at(row, 10), "" | "0") =>
        {
            dm::at(row, 10).parse().ok()
        }
        "binary" | "varbinary" | "raw" => dm::at(row, 2).parse().ok(),
        _ => None,
    };
    let precision = dm::at(row, 11).parse().ok();
    let time_precision = dm::time_precision(&ty, dm::at(row, 3)).map(u64::from);
    let scale = if matches!(ty.as_str(), "dec" | "decimal" | "numeric" | "number") {
        dm::at(row, 3).parse().ok()
    } else {
        None
    };
    Detail {
        field: dm::at(row, 0).into(),
        ty,
        declaration: dm::declaration(row),
        nullable: dm::at(row, 4) == "Y",
        generated: dm::at(row, 9) == "YES",
        length,
        precision,
        scale,
        time_precision,
        default: row[6].clone(),
        comment: row[7].clone(),
        comment_available: row[12].is_some(),
    }
}

pub(crate) async fn page(
    link: &mut Link,
    t: &Table,
    offset: usize,
) -> Result<Vec<Detail>, LookupError> {
    let skip = i64::try_from(offset).map_err(|_| LookupError::Invalid)?;
    let records=match link {
        Link::Pg(c)=>sqlx::query_as::<_,Record>(
            "SELECT col.column_name::text,
            CASE WHEN col.udt_schema='pg_catalog' THEN col.udt_name::text
                 WHEN pt.typtype IN ('e','c','r','m') OR pt.typcategory='A' THEN col.udt_schema||'.'||col.udt_name
                 ELSE 'unsupported' END,
            pg_catalog.format_type(a.atttypid,a.atttypmod)||pg_catalog.repeat('[]',greatest(0,a.attndims-1)),
            col.is_nullable::text,col.is_generated::text,col.character_maximum_length::text,
            col.numeric_precision::text,col.numeric_scale::text,col.datetime_precision::text,
            col.column_default::text,pg_catalog.col_description(c.oid,a.attnum)
            FROM information_schema.columns col
            JOIN pg_catalog.pg_namespace n ON n.nspname=col.table_schema
            JOIN pg_catalog.pg_class c ON c.relnamespace=n.oid AND c.relname=col.table_name
            JOIN pg_catalog.pg_attribute a ON a.attrelid=c.oid AND a.attnum=col.ordinal_position
            JOIN pg_catalog.pg_type pt ON pt.oid=a.atttypid
            WHERE col.table_schema=$1 AND col.table_name=$2 AND c.relkind IN ('r','p')
            ORDER BY col.ordinal_position LIMIT 11 OFFSET $3"
        ).bind(&t.schema).bind(&t.name).bind(skip).fetch_all(c).await,
        Link::My(c)=>sqlx::query_as::<_,Record>(
            "SELECT COLUMN_NAME, DATA_TYPE, COLUMN_TYPE, IS_NULLABLE, EXTRA,
            CAST(CHARACTER_MAXIMUM_LENGTH AS CHAR CHARACTER SET utf8mb4),
            CAST(NUMERIC_PRECISION AS CHAR CHARACTER SET utf8mb4),
            CAST(NUMERIC_SCALE AS CHAR CHARACTER SET utf8mb4),
            CAST(DATETIME_PRECISION AS CHAR CHARACTER SET utf8mb4),
            COLUMN_DEFAULT,NULLIF(COLUMN_COMMENT,'')
            FROM information_schema.COLUMNS
            WHERE TABLE_SCHEMA=DATABASE() AND CAST(TABLE_SCHEMA AS BINARY)=CAST(? AS BINARY)
            AND CAST(TABLE_NAME AS BINARY)=CAST(? AS BINARY)
            ORDER BY ORDINAL_POSITION LIMIT 11 OFFSET ?"
        ).bind(&t.schema).bind(&t.name).bind(skip).fetch_all(c).await,
        Link::Dm(c)=>return Ok(dm::catalogue_columns(c,t,false).await.map_err(LookupError::Read)?
            .iter().skip(offset).take(11).map(dm_detail).collect()),
    }.map_err(LookupError::sql)?;
    if records.is_empty() && offset == 0 {
        return Err(LookupError::HiddenOrMissing);
    }
    Ok(records.into_iter().map(Detail::from).collect())
}
