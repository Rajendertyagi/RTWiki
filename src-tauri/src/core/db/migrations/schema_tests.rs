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
    views: vec![NamedShape {
      name: "active_pages".to_string(),
      sql: "CREATE VIEW active_pages AS SELECT id FROM pages".to_string(),
    }],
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
fn whitespace_outside_quotes_is_not_a_schema_difference() {
  let mut candidate = reference();
  candidate.tables[0].sql =
    "CREATE TABLE pages (\n  id TEXT PRIMARY KEY,\n  title TEXT\n)".to_string();
  assert_eq!(compare(&reference(), &candidate), None);
}

#[test]
fn whitespace_inside_all_sql_quoted_tokens_is_preserved() {
  assert_ne!(
    normalize_sql("CREATE TABLE t (a TEXT DEFAULT 'a, b')"),
    normalize_sql("CREATE TABLE t (a TEXT DEFAULT 'a,b')"),
    "single-quoted string whitespace must be preserved"
  );
  assert_ne!(
    normalize_sql("CREATE TABLE t (\"col  one\" TEXT)"),
    normalize_sql("CREATE TABLE t (\"col one\" TEXT)"),
    "double-quoted identifier whitespace must be preserved"
  );
  assert_ne!(
    normalize_sql("CREATE TABLE t (`col  one` TEXT)"),
    normalize_sql("CREATE TABLE t (`col one` TEXT)"),
    "backtick-quoted identifier whitespace must be preserved"
  );
  assert_ne!(
    normalize_sql("CREATE TABLE t ([col  one] TEXT)"),
    normalize_sql("CREATE TABLE t ([col one] TEXT)"),
    "bracket-quoted identifier whitespace must be preserved"
  );
  // Escaped quotes inside literals stay intact.
  assert_eq!(
    normalize_sql("CREATE TABLE t (\n  a TEXT DEFAULT 'it''s ( ok , now )'\n)"),
    "CREATE TABLE t (a TEXT DEFAULT 'it''s ( ok , now )')"
  );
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

  let mut missing_view = reference();
  missing_view.views.clear();
  assert_eq!(
    compare(&reference(), &missing_view),
    Some(SchemaMismatch::MissingView("active_pages".to_string()))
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
fn unexpected_extra_objects_are_refused() {
  let mut extra_table = reference();
  extra_table.tables.push(table(
    "rogue",
    "CREATE TABLE rogue (id TEXT)",
    vec![column("id", "TEXT")],
  ));
  assert_eq!(
    compare(&reference(), &extra_table),
    Some(SchemaMismatch::UnexpectedTable("rogue".to_string()))
  );

  let mut extra_view = reference();
  extra_view.views.push(NamedShape {
    name: "rogue_view".to_string(),
    sql: "CREATE VIEW rogue_view AS SELECT 1".to_string(),
  });
  assert_eq!(
    compare(&reference(), &extra_view),
    Some(SchemaMismatch::UnexpectedView("rogue_view".to_string()))
  );

  let mut extra_index = reference();
  extra_index.indexes.push(NamedShape {
    name: "idx_rogue".to_string(),
    sql: "CREATE INDEX idx_rogue ON pages(id)".to_string(),
  });
  assert_eq!(
    compare(&reference(), &extra_index),
    Some(SchemaMismatch::UnexpectedIndex("idx_rogue".to_string()))
  );

  let mut extra_trigger = reference();
  extra_trigger.triggers.push(NamedShape {
    name: "trg_rogue".to_string(),
    sql: "CREATE TRIGGER trg_rogue AFTER INSERT ON pages BEGIN SELECT 1; END".to_string(),
  });
  assert_eq!(
    compare(&reference(), &extra_trigger),
    Some(SchemaMismatch::UnexpectedTrigger("trg_rogue".to_string()))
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

  let mut changed_view = reference();
  changed_view.views[0].sql = "CREATE VIEW active_pages AS SELECT title FROM pages".to_string();
  assert_eq!(
    compare(&reference(), &changed_view),
    Some(SchemaMismatch::ViewDefinition("active_pages".to_string()))
  );

  let mut changed_index = reference();
  changed_index.indexes[0].sql = "CREATE UNIQUE INDEX idx_pages_title ON pages(title)".to_string();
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
