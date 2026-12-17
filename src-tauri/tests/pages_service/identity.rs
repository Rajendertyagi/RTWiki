use super::*;

#[tokio::test]
async fn update_icon_color_null_clears_omitted_leaves_value_sets() {
  let _guard = MIGRATION_LOCK.lock().await;
  let temp = TempDir::new();
  let worker = start_worker(&temp).await;

  let mut input = create_input("Ident", PageType::Rich, &rich_doc("x"));
  input.icon = Some(NoteIcon::Star);
  input.color = Some(NoteColor::Teal);
  let page = service::create_page(&worker, &input).await.expect("create");

  // Omitted identity + a title change: identity untouched.
  let upd: UpdatePageInput =
    serde_json::from_str(r#"{"version":1,"title":"Renamed"}"#).expect("omitted parses");
  let after = service::update_page(&worker, &page.id, &upd, None)
    .await
    .expect("omitted update")
    .expect("updated");
  assert_eq!(after.title, "Renamed");
  assert_eq!(
    after.icon,
    Some(NoteIcon::Star),
    "omitted icon leaves it untouched"
  );
  assert_eq!(
    after.color,
    Some(NoteColor::Teal),
    "omitted colour leaves it untouched"
  );
  assert_eq!(after.version, 2);

  // JSON null clears the icon only.
  let upd: UpdatePageInput =
    serde_json::from_str(r#"{"version":2,"icon":null}"#).expect("null icon parses");
  let after = service::update_page(&worker, &page.id, &upd, None)
    .await
    .expect("null update")
    .expect("updated");
  assert_eq!(after.icon, None, "JSON null clears the icon");
  assert_eq!(after.color, Some(NoteColor::Teal), "colour untouched");
  assert_eq!(after.version, 3);

  // A value sets the icon; JSON null clears the colour.
  let upd: UpdatePageInput = serde_json::from_str(r#"{"version":3,"icon":"rocket","color":null}"#)
    .expect("set/clear parses");
  let after = service::update_page(&worker, &page.id, &upd, None)
    .await
    .expect("set/clear update")
    .expect("updated");
  assert_eq!(after.icon, Some(NoteIcon::Rocket));
  assert_eq!(after.color, None, "JSON null clears the colour");
  assert_eq!(after.version, 4);

  // A colour value sets it; the icon stays as set.
  let upd: UpdatePageInput =
    serde_json::from_str(r#"{"version":4,"color":"red"}"#).expect("colour value parses");
  let after = service::update_page(&worker, &page.id, &upd, None)
    .await
    .expect("colour update")
    .expect("updated");
  assert_eq!(after.icon, Some(NoteIcon::Rocket));
  assert_eq!(after.color, Some(NoteColor::Red));
  assert_eq!(after.version, 5);

  shutdown(worker).await;
}
