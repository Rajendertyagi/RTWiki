use super::*;

// ---------------------------------------------------------------------------
// Retention sweeps (service-level; Bun exposes no route)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn retention_reclaim_only_old_unreferenced_living() {
  let fx = make_fixture();
  let now = now_ms();
  let day = 24 * 60 * 60 * 1000;
  let old = iso_ms(now - 60 * day);
  let young = iso_ms(now - day);
  seed_attachment(
    &fx.worker,
    "orphan-old",
    "image/png",
    "image",
    None,
    Some("o.png"),
    Some(b"1234"),
    1,
    None,
    &old,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "orphan-young",
    "image/png",
    "image",
    None,
    Some("y.png"),
    Some(b"12"),
    1,
    None,
    &young,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "used-live",
    "image/png",
    "image",
    None,
    Some("u.png"),
    Some(b"u"),
    1,
    None,
    &old,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "used-binned",
    "image/png",
    "image",
    None,
    Some("b.png"),
    Some(b"b"),
    1,
    None,
    &old,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "used-revision",
    "image/png",
    "image",
    None,
    Some("r.png"),
    Some(b"r"),
    1,
    None,
    &old,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "orphan-unknown-age",
    "image/png",
    "image",
    None,
    Some("n.png"),
    Some(b"n"),
    1,
    None,
    "not-a-date",
  )
  .await;
  seed_page(
    &fx.worker,
    "p-live",
    &page_content_referencing(&["used-live"]),
    None,
  )
  .await;
  seed_page(
    &fx.worker,
    "p-binned",
    &page_content_referencing(&["used-binned"]),
    Some("2026-09-01T00:00:00.000Z"),
  )
  .await;
  seed_revision(
    &fx.worker,
    "rev1",
    "p-live",
    &page_content_referencing(&["used-revision"]),
    None,
  )
  .await;

  let found = find_unreferenced_attachments(&fx.worker, now)
    .await
    .expect("find");
  let mut found_ids: Vec<&str> = found.iter().map(|o| o.id.as_str()).collect();
  found_ids.sort();
  assert_eq!(
    found_ids,
    ["orphan-old", "orphan-unknown-age", "orphan-young"]
  );

  let result = reclaim_unreferenced_attachments(&fx.worker, DEFAULT_UNREFERENCED_MIN_AGE_MS, now)
    .await
    .expect("reclaim");
  assert_eq!(result.reclaimed, ["orphan-old"]);
  assert_eq!(result.bytes, 4);
  let mut too_young: Vec<&str> = result.too_young.iter().map(|o| o.id.as_str()).collect();
  too_young.sort();
  assert_eq!(too_young, ["orphan-unknown-age", "orphan-young"]);
  assert!(result.failed.is_empty());

  assert!(attachment_row(&fx.worker, "orphan-old").await.is_none());
  for kept in [
    "orphan-young",
    "used-live",
    "used-binned",
    "used-revision",
    "orphan-unknown-age",
  ] {
    assert!(
      attachment_row(&fx.worker, kept).await.is_some(),
      "{kept} kept"
    );
  }

  // Unknown age is never reclaimable, even at a zero threshold.
  let result = reclaim_unreferenced_attachments(&fx.worker, 0, now)
    .await
    .expect("reclaim 0");
  assert_eq!(result.reclaimed, ["orphan-young"]);
  assert_eq!(result.too_young.len(), 1);
  assert_eq!(result.too_young[0].id, "orphan-unknown-age");
  assert_eq!(result.too_young[0].age_since_upload_ms, None);
}

#[tokio::test]
async fn retention_purge_expired_trashed_respects_references_and_boundary() {
  let fx = make_fixture();
  let now = now_ms();
  let day = 24 * 60 * 60 * 1000;
  let cutoff = now - TRASHED_ATTACHMENT_RETENTION_DAYS * day;
  let expired = iso_ms(cutoff - 1);
  let at_cutoff = iso_ms(cutoff);
  let recent = iso_ms(now - day);
  let created = "2026-01-01T00:00:00.000Z";

  seed_attachment(
    &fx.worker,
    "purge-me",
    "image/png",
    "image",
    None,
    Some("p.png"),
    Some(b"12345"),
    1,
    Some(&expired),
    created,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "at-boundary",
    "image/png",
    "image",
    None,
    Some("b.png"),
    Some(b"b"),
    1,
    Some(&at_cutoff),
    created,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "too-young",
    "image/png",
    "image",
    None,
    Some("y.png"),
    Some(b"y"),
    1,
    Some(&recent),
    created,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "bad-date",
    "image/png",
    "image",
    None,
    Some("d.png"),
    Some(b"d"),
    1,
    Some("garbage"),
    created,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "page-ref",
    "image/png",
    "image",
    None,
    Some("pr.png"),
    Some(b"p"),
    1,
    Some(&expired),
    created,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "rev-ref",
    "image/png",
    "image",
    None,
    Some("rr.png"),
    Some(b"r"),
    1,
    Some(&expired),
    created,
  )
  .await;
  seed_attachment(
    &fx.worker,
    "still-living",
    "image/png",
    "image",
    None,
    Some("l.png"),
    Some(b"l"),
    1,
    None,
    created,
  )
  .await;
  seed_page(
    &fx.worker,
    "p1",
    &page_content_referencing(&["page-ref"]),
    None,
  )
  .await;
  seed_revision(
    &fx.worker,
    "rev1",
    "p1",
    &page_content_referencing(&["rev-ref"]),
    None,
  )
  .await;

  let result =
    purge_expired_trashed_attachments(&fx.worker, now, TRASHED_ATTACHMENT_RETENTION_DAYS)
      .await
      .expect("purge");
  assert_eq!(result.purged, ["purge-me"]);
  assert_eq!(result.bytes, 5);
  let retained: Vec<(&str, TrashedRetentionReason)> = result
    .retained
    .iter()
    .map(|r| (r.id.as_str(), r.reason))
    .collect();
  assert!(
    retained.contains(&("at-boundary", TrashedRetentionReason::Young)),
    "{retained:?}"
  );
  assert!(
    retained.contains(&("too-young", TrashedRetentionReason::Young)),
    "{retained:?}"
  );
  assert!(
    retained.contains(&("bad-date", TrashedRetentionReason::Young)),
    "{retained:?}"
  );
  assert!(
    retained.contains(&("page-ref", TrashedRetentionReason::PageReference)),
    "{retained:?}"
  );
  assert!(
    retained.contains(&("rev-ref", TrashedRetentionReason::RevisionReference)),
    "{retained:?}"
  );

  assert!(attachment_row(&fx.worker, "purge-me").await.is_none());
  for kept in [
    "at-boundary",
    "too-young",
    "bad-date",
    "page-ref",
    "rev-ref",
    "still-living",
  ] {
    assert!(
      attachment_row(&fx.worker, kept).await.is_some(),
      "{kept} kept"
    );
  }
  // The purge logs its permanent_delete inside the same transaction.
  assert_eq!(
    count_ops(&fx.worker, "attachment.permanent_delete", "purge-me").await,
    1
  );
}
