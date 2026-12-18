use super::*;
use rtwiki_lib::features::settings::repo::{AppearanceSettings, DesktopSettings};

// ---------------------------------------------------------------------------
// Atomic partial merges: read-current, merge, validate and write are one job
// ---------------------------------------------------------------------------

/// Two overlapping partial updates each merge against the *stored* value at
/// the moment their single DB job runs, so neither can overwrite the other's
/// field with a stale read. The worker serialises the jobs; the final pair
/// must carry both updates whichever order they ran in.
#[tokio::test]
async fn concurrent_desktop_merges_do_not_clobber() {
  let fx = make_fixture();
  let (first, second) = tokio::join!(
    settings_service::merge_desktop_settings(&fx.worker, Some("minimize".to_string()), None),
    settings_service::merge_desktop_settings(&fx.worker, None, Some(true)),
  );
  first.expect("first merge");
  second.expect("second merge");
  let stored = settings_service::read_desktop_settings(&fx.worker)
    .await
    .expect("read back");
  assert_eq!(stored.close_behavior, "minimize");
  assert!(stored.remember_close_choice);
}

/// The same guarantee through the HTTP handlers: two in-flight partial PUTs
/// both land.
#[tokio::test]
async fn overlapping_desktop_puts_do_not_clobber() {
  let fx = make_fixture();
  let behavior_body = json!({"closeBehavior": "minimize"});
  let remember_body = json!({"rememberCloseChoice": true});
  let (first, second) = tokio::join!(
    put_json(&fx.router, "/api/settings/desktop", &behavior_body),
    put_json(&fx.router, "/api/settings/desktop", &remember_body),
  );
  assert_eq!(first.status, StatusCode::OK, "{}", first.body);
  assert_eq!(second.status, StatusCode::OK, "{}", second.body);
  let res = get(&fx.router, "/api/settings/desktop").await;
  assert_eq!(
    json_body(&res),
    json!({"closeBehavior": "minimize", "rememberCloseChoice": true})
  );
}

#[tokio::test]
async fn concurrent_appearance_merges_do_not_clobber() {
  let fx = make_fixture();
  let (first, second) = tokio::join!(
    settings_service::merge_appearance_settings(&fx.worker, Some("mono-zinc".to_string()), None),
    settings_service::merge_appearance_settings(&fx.worker, None, Some("dark".to_string())),
  );
  first.expect("first merge");
  second.expect("second merge");
  let stored = settings_service::read_appearance_settings(&fx.worker)
    .await
    .expect("read back");
  assert_eq!(stored.theme_id, "mono-zinc");
  assert_eq!(stored.color_scheme, "dark");
}

#[tokio::test]
async fn concurrent_ai_tools_merges_do_not_clobber() {
  let fx = make_fixture();
  let (first, second) = tokio::join!(
    settings_service::merge_ai_tools_settings(&fx.worker, Some(true), vec![]),
    settings_service::merge_ai_tools_settings(
      &fx.worker,
      None,
      vec![("schedule".to_string(), false)],
    ),
  );
  first.expect("first merge");
  second.expect("second merge");
  let stored = settings_service::read_ai_tools_settings(&fx.worker)
    .await
    .expect("read back");
  assert!(
    stored.enabled,
    "the enabled update survives the group write"
  );
  assert!(!stored.group_enabled("schedule"));
  assert!(stored.group_enabled("pages"), "untouched groups stay on");
}

/// Bun's `enabled ?? current.enabled`: an explicit null keeps the stored flag
/// (the handler maps absent and null alike to `None`), and a group update
/// leaves every unspecified group as stored.
#[tokio::test]
async fn ai_tools_null_enabled_keeps_current_and_unspecified_groups_are_preserved() {
  let fx = make_fixture();
  settings_service::merge_ai_tools_settings(
    &fx.worker,
    Some(true),
    vec![
      ("schedule".to_string(), false),
      ("import".to_string(), false),
    ],
  )
  .await
  .expect("seed");
  let written =
    settings_service::merge_ai_tools_settings(&fx.worker, None, vec![("pages".to_string(), false)])
      .await
      .expect("merge");
  assert!(written.enabled, "null enabled keeps the current value");
  assert!(!written.group_enabled("pages"));
  assert!(!written.group_enabled("schedule"), "stored group preserved");
  assert!(!written.group_enabled("import"), "stored group preserved");
  assert!(
    written.group_enabled("attachments"),
    "default group preserved"
  );
  assert!(written.group_enabled("settings"), "default group preserved");
}

/// The merge closures still refuse values the write cores reject, before
/// anything is stored (the handler's shape checks produce the 400 bodies; the
/// core check is the last line of defence behind them).
#[tokio::test]
async fn invalid_merges_are_refused_and_store_nothing() {
  let fx = make_fixture();

  let err =
    settings_service::merge_desktop_settings(&fx.worker, Some("tray".to_string()), Some(true))
      .await
      .expect_err("invalid close behavior");
  assert!(matches!(err, SettingsError::Invalid(_)), "{err:?}");
  assert_eq!(
    settings_service::read_desktop_settings(&fx.worker)
      .await
      .expect("read"),
    DesktopSettings::default(),
    "the refused merge stored nothing"
  );

  let err =
    settings_service::merge_appearance_settings(&fx.worker, Some("Bad Theme".to_string()), None)
      .await
      .expect_err("invalid theme id");
  assert!(matches!(err, SettingsError::Invalid(_)), "{err:?}");
  let err = settings_service::merge_appearance_settings(&fx.worker, None, Some("neon".to_string()))
    .await
    .expect_err("invalid color scheme");
  assert!(matches!(err, SettingsError::Invalid(_)), "{err:?}");
  assert_eq!(
    settings_service::read_appearance_settings(&fx.worker)
      .await
      .expect("read"),
    AppearanceSettings::default(),
    "the refused merges stored nothing"
  );
}
