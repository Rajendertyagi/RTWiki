  use super::*;

  /// A failed `COMMIT` (here: a deferred foreign key checked at commit
  /// time, no fault injection needed) must roll back so the connection
  /// is not left inside a transaction, and must stay usable.
  #[test]
  fn commit_failure_rolls_back_and_leaves_connection_usable() {
    let mut conn = Connection::open_in_memory().expect("in-memory connection");
    conn
      .execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE parent (id TEXT PRIMARY KEY);
         CREATE TABLE child (
           id TEXT PRIMARY KEY,
           parent_id TEXT REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED
         );",
      )
      .expect("schema");

    let result: PageResult<()> = with_immediate_tx(&mut conn, |c| {
      c.execute("INSERT INTO child VALUES ('c1', 'missing')", [])?;
      Ok(())
    });
    assert!(result.is_err(), "deferred FK violation must fail the COMMIT");
    assert!(
      conn.is_autocommit(),
      "connection must not be left inside a transaction after a failed COMMIT"
    );

    // The rolled-back row is gone and the connection accepts new work.
    let child_count: i64 = conn
      .query_row("SELECT COUNT(*) FROM child", [], |row| row.get(0))
      .expect("count after rollback");
    assert_eq!(child_count, 0);
    conn
      .execute("INSERT INTO parent VALUES ('p1')", [])
      .expect("insert parent after rollback");
    conn
      .execute("INSERT INTO child VALUES ('c1', 'p1')", [])
      .expect("insert child after rollback");
  }

  /// The ordinary error path still rolls back (existing tx behaviour).
  #[test]
  fn closure_error_rolls_back() {    let mut conn = Connection::open_in_memory().expect("in-memory connection");
    conn
      .execute_batch("CREATE TABLE t (id TEXT PRIMARY KEY);")
      .expect("schema");
    let result: PageResult<()> = with_immediate_tx(&mut conn, |c| {
      c.execute("INSERT INTO t VALUES ('x')", [])?;
      Err(PageError::Validation("boom".to_string()))
    });
    assert!(result.is_err());
    assert!(conn.is_autocommit());
    let count: i64 = conn
      .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
      .expect("count after rollback");
    assert_eq!(count, 0);
  }

  /// A panic inside the closure is contained: the helper rolls back
  /// before re-raising, so the connection is not left inside a
  /// transaction and no partial row survives.
  #[test]
  fn panic_rolls_back_before_unwinding() {
    let mut conn = Connection::open_in_memory().expect("in-memory connection");
    conn
      .execute_batch("CREATE TABLE t (id TEXT PRIMARY KEY);")
      .expect("schema");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      let _: PageResult<()> = with_immediate_tx(&mut conn, |c| {
        c.execute("INSERT INTO t VALUES ('x')", [])?;
        panic!("boom inside the transaction");
      });
    }));
    assert!(result.is_err(), "the panic must be re-raised");
    assert!(
      conn.is_autocommit(),
      "connection must not be left inside a transaction after an unwind"
    );
    let count: i64 = conn
      .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
      .expect("count after rollback");
    assert_eq!(count, 0);
  }
