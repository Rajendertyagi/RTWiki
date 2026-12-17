use super::*;

// ---------------------------------------------------------------------------
// Markers and startup order
// ---------------------------------------------------------------------------

/// Seeds one row for each startup pass to act on: an expired operation and
/// revision (prune), an expired trashed attachment nothing references
/// (purge), and an old living attachment nothing references (reclaim).
async fn seed_expired_data(worker: &DbWorker) {
  worker
    .submit(|conn| {
      conn.execute_batch(
        "INSERT INTO pages (id, title, content, page_type, parent_id, position)
         VALUES ('p-retention', 'Retention', 'body text', 'rich', NULL, 0);
         INSERT INTO operation_log (id, operation_kind, target_page_id, status, created_at)
         VALUES ('op-old', 'page.update', 'p-retention', 'applied', '2000-01-01T00:00:00.000Z');
         INSERT INTO page_revisions (id, page_id, version, title, content, page_type, parent_id, position, capture_kind, captured_at, created_at)
         VALUES ('r-new', 'p-retention', 2, 'Retention', 'body text', 'rich', NULL, 0, 'update', '2026-12-16T00:00:00.000Z', '2026-12-16T00:00:00.000Z');
         INSERT INTO page_revisions (id, page_id, version, title, content, page_type, parent_id, position, capture_kind, captured_at, created_at)
         VALUES ('r-old', 'p-retention', 1, 'Retention', 'body text', 'rich', NULL, 0, 'update', '2000-01-01T00:00:00.000Z', '2000-01-01T00:00:00.000Z');
         INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, data, bytes_stored, kind, deleted_at)
         VALUES ('trash1', 'image/png', 4, 't.png', 'c1', '2000-01-01T00:00:00.000Z', x'01020304', 1, 'image', '2000-01-01T00:00:00.000Z');
         INSERT INTO attachments (id, mime_type, byte_size, original_name, checksum, created_at, data, bytes_stored, kind, deleted_at)
         VALUES ('orphan1', 'image/png', 4, 'o.png', 'c2', '2000-01-01T00:00:00.000Z', x'05060708', 1, 'image', NULL);",
      )?;
      Ok(())
    })
    .await
    .expect("seed expired data");
}

#[tokio::test]
async fn startup_runs_sweep_recovery_reclaim_schedule_in_order_and_creates_no_marker() {
  let fx = make_fixture();
  std::fs::create_dir_all(fx.data_dir().join("backups")).expect("backups");
  std::fs::write(
    partial_path_for(&fx.data_dir(), BackupSlot::Daily),
    "left from a crash",
  )
  .expect("partial");
  seed_expired_data(&fx.worker).await;

  let outcome = Lifecycle::start(fx.options(free_port()))
    .await
    .expect("start");
  let StartupOutcome::Started { lifecycle, report } = outcome else {
    panic!("expected a started lifecycle");
  };
  assert_eq!(report.partial_backups_removed, 1);
  // Each pass really ran, in the documented pairing: prune before purge.
  assert_eq!(report.operations_pruned, 1);
  assert_eq!(report.revisions_pruned, 1);
  assert_eq!(report.trashed_attachments_purged, 1);
  assert_eq!(report.attachments_reclaimed, 1);
  assert!(report.schedule_started);
  assert!(!report.recovery_failed);
  assert!(!report.reclaim_failed);
  assert!(!report.previous_run_unclean);

  let surviving: Vec<String> = fx
    .worker
    .submit(|conn| {
      let mut stmt = conn.prepare("SELECT id FROM attachments ORDER BY id")?;
      let rows = stmt
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
      Ok(rows)
    })
    .await
    .expect("attachments");
  assert_eq!(
    surviving,
    Vec::<String>::new(),
    "purge and reclaim both acted"
  );
  let old_revision_gone: i64 = fx
    .worker
    .submit(|conn| {
      Ok(conn.query_row(
        "SELECT count(*) FROM page_revisions WHERE id = 'r-old'",
        [],
        |row| row.get(0),
      )?)
    })
    .await
    .expect("revision count");
  assert_eq!(old_revision_gone, 0, "the expired revision was pruned");

  // The documented order is the executed order.
  let order = [
    "sweep_partial_backups",
    "recovery_prune",
    "reclaim_attachments",
    "backup_schedule",
  ];
  let positions: Vec<usize> = order
    .iter()
    .map(|step| {
      fx.logger
        .position(step)
        .unwrap_or_else(|| panic!("step {step} not logged: {:?}", fx.logger.lines()))
    })
    .collect();
  assert!(
    positions.windows(2).all(|pair| pair[0] < pair[1]),
    "{positions:?}"
  );

  // Bun creates the clean-exit marker only after the server is healthy; the
  // headless lifecycle has no listener, so start() must not create it.
  assert!(!fx.marker().exists());
  assert!(lifecycle.mark_listener_ready());
  assert!(fx.marker().exists());
  assert_eq!(fx.logger.count("|server_healthy|"), 1);
}

#[tokio::test]
async fn an_unclean_previous_run_is_reported_once_then_cleared() {
  let fx = make_fixture();
  markers::create_clean_exit_marker(&fx.data_dir());
  assert!(markers::previous_run_was_unclean(&fx.data_dir()));

  let outcome = Lifecycle::start(fx.options(free_port()))
    .await
    .expect("start");
  let StartupOutcome::Started { report, .. } = outcome else {
    panic!("expected start");
  };
  assert!(report.previous_run_unclean);
  assert!(!fx.marker().exists(), "reported once, then cleared");
  assert_eq!(fx.logger.count("|startup_unclean_previous_run|"), 1);

  let outcome = Lifecycle::start(fx.options(free_port()))
    .await
    .expect("start again");
  let StartupOutcome::Started { report, .. } = outcome else {
    panic!("expected start");
  };
  assert!(
    !report.previous_run_unclean,
    "not repeated by the next start"
  );
}
