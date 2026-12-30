//! The authoritative schema description, generated from the migrations
//! themselves.
//!
//! A candidate database (live startup admission, backup, or restore) is judged
//! against the schema this build actually creates, never a hand-maintained
//! list of tables, views, columns, indexes, or triggers. The reference is
//! generated once per process by running [`super::run_migrations`] directly on
//! an isolated `Connection::open_in_memory()` (never recursively through
//! `inspect` or `admission` — `F14`).
//!
//! Columns come from `PRAGMA table_xinfo`, not `table_info`: SQLite documents
//! that `table_info` omits hidden columns (virtual tables) and generated
//! columns, which a database missing them would then pass.
//!
//! Constraints that no pragma exposes (CHECK, FOREIGN KEY, UNIQUE, collations,
//! defaults) are verified through the stored SQL, compared after whitespace
//! normalization that preserves whitespace inside all SQL quoted tokens
//! (`'...'`, `"..."`, `` `...` ``, `[...]`).

use super::{run_migrations_up_to, MigrationDef, MIGRATIONS};
use crate::core::logging::NullLogger;
use rusqlite::Connection;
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

/// A view, index, or trigger: its name and stored SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedShape {
  pub name: String,
  pub sql: String,
}

/// The schema this build's migrations create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceSchema {
  pub tables: Vec<TableShape>,
  pub views: Vec<NamedShape>,
  pub indexes: Vec<NamedShape>,
  pub triggers: Vec<NamedShape>,
}

/// Why a candidate database is not this build's schema. Typed so the caller
/// can name the exact missing, changed, or unexpected object instead of a bare
/// "invalid".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaMismatch {
  MissingTable(String),
  UnexpectedTable(String),
  TableDefinition(String),
  MissingColumn { table: String, column: String },
  ColumnDefinition { table: String, column: String },
  MissingView(String),
  UnexpectedView(String),
  ViewDefinition(String),
  MissingIndex(String),
  UnexpectedIndex(String),
  IndexDefinition(String),
  MissingTrigger(String),
  UnexpectedTrigger(String),
  TriggerDefinition(String),
}

impl std::fmt::Display for SchemaMismatch {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Self::MissingTable(table) => write!(f, "the required table '{table}' is missing"),
      Self::UnexpectedTable(table) => {
        write!(
          f,
          "the unexpected table '{table}' is not part of this build's schema"
        )
      }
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
      Self::MissingView(view) => write!(f, "the required view '{view}' is missing"),
      Self::UnexpectedView(view) => {
        write!(
          f,
          "the unexpected view '{view}' is not part of this build's schema"
        )
      }
      Self::ViewDefinition(view) => {
        write!(
          f,
          "the view '{view}' is not defined as this build defines it"
        )
      }
      Self::MissingIndex(index) => write!(f, "the required index '{index}' is missing"),
      Self::UnexpectedIndex(index) => {
        write!(
          f,
          "the unexpected index '{index}' is not part of this build's schema"
        )
      }
      Self::IndexDefinition(index) => {
        write!(
          f,
          "the index '{index}' is not defined as this build defines it"
        )
      }
      Self::MissingTrigger(trigger) => write!(f, "the required trigger '{trigger}' is missing"),
      Self::UnexpectedTrigger(trigger) => {
        write!(
          f,
          "the unexpected trigger '{trigger}' is not part of this build's schema"
        )
      }
      Self::TriggerDefinition(trigger) => {
        write!(
          f,
          "the trigger '{trigger}' is not defined as this build defines it"
        )
      }
    }
  }
}

static REFERENCE_PREFIXES: OnceLock<Result<Vec<ReferenceSchema>, String>> = OnceLock::new();

/// The latest schema this build creates, generated once and cached. `Err` only
/// when this build's own migrations fail, which is a programming error; the
/// caller refuses rather than guessing.
pub fn reference_schema() -> Result<&'static ReferenceSchema, String> {
  reference_schema_for_history(MIGRATIONS.len())
}

/// The historical (or current) reference schema for the first `applied_count`
/// migrations of [`MIGRATIONS`] (`1..=MIGRATIONS.len()`), generated once per
/// process through the same migration runner and cached.
pub fn reference_schema_for_history(
  applied_count: usize,
) -> Result<&'static ReferenceSchema, String> {
  if applied_count == 0 || applied_count > MIGRATIONS.len() {
    return Err(format!(
      "invalid historical migration count {applied_count} (registry has {})",
      MIGRATIONS.len()
    ));
  }
  let schemas = REFERENCE_PREFIXES
    .get_or_init(build_production_reference_schemas)
    .as_ref()
    .map_err(Clone::clone)?;
  schemas.get(applied_count - 1).ok_or_else(|| {
    format!(
      "reference schema for count {applied_count} is missing (cached {})",
      schemas.len()
    )
  })
}

/// Generates a reference schema for the first `applied_count` migrations of
/// `migrations` (`1..=migrations.len()`) by executing [`run_migrations_up_to`]
/// on an isolated in-memory SQLite database.
pub fn reference_schema_for_migrations(
  migrations: &[MigrationDef],
  applied_count: usize,
) -> Result<ReferenceSchema, String> {
  let mut conn = Connection::open_in_memory()
    .map_err(|err| format!("the reference schema database cannot be opened: {err}"))?;
  run_migrations_up_to(&mut conn, migrations, applied_count, &NullLogger)
    .map_err(|err| format!("the reference schema migrations failed: {err}"))?;
  describe(&conn).map_err(|err| format!("the reference schema cannot be described: {err}"))
}

fn build_production_reference_schemas() -> Result<Vec<ReferenceSchema>, String> {
  let mut schemas = Vec::with_capacity(MIGRATIONS.len());
  for count in 1..=MIGRATIONS.len() {
    schemas.push(reference_schema_for_migrations(MIGRATIONS, count)?);
  }
  Ok(schemas)
}

/// Reads the schema description of `conn`: every table (with all columns from
/// `table_xinfo`), every view, every explicit index, and every trigger.
/// Internal `sqlite_*` objects are SQLite's own bookkeeping, not this build's
/// schema.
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
  let mut views = Vec::new();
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
      "view" => views.push(NamedShape { name, sql }),
      "index" => indexes.push(NamedShape { name, sql }),
      "trigger" => triggers.push(NamedShape { name, sql }),
      _ => {}
    }
  }
  Ok(ReferenceSchema {
    tables,
    views,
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

/// Normalizes insignificant SQL whitespace outside quoted tokens while
/// preserving every character verbatim inside SQL single-quoted strings
/// (`'...'`), double-quoted identifiers (`"..."`), backtick-quoted identifiers
/// (`` `...` ``), and bracket-quoted identifiers (`[...]`).
///
/// Outside quoted tokens, runs of whitespace collapse to a single space and
/// spaces immediately adjacent to `(`, `)`, and `,` are removed.
pub(crate) fn normalize_sql(sql: &str) -> String {
  let mut out = String::with_capacity(sql.len());
  let mut chars = sql.chars().peekable();
  let mut pending_space = false;

  while let Some(ch) = chars.next() {
    match ch {
      '\'' | '"' | '`' => {
        if pending_space && !out.is_empty() && !matches!(out.chars().last(), Some('(' | ',')) {
          out.push(' ');
        }
        pending_space = false;
        out.push(ch);
        while let Some(inner) = chars.next() {
          out.push(inner);
          if inner == ch {
            if chars.peek() == Some(&ch) {
              out.push(chars.next().unwrap());
            } else {
              break;
            }
          }
        }
      }
      '[' => {
        if pending_space && !out.is_empty() && !matches!(out.chars().last(), Some('(' | ',')) {
          out.push(' ');
        }
        pending_space = false;
        out.push('[');
        for inner in chars.by_ref() {
          out.push(inner);
          if inner == ']' {
            break;
          }
        }
      }
      c if c.is_whitespace() => {
        pending_space = true;
      }
      '(' | ')' | ',' => {
        // Drop space before `)` and `,`; keep space before `(` only if the
        // preceding token wasn't whitespace-collapsed? Wait: match existing
        // behavior where `( `, ` )`, ` ,`, `, ` are removed, while keeping
        // `TABLE foo (` vs `TABLE foo(` consistent: existing code kept space
        // before `(` if present! Let's preserve space before `(` if
        // `pending_space` is true and previous char isn't `(` or `,`.
        if ch == '('
          && pending_space
          && !out.is_empty()
          && !matches!(out.chars().last(), Some('(' | ','))
        {
          out.push(' ');
        }
        pending_space = false;
        out.push(ch);
      }
      other => {
        if pending_space && !out.is_empty() && !matches!(out.chars().last(), Some('(' | ',')) {
          out.push(' ');
        }
        pending_space = false;
        out.push(other);
      }
    }
  }

  out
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
  for actual in &candidate.tables {
    if !reference
      .tables
      .iter()
      .any(|expected| expected.name == actual.name)
    {
      return Some(SchemaMismatch::UnexpectedTable(actual.name.clone()));
    }
  }

  for view in &reference.views {
    match candidate.views.iter().find(|other| other.name == view.name) {
      None => return Some(SchemaMismatch::MissingView(view.name.clone())),
      Some(actual) if normalize_sql(&actual.sql) != normalize_sql(&view.sql) => {
        return Some(SchemaMismatch::ViewDefinition(view.name.clone()))
      }
      Some(_) => {}
    }
  }
  for actual in &candidate.views {
    if !reference
      .views
      .iter()
      .any(|expected| expected.name == actual.name)
    {
      return Some(SchemaMismatch::UnexpectedView(actual.name.clone()));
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
  for actual in &candidate.indexes {
    if !reference
      .indexes
      .iter()
      .any(|expected| expected.name == actual.name)
    {
      return Some(SchemaMismatch::UnexpectedIndex(actual.name.clone()));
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
  for actual in &candidate.triggers {
    if !reference
      .triggers
      .iter()
      .any(|expected| expected.name == actual.name)
    {
      return Some(SchemaMismatch::UnexpectedTrigger(actual.name.clone()));
    }
  }
  None
}

/// Compares `conn`'s schema against the latest schema this build's migrations
/// create. Every required table, column, view, index, and trigger must be
/// present and defined identically, and no unexpected non-`sqlite_*` objects
/// may exist.
pub fn check_against_reference(conn: &Connection) -> Result<Option<SchemaMismatch>, String> {
  check_against_reference_for_history(conn, MIGRATIONS.len())
}

/// Compares `conn`'s schema against the historical (or current) reference
/// schema for the first `applied_count` migrations of [`MIGRATIONS`].
pub fn check_against_reference_for_history(
  conn: &Connection,
  applied_count: usize,
) -> Result<Option<SchemaMismatch>, String> {
  let reference = reference_schema_for_history(applied_count)?;
  let candidate =
    describe(conn).map_err(|err| format!("the database schema cannot be read: {err}"))?;
  Ok(compare(reference, &candidate))
}

/// Compares `conn`'s schema against the reference schema for the first
/// `applied_count` migrations of `migrations`. Uses the cached production
/// reference when `migrations` is [`MIGRATIONS`].
pub fn check_against_reference_with(
  conn: &Connection,
  migrations: &[MigrationDef],
  applied_count: usize,
) -> Result<Option<SchemaMismatch>, String> {
  if std::ptr::eq(migrations.as_ptr(), MIGRATIONS.as_ptr()) && migrations.len() == MIGRATIONS.len()
  {
    return check_against_reference_for_history(conn, applied_count);
  }
  let reference = reference_schema_for_migrations(migrations, applied_count)?;
  let candidate =
    describe(conn).map_err(|err| format!("the database schema cannot be read: {err}"))?;
  Ok(compare(&reference, &candidate))
}

#[cfg(test)]
#[path = "schema_tests.rs"]
mod tests;
