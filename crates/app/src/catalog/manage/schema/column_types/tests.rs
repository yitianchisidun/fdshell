use super::*;

fn column(driver: &str, ty: &str, args: &str) -> Result<Column> {
    let kind = if driver == "dm" {
        dm_types().position(|v| v == ty)
    } else {
        types(driver == "postgres").position(|v| v == ty)
    }
    .ok_or(INVALID)?;
    Ok(Column {
        name: "item".into(),
        kind,
        args: args.into(),
        ..Default::default()
    })
}

#[test]
fn all_designer_choices_generate_single_column_definitions() -> Result<()> {
    for driver in ["mysql", "postgres", "dm"] {
        let choices: Vec<_> = if driver == "dm" {
            dm_types().collect()
        } else {
            types(driver == "postgres").collect()
        };
        let mut seen = std::collections::HashSet::new();
        for base in choices {
            assert!(seen.insert(base), "{driver} {base}");
            let args = match base {
                "自定义类型" => "app.kind",
                "ENUM" | "SET" => "A\nB",
                "VARCHAR" | "VARBINARY" | "CHARACTER VARYING" => "23",
                _ => "",
            };
            let c = column(driver, base, args)?;
            let sql = if driver == "dm" {
                c.dm_col()?
            } else {
                c.add(driver == "postgres")?
            };
            assert!(!sql.is_empty() && !sql.contains(';'));
            if let Some(rule) = parameters(driver, base) {
                for n in [rule.min, rule.max] {
                    assert!(
                        modified(driver, base, &n.to_string()).is_ok(),
                        "{driver} {base} {n}"
                    );
                }
                for n in [rule.min - 1, rule.max + 1] {
                    assert!(
                        modified(driver, base, &n.to_string()).is_err(),
                        "{driver} {base} {n}"
                    );
                }
            }
            if !matches!(base, "自定义类型" | "ENUM" | "SET") {
                let bad = column(driver, base, "2); DROP TABLE data; --")?;
                assert!(
                    if driver == "dm" {
                        bad.dm_ty()
                    } else {
                        bad.ty(driver == "postgres")
                    }
                    .is_err()
                );
            }
        }
    }
    Ok(())
}

#[test]
fn mysql_limits_and_quoted_options() -> Result<()> {
    let render = |base: &str, args: &str| column("mysql", base, args)?.ty(false);
    for (ty, args) in [
        ("DECIMAL", "66,0"),
        ("DECIMAL", "65,31"),
        ("NUMERIC", "2,3"),
        ("FLOAT", "54"),
        ("VARCHAR", ""),
        ("VARBINARY", ""),
        ("SET", "a,b"),
        ("SET", "a\na"),
        ("ENUM", "a\\b"),
        ("INT", "1"),
    ] {
        assert!(render(ty, args).is_err(), "{ty} {args}");
    }
    assert_eq!(render("DECIMAL(18,2)", "65,30")?, "DECIMAL(65,30)");
    assert_eq!(render("ENUM", "a'bc\n'); --")?, "ENUM('a''bc', '''); --')");
    assert!(render("ENUM", &"x".repeat(256)).is_err());
    let opts = (0..65)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(render("SET", &opts).is_err());
    assert_eq!(render("VECTOR", "")?, "VECTOR");
    let mut c = column("mysql", "VECTOR", "32")?;
    c.primary = true;
    assert!(c.add(false).is_err());
    c.primary = false;
    let mut plan = Plan::new(Action::Create, None);
    plan.columns[0] = c;
    plan.name = "sample".into();
    let mut profile = Profile::new("mysql");
    profile.database = "demo".into();
    assert!(plan.create_steps(&profile).is_ok());
    plan.parts.push(Part {
        name: "by_item".into(),
        change: 7,
        extra: Extra {
            columns: "item".into(),
            ..Default::default()
        },
    });
    assert!(plan.create_steps(&profile).is_err());
    plan.columns[0] = column("mysql", "INT", "")?;
    assert!(plan.create_steps(&profile).is_ok());
    c = column("mysql", "TEXT", "")?;
    c.unsigned = true;
    assert!(c.ty(false).is_err());
    Ok(())
}

#[test]
fn postgres_modifiers_arrays_and_serial_scope() -> Result<()> {
    let mut c = column("postgres", "NUMERIC", "1000, -1000")?;
    c.array = true;
    assert_eq!(c.ty(true)?, "NUMERIC(1000,-1000)[]");
    c.args = "2,1000".into();
    assert_eq!(c.ty(true)?, "NUMERIC(2,1000)[]");
    for s in ["0", "1,-1001", "1,1001", "1001", "1,", "1,2,3", "1,-1 --"] {
        c.args = s.into();
        assert!(c.ty(true).is_err());
    }
    assert_eq!(
        column("postgres", "TIME WITH TIME ZONE", "4")?.ty(true)?,
        "TIME(4) WITH TIME ZONE"
    );
    assert_eq!(
        column("postgres", "INTERVAL DAY TO SECOND", "3")?.ty(true)?,
        "INTERVAL DAY TO SECOND(3)"
    );
    assert!(column("postgres", "INTERVAL DAY", "3")?.ty(true).is_err());
    for base in ["SMALLSERIAL", "SERIAL", "BIGSERIAL"] {
        let mut c = column("postgres", base, "")?;
        assert!(c.add(true).is_ok());
        assert!(c.ty(true).is_err());
        c.array = true;
        assert!(c.add(true).is_err());
        c.array = false;
        c.default = Some("1".into());
        assert!(c.add(true).is_err());
    }
    Ok(())
}

#[test]
fn dm_precision_intervals_and_length_units() -> Result<()> {
    let mut id = column("dm", "INT", "")?;
    id.auto = true;
    assert!(id.dm_col()?.contains("INT IDENTITY(1,1)"));
    let render = |base: &str, args: &str| column("dm", base, args)?.dm_ty();
    assert_eq!(
        render("TIMESTAMP WITH LOCAL TIME ZONE", "9")?,
        "TIMESTAMP(9) WITH LOCAL TIME ZONE"
    );
    assert_eq!(render("INTERVAL SECOND", "9,6")?, "INTERVAL SECOND(9,6)");
    assert_eq!(
        render("INTERVAL DAY TO SECOND", "2,6")?,
        "INTERVAL DAY(2) TO SECOND(6)"
    );
    assert_eq!(
        render("INTERVAL YEAR TO MONTH", "3")?,
        "INTERVAL YEAR(3) TO MONTH"
    );
    assert_eq!(render("VARCHAR2", "48 char")?, "VARCHAR2(48 CHAR)");
    assert_eq!(render("RAW", "128")?, "RAW(128)");
    for (ty, args) in [
        ("TIME", "7"),
        ("INTERVAL YEAR", "3,1"),
        ("INTERVAL SECOND", "2,7"),
        ("VARCHAR", "5 CHAR DEFAULT 0"),
        ("RAW", "3 char"),
        ("NUMBER", "38,39"),
        ("DOUBLE", "127"),
        ("BIT", "1"),
    ] {
        assert!(render(ty, args).is_err(), "{ty} {args}");
    }
    for driver in ["dm", "postgres"] {
        let c = column(driver, "自定义类型", "lab.a\"b")?;
        assert_eq!(
            if driver == "dm" {
                c.dm_ty()?
            } else {
                c.ty(true)?
            },
            "\"lab\".\"a\"\"b\""
        );
    }
    Ok(())
}

#[test]
fn create_add_and_alter_use_the_same_type_limits() -> Result<()> {
    for (driver, ty, args, expected) in [
        ("mysql", "DECIMAL", "61,8", "DECIMAL(61,8)"),
        ("postgres", "NUMERIC", "7,-2", "NUMERIC(7,-2)"),
        (
            "dm",
            "TIMESTAMP WITH TIME ZONE",
            "9",
            "TIMESTAMP(9) WITH TIME ZONE",
        ),
    ] {
        let mut profile = Profile::new(driver);
        profile.name = "designer".into();
        profile.host = "127.0.0.1".into();
        profile.user = "demo".into();
        profile.database = "demo".into();
        profile.protect = false;
        let mut plan = Plan::new(Action::Create, None);
        plan.name = "sample".into();
        plan.columns[0] = column(driver, ty, args)?;
        assert!(plan.statement(&profile)?.contains(expected));
        plan.op = Action::Alter;
        plan.table = Some(Table {
            schema: "demo".into(),
            name: "sample".into(),
            base: true,
            comment: String::new(),
        });
        plan.fields.push(Field {
            name: "item".into(),
            ty: "int".into(),
            nullable: false,
            generated: false,
        });
        for change in [0, 6] {
            plan.change = change;
            plan.columns[0].args = args.into();
            assert!(plan.statement(&profile)?.contains(expected));
            plan.columns[0].args = "1) DEFAULT 0".into();
            assert!(plan.statement(&profile).is_err());
        }
    }
    Ok(())
}
