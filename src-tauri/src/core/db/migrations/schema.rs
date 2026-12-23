//! The authoritative schema description, generated from the migrations
//! themselves.
//!
//! A backup is judged against the schema this build actually creates, never a
//! hand-maintained list of tables, columns, indexes or triggers. The reference
//! is generated once per process by running [`super::run_migrations`] on an
//! isolated in-memory database, so a future `001_initial` baseline
//! consolidation changes the reference automatically: it is the same migration
//! code the application runs.
//!
//! Columns come from `PRAGMA table_xinfo`, not `table_info`: SQLite documents
//! that `table_info` omits hidden columns (virtual tables) and generated
//! columns, which a backup missing them would then pass.
//!
//! Constraints that no pragma exposes (CHECK, FOREIGN KEY, UNIQUE, collations,
//! defaults) are verified through the stored `CREATE TABLE` SQL, compared after
//! whitespace normalization.

use super::run_migrations;
use crate::core::logging::NullLogger;
use rusqlite::Connection;
use std::path::Path;
use std::sync::OnceLock;

/// One column as `PRAGMA table_xinfo` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnShape {
  pub name: String,
  pub declared_type: String,
  pub not_null: bool,
  pub default_value: Option<String>,
  pub primary_key: i64,
  /// 0 = ordinary, 1 = hidden (virtual tables), 2 = generated virtual,
  /// 3 = generated stored.
  pub hidden: i64,
}

/// One table's full shape: every column and the stored `CREATE TABLE` SQL,
/// which is where the constraints live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableShape {
  pub name: String,
  pub sql: String,
  pub columns: Vec<ColumnShape>,
}

/// An index or trigger: its name and stored SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedShape {
  pub name: String,
  pub sql: String,
}

/// The schema this build's migrations create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceSchema {
  pub tables: Vec<TableShape>,
  pub indexes: Vec<NamedShape>,
  pub triggers: Vec<NamedShape>,
}

/// Why a candidate database is not this build's schema. Typed so the caller
/// can name the exact missing or changed object instead of a bare "invalid".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaMismatch {
  MissingTable(String),
  TableDefinition(String),
  MissingColumn { table: String, column: String },
  ColumnDefinition { table: String, column: String },
  MissingIndex(String),
  IndexDefinition(String),
  MissingTrigger(String),
  TriggerDefinition(String),
}

impl std::fmt::Display for SchemaMismatch {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::MissingTable(table) => write!(f, "the required table '{table}' is missing"),
      Self::TableDefinition(table) => {
        write!(
          f,
          "the table '{table}' is not defined as this build defines it"
        )
      }
      Self::MissingColumn { table, column } => {
        write!(f, "the required column '{table}.{column}' is missing")
      }
      Self::ColumnDefinition { table, column } => {
        write!(
          f,
          "the column '{table}.{column}' is not defined as this build defines it"
        )
      }
      Self::MissingIndex(index) => write!(f, "the required index '{index}' is missing"),
      Self::IndexDefinition(index) => {
        write!(
          f,
          "the index '{index}' is not defined as this build defines it"
        )
      }
      Self::MissingTrigger(trigger) => write!(f, "the required trigger '{trigger}' is missing"),
      Self::TriggerDefinition(trigger) => {
        write!(
          f,
          "the trigger '{trigger}' is not defined as this build defines it"
        )
      }
    }
  }
}

static REFERENCE: OnceLock<Result<ReferenceSchema, String>> = OnceLock::new();

/// The schema this build creates, generated once and cached. `Err` only when
/// this build's own migrations fail, which is a programming error; the caller
/// refuses rather than guessing.
pub fn reference_schema() -> Result<&'static ReferenceSchema, String> {
  REFERENCE
    .get_or_init(build_reference_schema)
    .as_ref()
    .map_err(Clone::clone)
}

fn build_reference_schema() -> Result<ReferenceSchema, String> {
  let mut conn = Connection::open_in_memory()
    .map_err(|err| format!("the reference schema database cannot be opened: {err}"))?;
  // A fresh database has no attachment rows, so the directory is never read;
  // the migration code only joins it to a pending row's stored name.
  run_migrations(&mut conn, Path::new(""), &NullLogger)
    .map_err(|err| format!("the reference schema migrations failed: {err}"))?;
  describe(&conn).map_err(|err| format!("the reference schema cannot be described: {err}"))
}

/// Reads the schema description of `conn`: every table (with all columns from
/// `table_xinfo`), every explicit index and every trigger. Internal
/// `sqlite_*` objects are SQLite's own bookkeeping, not this build's schema.
fn describe(conn: &Connection) -> rusqlite::Result<ReferenceSchema> {
  let mut stmt = conn.prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")?;
  let rows = stmt.query_map([], |row| {
    Ok((
      row.get::<_, String>(0)?,
      row.get::<_, String>(1)?,
      row.get::<_, Option<String>>(2)?,
    ))
  })?;
  let mut tables = Vec::new();
  let mut indexes = Vec::new();
  let mut triggers = Vec::new();
  for row in rows {
    let (kind, name, sql) = row?;
    if name.starts_with("sqlite_") {
      continue;
    }
    // Auto-indexes have no SQL and are implied by the table's constraints.
    let Some(sql) = sql else {
      continue;
    };
    match kind.as_str() {
      "table" => tables.push(TableShape {
        columns: table_columns(conn, &name)?,
        name,
        sql,
      }),
      "index" => indexes.push(NamedShape { name, sql }),
      "trigger" => triggers.push(NamedShape { name, sql }),
      _ => {}
    }
  }
  Ok(ReferenceSchema {
    tables,
    indexes,
    triggers,
  })
}

fn table_columns(conn: &Connection, table: &str) -> rusqlite::Result<Vec<ColumnShape>> {
  let quoted = format!("\"{}\"", table.replace('"', "\"\""));
  let mut stmt = conn.prepare(&format!("PRAGMA table_xinfo({quoted})"))?;
  let rows = stmt.query_map([], |row| {
    Ok(ColumnShape {
      name: row.get(1)?,
      declared_type: row.get(2)?,
      not_null: row.get::<_, i64>(3)? != 0,
      default_value: row.get(4)?,
      primary_key: row.get(5)?,
      hidden: row.get(6)?,
    })
  })?;
  rows.collect()
}

/// Whitespace differences are not schema differences; everything else
/// (names, types, constraints, defaults, clause order) is. Collapsing runs of
/// whitespace is not enough - SQLite's stored SQL keeps the original spacing
/// around punctuation - so spaces around `(`, `)` and `,` are dropped too.
fn normalize_sql(sql: &str) -> String {
  let collapsed = sql.split_whitespace().collect::<Vec<_>>().join(" ");
  collapsed
    .replace("( ", "(")
    .replace(" )", ")")
    .replace(" ,", ",")
    .replace(", ", ",")
}

fn compare(reference: &ReferenceSchema, candidate: &ReferenceSchema) -> Option<SchemaMismatch> {
  for table in &reference.tables {
    let Some(actual) = candidate
      .tables
      .iter()
      .find(|other| other.name == table.name)
    else {
      return Some(SchemaMismatch::MissingTable(table.name.clone()));
    };
    if normalize_sql(&actual.sql) != normalize_sql(&table.sql) {
      return Some(SchemaMismatch::TableDefinition(table.name.clone()));
    }
    for (index, expected) in table.columns.iter().enumerate() {
      match actual.columns.get(index) {
        None => {
          return Some(SchemaMismatch::MissingColumn {
            table: table.name.clone(),
            column: expected.name.clone(),
          })
        }
        Some(found) if found.name != expected.name => {
          return Some(SchemaMismatch::MissingColumn {
            table: table.name.clone(),
            column: expected.name.clone(),
          })
        }
        Some(found) if found != expected => {
          return Some(SchemaMismatch::ColumnDefinition {
            table: table.name.clone(),
            column: expected.name.clone(),
          })
        }
        Some(_) => {}
      }
    }
    if let Some(extra) = actual.columns.get(table.columns.len()) {
      return Some(SchemaMismatch::ColumnDefinition {
        table: table.name.clone(),
        column: extra.name.clone(),
      });
    }
  }
  for index in &reference.indexes {
    match candidate
      .indexes
      .iter()
      .find(|other| other.name == index.name)
    {
      None => return Some(SchemaMismatch::MissingIndex(index.name.clone())),
      Some(actual) if normalize_sql(&actual.sql) != normalize_sql(&index.sql) => {
        return Some(SchemaMismatch::IndexDefinition(index.name.clone()))
      }
      Some(_) => {}
    }
  }
  for trigger in &reference.triggers {
    match candidate
      .triggers
      .iter()
      .find(|other| other.name == trigger.name)
    {
      None => return Some(SchemaMismatch::MissingTrigger(trigger.name.clone())),
      Some(actual) if normalize_sql(&actual.sql) != normalize_sql(&trigger.sql) => {
        return Some(SchemaMismatch::TriggerDefinition(trigger.name.clone()))
      }
      Some(_) => {}
    }
  }
  None
}

/// Compares `conn`'s schema against the one this build's migrations create.
/// Every required table, column, index and trigger must be present and
/// defined identically.
pub fn check_against_reference(conn: &Connection) -> Result<Option<SchemaMismatch>, String> {
  let reference = reference_schema()?;
  let candidate =
    describe(conn).map_err(|err| format!("the database schema cannot be read: {err}"))?;
  Ok(compare(reference, &candidate))
}

#[cfg(test)]
mod tests {
  use super::*;

  fn column(name: &str, declared_type: &str) -> ColumnShape {
    ColumnShape {
      name: name.to_string(),
      declared_type: declared_type.to_string(),
      not_null: false,
      default_value: None,
      primary_key: 0,
      hidden: 0,
    }
  }

  fn table(name: &str, sql: &str, columns: Vec<ColumnShape>) -> TableShape {
    TableShape {
      name: name.to_string(),
      sql: sql.to_string(),
      columns,
    }
  }

  fn reference() -> ReferenceSchema {
    ReferenceSchema {
      tables: vec![table(
        "pages",
        "CREATE TABLE pages (id TEXT PRIMARY KEY, title TEXT)",
        vec![column("id", "TEXT"), column("title", "TEXT")],
      )],
      indexes: vec![NamedShape {
        name: "idx_pages_title".to_string(),
        sql: "CREATE INDEX idx_pages_title ON pages(title)".to_string(),
      }],
      triggers: vec![NamedShape {
        name: "pages_guard".to_string(),
        sql: "CREATE TRIGGER pages_guard BEFORE INSERT ON pages BEGIN SELECT 1; END".to_string(),
      }],
    }
  }

  #[test]
  fn an_identical_schema_matches() {
    assert_eq!(compare(&reference(), &reference()), None);
  }

  #[test]
  fn whitespace_is_not_a_schema_difference() {
    let mut candidate = reference();
    candidate.tables[0].sql =
      "CREATE TABLE pages (\n  id TEXT PRIMARY KEY,\n  title TEXT\n)".to_string();
    assert_eq!(compare(&reference(), &candidate), None);
  }

  #[test]
  fn a_dropped_object_is_named() {
    let mut missing_table = reference();
    missing_table.tables.clear();
    assert_eq!(
      compare(&reference(), &missing_table),
      Some(SchemaMismatch::MissingTable("pages".to_string()))
    );

    let mut missing_column = reference();
    missing_column.tables[0].columns.pop();
    assert_eq!(
      compare(&reference(), &missing_column),
      Some(SchemaMismatch::MissingColumn {
        table: "pages".to_string(),
        column: "title".to_string(),
      })
    );

    let mut missing_index = reference();
    missing_index.indexes.clear();
    assert_eq!(
      compare(&reference(), &missing_index),
      Some(SchemaMismatch::MissingIndex("idx_pages_title".to_string()))
    );

    let mut missing_trigger = reference();
    missing_trigger.triggers.clear();
    assert_eq!(
      compare(&reference(), &missing_trigger),
      Some(SchemaMismatch::MissingTrigger("pages_guard".to_string()))
    );
  }

  #[test]
  fn a_changed_definition_is_refused() {
    let mut changed = reference();
    changed.tables[0].sql = "CREATE TABLE pages (id TEXT PRIMARY KEY)".to_string();
    assert_eq!(
      compare(&reference(), &changed),
      Some(SchemaMismatch::TableDefinition("pages".to_string()))
    );

    let mut changed_column = reference();
    changed_column.tables[0].columns[1].default_value = Some("'untitled'".to_string());
    assert_eq!(
      compare(&reference(), &changed_column),
      Some(SchemaMismatch::ColumnDefinition {
        table: "pages".to_string(),
        column: "title".to_string(),
      })
    );

    let mut changed_index = reference();
    changed_index.indexes[0].sql =
      "CREATE UNIQUE INDEX idx_pages_title ON pages(title)".to_string();
    assert_eq!(
      compare(&reference(), &changed_index),
      Some(SchemaMismatch::IndexDefinition(
        "idx_pages_title".to_string()
      ))
    );

    let mut changed_trigger = reference();
    changed_trigger.triggers[0].sql =
      "CREATE TRIGGER pages_guard BEFORE UPDATE ON pages BEGIN SELECT 1; END".to_string();
    assert_eq!(
      compare(&reference(), &changed_trigger),
      Some(SchemaMismatch::TriggerDefinition("pages_guard".to_string()))
    );
  }

  /// The reference is generated from the real migration list, not a hand
  /// list: it contains the objects the migrations create and it is stable
  /// across calls (OnceLock).
  #[test]
  fn the_reference_comes_from_the_real_migrations_and_is_cached() {
    let first = reference_schema().expect("the reference schema builds");
    let second = reference_schema().expect("cached");
    assert!(std::ptr::eq(first, second), "generated once per process");
    for required in ["pages", "attachments", "settings", "_migrations"] {
      assert!(
        first.tables.iter().any(|table| table.name == required),
        "the reference is missing {required}"
      );
    }
    assert!(
      first
        .indexes
        .iter()
        .any(|index| index.name == "idx_pages_parent_position"),
      "the reference carries the migrations' indexes"
    );
  }
}
