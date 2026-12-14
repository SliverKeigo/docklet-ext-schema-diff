//! Docklet optional Schema Diff extension (`docklet-ext-schema-diff`).
//! Compares source & target table columns and indexes across Oracle, PostgreSQL,
//! MySQL/MariaDB, and SQLite and generates dialect-accurate migration SQL.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{self, Read, Write};

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    #[serde(default = "default_oracle")]
    dialect: String,
    #[serde(default)]
    options: BTreeMap<String, Value>,
    #[serde(default)]
    data: DiffData,
}

fn default_oracle() -> String {
    "oracle".into()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiffData {
    source_table: Option<TableSnap>,
    target_table: Option<TableSnap>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TableSnap {
    schema: String,
    table: String,
    #[serde(default)]
    dialect: Option<String>,
    #[serde(default)]
    columns: Vec<ColumnInfo>,
    #[serde(default)]
    details: Option<TableDetails>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ColumnInfo {
    name: String,
    data_type: String,
    #[serde(default = "default_true")]
    nullable: bool,
    #[serde(default)]
    default_value: Option<String>,
    #[serde(default)]
    comment: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TableDetails {
    #[serde(default)]
    indexes: Vec<IndexInfo>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexInfo {
    name: String,
    #[serde(default)]
    columns: Vec<IndexColumn>,
    #[serde(default)]
    unique: bool,
    #[serde(default)]
    index_type: String,
    #[serde(default)]
    constraint: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexColumn {
    name: String,
    #[serde(default)]
    descending: bool,
    #[serde(default)]
    expression: bool,
}

fn quote_sql_string(text: &str, dialect: &str) -> String {
    let escaped = if dialect == "mysql" {
        text.replace('\\', "\\\\").replace('\'', "''")
    } else {
        text.replace('\'', "''")
    };
    if dialect == "mssql" && !text.is_ascii() {
        format!("N'{escaped}'")
    } else {
        format!("'{escaped}'")
    }
}

fn is_bare_oracle(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else { return false };
    first.is_ascii_uppercase() && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | '$' | '#'))
}

fn quote_ident(name: &str, dialect: &str) -> String {
    match dialect {
        "mysql" => format!("`{}`", name.replace('`', "``")),
        "mssql" => format!("[{}]", name.replace(']', "]]")),
        "oracle" => {
            if is_bare_oracle(name) {
                name.to_string()
            } else {
                format!("\"{}\"", name.replace('"', "\"\""))
            }
        }
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

fn qualify_table(schema: &str, table: &str, dialect: &str) -> String {
    if schema.is_empty() || (dialect == "sqlite" && schema.eq_ignore_ascii_case("main")) {
        quote_ident(table, dialect)
    } else {
        format!("{}.{}", quote_ident(schema, dialect), quote_ident(table, dialect))
    }
}

fn norm_type(t: &str) -> String {
    let collapsed = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len());
    let chars: Vec<char> = collapsed.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == ' ' && (i + 1 < chars.len() && chars[i + 1] == ',' || i > 0 && chars[i - 1] == ',') {
            continue;
        }
        out.push(chars[i]);
    }
    out.to_uppercase()
}

fn norm_default(d: Option<&str>) -> String {
    d.unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn norm_comment(c: Option<&str>) -> String {
    c.unwrap_or("").trim().to_string()
}

fn column_comment_sql(schema: &str, table: &str, col: &str, comment: &str, dialect: &str) -> String {
    format!(
        "COMMENT ON COLUMN {}.{} IS {};",
        qualify_table(schema, table, dialect),
        quote_ident(col, dialect),
        quote_sql_string(comment, dialect)
    )
}

fn column_def(col: &ColumnInfo, dialect: &str, name_override: Option<&str>) -> String {
    let mut parts = vec![quote_ident(name_override.unwrap_or(&col.name), dialect), col.data_type.trim().to_string()];
    let def = norm_default(col.default_value.as_deref());
    if !def.is_empty() {
        parts.push(format!("DEFAULT {def}"));
    }
    if !col.nullable {
        parts.push("NOT NULL".into());
    }
    let cmt = norm_comment(col.comment.as_deref());
    if dialect == "mysql" && !cmt.is_empty() {
        parts.push(format!("COMMENT {}", quote_sql_string(&cmt, dialect)));
    }
    parts.join(" ")
}

fn add_column_sql(schema: &str, table: &str, col: &ColumnInfo, dialect: &str) -> Vec<String> {
    let fq = qualify_table(schema, table, dialect);
    let mut out = vec![if dialect == "oracle" {
        format!("ALTER TABLE {fq} ADD ({});", column_def(col, dialect, None))
    } else if dialect == "mssql" {
        format!("ALTER TABLE {fq} ADD {};", column_def(col, dialect, None))
    } else {
        format!("ALTER TABLE {fq} ADD COLUMN {};", column_def(col, dialect, None))
    }];
    let cmt = norm_comment(col.comment.as_deref());
    if !cmt.is_empty() && matches!(dialect, "oracle" | "postgres") {
        out.push(column_comment_sql(schema, table, &col.name, &cmt, dialect));
    } else if !cmt.is_empty() && dialect == "mssql" {
        let s = if schema.trim().is_empty() { "dbo" } else { schema.trim() };
        out.push(format!(
            "EXEC sp_addextendedproperty N'MS_Description', N'{}', N'SCHEMA', N'{}', N'TABLE', N'{}', N'COLUMN', N'{}';",
            cmt.replace('\'', "''"),
            s.replace('\'', "''"),
            table.trim().replace('\'', "''"),
            col.name.trim().replace('\'', "''")
        ));
    }
    out
}

fn modify_column_sql(schema: &str, table: &str, src: &ColumnInfo, dst: &ColumnInfo, dialect: &str) -> Vec<String> {
    let fq = qualify_table(schema, table, dialect);
    let col_ident = quote_ident(&dst.name, dialect);
    let type_changed = norm_type(&src.data_type) != norm_type(&dst.data_type);
    let null_changed = src.nullable != dst.nullable;
    let def_changed = norm_default(src.default_value.as_deref()) != norm_default(dst.default_value.as_deref());
    let cmt_changed = norm_comment(src.comment.as_deref()) != norm_comment(dst.comment.as_deref());
    let mut out = Vec::new();

    match dialect {
        "oracle" => {
            let mut parts = vec![col_ident];
            if type_changed {
                parts.push(src.data_type.trim().into());
            }
            if def_changed {
                let d = norm_default(src.default_value.as_deref());
                parts.push(format!("DEFAULT {}", if d.is_empty() { "NULL" } else { &d }));
            }
            if null_changed {
                parts.push(if src.nullable { "NULL" } else { "NOT NULL" }.into());
            }
            if parts.len() > 1 {
                out.push(format!("ALTER TABLE {fq} MODIFY ({});", parts.join(" ")));
            }
            if cmt_changed {
                out.push(column_comment_sql(schema, table, &dst.name, &norm_comment(src.comment.as_deref()), dialect));
            }
        }
        "postgres" => {
            if type_changed {
                out.push(format!("ALTER TABLE {fq} ALTER COLUMN {col_ident} TYPE {};", src.data_type.trim()));
            }
            if def_changed {
                let d = norm_default(src.default_value.as_deref());
                if d.is_empty() {
                    out.push(format!("ALTER TABLE {fq} ALTER COLUMN {col_ident} DROP DEFAULT;"));
                } else {
                    out.push(format!("ALTER TABLE {fq} ALTER COLUMN {col_ident} SET DEFAULT {d};"));
                }
            }
            if null_changed {
                let op = if src.nullable { "DROP NOT NULL" } else { "SET NOT NULL" };
                out.push(format!("ALTER TABLE {fq} ALTER COLUMN {col_ident} {op};"));
            }
            if cmt_changed {
                out.push(column_comment_sql(schema, table, &dst.name, &norm_comment(src.comment.as_deref()), dialect));
            }
        }
        "mysql" => {
            out.push(format!("ALTER TABLE {fq} MODIFY COLUMN {};", column_def(src, dialect, Some(&dst.name))));
        }
        "mssql" => {
            if type_changed || null_changed {
                out.push(format!(
                    "ALTER TABLE {fq} ALTER COLUMN {col_ident} {} {};",
                    src.data_type.trim(),
                    if src.nullable { "NULL" } else { "NOT NULL" }
                ));
            }
            if def_changed {
                let old_def = norm_default(dst.default_value.as_deref());
                let new_def = norm_default(src.default_value.as_deref());
                let safe_tbl: String = table.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
                let safe_col: String = dst.name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
                let df_name = quote_ident(&format!("DF_{safe_tbl}_{safe_col}"), dialect);
                if new_def.is_empty() {
                    out.push(format!(
                        "-- TODO: 请先删除旧默认约束后执行（列 {col_ident} 原默认值：{old_def}）：ALTER TABLE {fq} DROP CONSTRAINT <旧默认约束名>;"
                    ));
                } else {
                    if !old_def.is_empty() {
                        out.push(format!(
                            "-- TODO: 请先删除旧默认约束后执行（列 {col_ident} 原默认值：{old_def} → 新默认值：{new_def}）"
                        ));
                    } else {
                        out.push(format!("-- 为列 {col_ident} 添加默认约束（默认值：{new_def}）"));
                    }
                    out.push(format!(
                        "ALTER TABLE {fq} ADD CONSTRAINT {df_name} DEFAULT {new_def} FOR {col_ident};"
                    ));
                }
            }
            if cmt_changed {
                let s = if schema.trim().is_empty() { "dbo" } else { schema.trim() };
                let cmt = norm_comment(src.comment.as_deref());
                let esc_s = s.replace('\'', "''");
                let esc_t = table.trim().replace('\'', "''");
                let esc_c = dst.name.trim().replace('\'', "''");
                let esc_cmt = cmt.replace('\'', "''");
                if cmt.is_empty() {
                    out.push(format!(
                        "IF EXISTS (SELECT 1 FROM fn_listextendedproperty(N'MS_Description', N'SCHEMA', N'{esc_s}', N'TABLE', N'{esc_t}', N'COLUMN', N'{esc_c}')) EXEC sp_dropextendedproperty N'MS_Description', N'SCHEMA', N'{esc_s}', N'TABLE', N'{esc_t}', N'COLUMN', N'{esc_c}';"
                    ));
                } else {
                    out.push(format!(
                        "IF EXISTS (SELECT 1 FROM fn_listextendedproperty(N'MS_Description', N'SCHEMA', N'{esc_s}', N'TABLE', N'{esc_t}', N'COLUMN', N'{esc_c}')) EXEC sp_updateextendedproperty N'MS_Description', N'{esc_cmt}', N'SCHEMA', N'{esc_s}', N'TABLE', N'{esc_t}', N'COLUMN', N'{esc_c}' ELSE EXEC sp_addextendedproperty N'MS_Description', N'{esc_cmt}', N'SCHEMA', N'{esc_s}', N'TABLE', N'{esc_t}', N'COLUMN', N'{esc_c}';"
                    ));
                }
            }
        }
        _ => {
            out.push(format!("-- SQLite 不支持原地修改列 {col_ident}，需通过新建表迁移"));
        }
    }
    out
}

fn index_key(idx: &IndexInfo) -> String {
    let cols: Vec<String> = idx
        .columns
        .iter()
        .map(|c| {
            let n = if c.expression { c.name.trim().to_string() } else { c.name.to_uppercase() };
            format!("{n}:{}", if c.descending { "D" } else { "A" })
        })
        .collect();
    format!("{}|{}|{}", if idx.unique { "U" } else { "N" }, idx.index_type.to_uppercase(), cols.join(","))
}

fn create_index_sql(schema: &str, table: &str, idx: &IndexInfo, dialect: &str) -> String {
    let kind = if idx.unique {
        "UNIQUE "
    } else if dialect == "oracle" && idx.index_type.eq_ignore_ascii_case("BITMAP") {
        "BITMAP "
    } else {
        ""
    };
    let idx_name = if dialect == "oracle" {
        qualify_table(schema, &idx.name, dialect)
    } else {
        quote_ident(&idx.name, dialect)
    };
    let keys: Vec<String> = idx
        .columns
        .iter()
        .map(|c| {
            let base = if c.expression { c.name.trim().to_string() } else { quote_ident(&c.name, dialect) };
            if c.descending { format!("{base} DESC") } else { base }
        })
        .collect();
    format!("CREATE {kind}INDEX {idx_name} ON {} ({});", qualify_table(schema, table, dialect), keys.join(", "))
}

fn drop_index_sql(schema: &str, table: &str, idx_name: &str, dialect: &str) -> String {
    match dialect {
        "mysql" | "mssql" => format!("DROP INDEX {} ON {};", quote_ident(idx_name, dialect), qualify_table(schema, table, dialect)),
        "oracle" | "postgres" => format!("DROP INDEX {};", qualify_table(schema, idx_name, dialect)),
        _ => format!("DROP INDEX {};", quote_ident(idx_name, dialect)),
    }
}

fn is_case_insensitive_dialect(d: &str) -> bool {
    matches!(d.to_ascii_lowercase().as_str(), "oracle" | "mssql" | "mysql" | "sqlite")
}

fn diff_tables(source: &TableSnap, target: &TableSnap, dialect: &str, include_drops: bool) -> Value {
    let src_dialect = source.dialect.as_deref().filter(|s| !s.is_empty()).unwrap_or(dialect);
    let tgt_dialect = target.dialect.as_deref().filter(|s| !s.is_empty()).unwrap_or(dialect);
    let case_insensitive = is_case_insensitive_dialect(src_dialect)
        || is_case_insensitive_dialect(tgt_dialect)
        || is_case_insensitive_dialect(dialect);
    let col_key = |name: &str| if case_insensitive { name.to_uppercase() } else { name.to_string() };
    let src_map: HashMap<String, &ColumnInfo> = source.columns.iter().map(|c| (col_key(&c.name), c)).collect();
    let dst_map: HashMap<String, &ColumnInfo> = target.columns.iter().map(|c| (col_key(&c.name), c)).collect();

    let mut col_items: Vec<Value> = Vec::new();
    let mut col_sql_keep: Vec<String> = Vec::new();
    let mut col_sql_drop: Vec<String> = Vec::new();

    for s in &source.columns {
        match dst_map.get(&col_key(&s.name)) {
            None => {
                col_items.push(serde_json::json!({
                    "title": s.name,
                    "badge": "新增列",
                    "tone": "success",
                    "detail": format!("{} {}", s.data_type, if s.nullable { "NULL" } else { "NOT NULL" }),
                }));
                col_sql_keep.extend(add_column_sql(&target.schema, &target.table, s, dialect));
            }
            Some(&t) => {
                let mut changes = Vec::new();
                if norm_type(&s.data_type) != norm_type(&t.data_type) {
                    changes.push(format!("类型：{} → {}", t.data_type, s.data_type));
                }
                if s.nullable != t.nullable {
                    changes.push(format!("可空：{} → {}", if t.nullable { "NULL" } else { "NOT NULL" }, if s.nullable { "NULL" } else { "NOT NULL" }));
                }
                if norm_default(s.default_value.as_deref()) != norm_default(t.default_value.as_deref()) {
                    let a = norm_default(t.default_value.as_deref());
                    let b = norm_default(s.default_value.as_deref());
                    changes.push(format!("默认值：{} → {}", if a.is_empty() { "无" } else { &a }, if b.is_empty() { "无" } else { &b }));
                }
                if norm_comment(s.comment.as_deref()) != norm_comment(t.comment.as_deref()) {
                    let a = norm_comment(t.comment.as_deref());
                    let b = norm_comment(s.comment.as_deref());
                    changes.push(format!("注释：{} → {}", if a.is_empty() { "无" } else { &a }, if b.is_empty() { "无" } else { &b }));
                }
                if !changes.is_empty() {
                    col_items.push(serde_json::json!({
                        "title": t.name,
                        "badge": "修改列",
                        "tone": "warning",
                        "detail": changes.join(" · "),
                    }));
                    col_sql_keep.extend(modify_column_sql(&target.schema, &target.table, s, t, dialect));
                }
            }
        }
    }

    for t in &target.columns {
        if !src_map.contains_key(&col_key(&t.name)) {
            col_items.push(serde_json::json!({
                "title": t.name,
                "badge": "多余列",
                "tone": "danger",
                "detail": format!("目标表多余列（{}）", t.data_type),
            }));
            col_sql_drop.push(format!(
                "ALTER TABLE {} DROP COLUMN {};",
                qualify_table(&target.schema, &target.table, dialect),
                quote_ident(&t.name, dialect)
            ));
        }
    }

    let mut idx_items: Vec<Value> = Vec::new();
    let mut idx_sql_drop: Vec<String> = Vec::new();
    let mut idx_sql_add: Vec<String> = Vec::new();
    if let (Some(sd), Some(td)) = (&source.details, &target.details) {
        let src_idxs: Vec<&IndexInfo> = sd.indexes.iter().filter(|i| i.constraint.is_none()).collect();
        let dst_idxs: Vec<&IndexInfo> = td.indexes.iter().filter(|i| i.constraint.is_none()).collect();
        let dst_keys: HashSet<String> = dst_idxs.iter().map(|i| index_key(i)).collect();
        let src_keys: HashSet<String> = src_idxs.iter().map(|i| index_key(i)).collect();

        for idx in &src_idxs {
            if !dst_keys.contains(&index_key(idx)) {
                let cols = idx
                    .columns
                    .iter()
                    .map(|c| if c.descending { format!("{} DESC", c.name) } else { c.name.clone() })
                    .collect::<Vec<_>>()
                    .join(", ");
                idx_items.push(serde_json::json!({
                    "title": idx.name,
                    "badge": "新增索引",
                    "tone": "success",
                    "detail": format!("新增{}索引 ({cols})", if idx.unique { "唯一" } else { "" }),
                }));
                idx_sql_add.push(create_index_sql(&target.schema, &target.table, idx, dialect));
            }
        }
        for idx in &dst_idxs {
            if !src_keys.contains(&index_key(idx)) {
                let cols = idx
                    .columns
                    .iter()
                    .map(|c| if c.descending { format!("{} DESC", c.name) } else { c.name.clone() })
                    .collect::<Vec<_>>()
                    .join(", ");
                idx_items.push(serde_json::json!({
                    "title": idx.name,
                    "badge": "多余索引",
                    "tone": "danger",
                    "detail": format!("目标表多余索引 ({cols})"),
                }));
                idx_sql_drop.push(drop_index_sql(&target.schema, &target.table, &idx.name, dialect));
            }
        }
    }

    // Invariant: DROP INDEX always precedes CREATE INDEX so same-name index modifications never collide.
    let mut sql_lines = Vec::new();
    sql_lines.extend(col_sql_keep);
    if include_drops {
        sql_lines.extend(col_sql_drop);
        sql_lines.extend(idx_sql_drop);
    }
    sql_lines.extend(idx_sql_add);
    let migration_sql = if sql_lines.is_empty() {
        "-- 两张表结构完全一致，无需迁移 SQL".to_string()
    } else {
        sql_lines.join("\n")
    };

    let total_diffs = col_items.len() + idx_items.len();
    let summary = if total_diffs == 0 {
        format!("{}.{} 与 {}.{} 结构完全一致", source.schema, source.table, target.schema, target.table)
    } else {
        format!(
            "发现 {total_diffs} 处结构差异（列 {} 处 · 索引 {} 处），目标方言：{dialect}",
            col_items.len(),
            idx_items.len()
        )
    };

    serde_json::json!({
        "ok": true,
        "title": format!("表结构对比：{}.{} → {}.{}", source.schema, source.table, target.schema, target.table),
        "subtitle": summary,
        "views": [
            {
                "kind": "report",
                "label": format!("差异清单 ({total_diffs})"),
                "summary": summary,
                "sections": [
                    { "title": format!("列差异 ({})", col_items.len()), "items": col_items },
                    { "title": format!("索引差异 ({})", idx_items.len()), "items": idx_items }
                ]
            },
            {
                "kind": "sql",
                "label": "迁移 SQL",
                "sql": migration_sql,
                "hint": format!("按目标表（{}.{}）的 {} 方言生成；点击「在新建查询中打开」可审阅后执行", target.schema, target.table, dialect)
            }
        ],
        "exports": [
            {
                "label": "导出迁移 SQL 脚本…",
                "fileName": format!("diff-{}-to-{}.sql", source.table, target.table),
                "ext": "sql",
                "content": migration_sql
            }
        ]
    })
}

fn main() {
    let mut input = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut input) {
        eprintln!("读取 stdin 失败：{e}");
        std::process::exit(1);
    }
    let req: Request = match serde_json::from_str(&input) {
        Ok(r) => r,
        Err(e) => {
            let err = serde_json::json!({ "ok": false, "error": format!("请求 JSON 无效：{e}"), "title": "表结构对比", "views": [] });
            let _ = io::stdout().write_all(err.to_string().as_bytes());
            return;
        }
    };
    let (Some(src), Some(dst)) = (req.data.source_table, req.data.target_table) else {
        let err = serde_json::json!({ "ok": false, "error": "缺少源表或目标表结构信息", "title": "表结构对比", "views": [] });
        let _ = io::stdout().write_all(err.to_string().as_bytes());
        return;
    };
    let target_dialect = dst.dialect.as_deref().unwrap_or(&req.dialect);
    let include_drops = req.options.get("includeDrops").and_then(Value::as_bool).unwrap_or(false);
    let out = diff_tables(&src, &dst, target_dialect, include_drops);
    let _ = io::stdout().write_all(out.to_string().as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_drop_index_before_create_index_and_handles_all_four_dialects() {
        let src = TableSnap {
            schema: "APP".into(),
            table: "USERS".into(),
            dialect: None,
            columns: vec![
                ColumnInfo { name: "ID".into(), data_type: "NUMBER(10)".into(), nullable: false, default_value: None, comment: None },
                ColumnInfo { name: "NAME".into(), data_type: "VARCHAR2(200)".into(), nullable: false, default_value: None, comment: Some("姓名".into()) },
                ColumnInfo { name: "EMAIL".into(), data_type: "VARCHAR2(120)".into(), nullable: true, default_value: None, comment: None },
            ],
            details: Some(TableDetails {
                indexes: vec![IndexInfo {
                    name: "IDX_NAME".into(),
                    columns: vec![IndexColumn { name: "LOWER(NAME)".into(), descending: false, expression: true }],
                    unique: true,
                    index_type: "NORMAL".into(),
                    constraint: None,
                }],
            }),
        };
        let dst = TableSnap {
            schema: "APP".into(),
            table: "USERS".into(),
            dialect: None,
            columns: vec![
                ColumnInfo { name: "ID".into(), data_type: "NUMBER(10)".into(), nullable: false, default_value: None, comment: None },
                ColumnInfo { name: "NAME".into(), data_type: "VARCHAR2(100)".into(), nullable: true, default_value: None, comment: None },
                ColumnInfo { name: "LEGACY".into(), data_type: "VARCHAR2(20)".into(), nullable: true, default_value: None, comment: None },
            ],
            details: Some(TableDetails {
                indexes: vec![IndexInfo {
                    name: "IDX_NAME".into(),
                    columns: vec![IndexColumn { name: "NAME".into(), descending: false, expression: false }],
                    unique: false,
                    index_type: "NORMAL".into(),
                    constraint: None,
                }],
            }),
        };

        for dialect in ["oracle", "postgres", "mysql", "mssql", "sqlite"] {
            let res = diff_tables(&src, &dst, dialect, true);
            assert_eq!(res["ok"], true);
            let sql = res["views"][1]["sql"].as_str().unwrap();
            let drop_pos = sql.find("DROP INDEX").expect("drop index emitted");
            let create_pos = sql.find("CREATE UNIQUE INDEX").expect("create index emitted");
            assert!(drop_pos < create_pos, "{dialect}: DROP INDEX must come before CREATE INDEX:\n{sql}");
            assert!(sql.contains("LOWER(NAME)"), "{dialect}: expression index must stay unquoted:\n{sql}");
            if dialect == "mssql" {
                assert!(sql.contains("ALTER TABLE [APP].[USERS] ADD [EMAIL]"), "mssql ADD must omit COLUMN:\n{sql}");
                assert!(sql.contains("DROP INDEX [IDX_NAME] ON [APP].[USERS];"), "mssql DROP INDEX needs ON table:\n{sql}");
            }
        }
    }

    #[test]
    fn emits_mssql_default_and_comment_modifications_never_falsely_empty() {
        let src = TableSnap {
            schema: "dbo".into(),
            table: "Orders".into(),
            dialect: Some("mssql".into()),
            columns: vec![
                ColumnInfo { name: "Status".into(), data_type: "NVARCHAR(20)".into(), nullable: false, default_value: Some("N'OPEN'".into()), comment: Some("order's status".into()) },
                ColumnInfo { name: "RetryCount".into(), data_type: "INT".into(), nullable: false, default_value: Some("3".into()), comment: None },
            ],
            details: None,
        };
        let dst = TableSnap {
            schema: "dbo".into(),
            table: "Orders".into(),
            dialect: Some("mssql".into()),
            columns: vec![
                ColumnInfo { name: "Status".into(), data_type: "NVARCHAR(20)".into(), nullable: false, default_value: None, comment: None },
                ColumnInfo { name: "RetryCount".into(), data_type: "INT".into(), nullable: false, default_value: Some("0".into()), comment: None },
            ],
            details: None,
        };

        let res = diff_tables(&src, &dst, "mssql", false);
        assert_eq!(res["ok"], true);
        let sql = res["views"][1]["sql"].as_str().unwrap();
        assert!(!sql.contains("无需迁移 SQL"), "migration SQL must not be falsely empty:\n{sql}");
        assert!(sql.contains("ADD CONSTRAINT [DF_Orders_Status] DEFAULT N'OPEN' FOR [Status];"), "got:\n{sql}");
        assert!(sql.contains("-- TODO: 请先删除旧默认约束后执行"), "replacing existing default must warn:\n{sql}");
        assert!(sql.contains("ADD CONSTRAINT [DF_Orders_RetryCount] DEFAULT 3 FOR [RetryCount];"), "got:\n{sql}");
        assert!(sql.contains("fn_listextendedproperty(N'MS_Description', N'SCHEMA', N'dbo', N'TABLE', N'Orders', N'COLUMN', N'Status')"), "got:\n{sql}");
        assert!(sql.contains("EXEC sp_updateextendedproperty N'MS_Description', N'order''s status'"), "single quotes must be escaped:\n{sql}");
        assert!(sql.contains("ELSE EXEC sp_addextendedproperty N'MS_Description', N'order''s status'"), "got:\n{sql}");
    }

    #[test]
    fn matches_columns_case_insensitively_across_oracle_and_mssql() {
        let src = TableSnap {
            schema: "HR".into(),
            table: "EMPLOYEES".into(),
            dialect: Some("oracle".into()),
            columns: vec![
                ColumnInfo { name: "ID".into(), data_type: "INT".into(), nullable: false, default_value: None, comment: None },
                ColumnInfo { name: "FULL_NAME".into(), data_type: "NVARCHAR(100)".into(), nullable: true, default_value: None, comment: None },
            ],
            details: None,
        };
        let dst = TableSnap {
            schema: "dbo".into(),
            table: "employees".into(),
            dialect: Some("mssql".into()),
            columns: vec![
                ColumnInfo { name: "id".into(), data_type: "INT".into(), nullable: false, default_value: None, comment: None },
                ColumnInfo { name: "full_name".into(), data_type: "NVARCHAR(50)".into(), nullable: true, default_value: None, comment: None },
            ],
            details: None,
        };

        let res = diff_tables(&src, &dst, "mssql", true);
        let sql = res["views"][1]["sql"].as_str().unwrap();
        assert!(!sql.contains("ADD [ID]"), "must not emit spurious ADD [ID]:\n{sql}");
        assert!(!sql.contains("DROP COLUMN [id]"), "must not emit spurious DROP [id]:\n{sql}");
        assert!(sql.contains("ALTER TABLE [dbo].[employees] ALTER COLUMN [full_name] NVARCHAR(100) NULL;"), "got:\n{sql}");
    }
}
