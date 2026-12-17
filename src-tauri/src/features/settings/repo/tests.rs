use super::*;
use crate::core::config::{
  AI_TOOL_GROUPS, SETTINGS_KEY_AI_TOOLS, SETTINGS_KEY_BACKUP_SLOTS, SETTINGS_KEY_CLOSE_BEHAVIOR,
  SETTINGS_KEY_COLOR_SCHEME, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, SETTINGS_KEY_SERVER_PORT,
  SETTINGS_KEY_THEME_ID,
};
use rusqlite::{params, Connection};
use std::collections::HashSet;

fn conn_with(settings: &[(&str, &str)]) -> Connection {
  let conn = Connection::open_in_memory().expect("in-memory db");
  conn
    .execute(
      "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
      [],
    )
    .expect("create settings");
  for (key, value) in settings {
    conn
      .execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)",
        params![key, value],
      )
      .expect("seed setting");
  }
  conn
}

#[test]
fn ai_tools_defaults_when_unset_or_invalid() {
  let conn = conn_with(&[]);
  assert_eq!(
    read_ai_tools_settings_core(&conn),
    default_ai_tools_settings()
  );

  let conn = conn_with(&[(SETTINGS_KEY_AI_TOOLS, "not json")]);
  assert_eq!(
    read_ai_tools_settings_core(&conn),
    default_ai_tools_settings()
  );

  let conn = conn_with(&[(SETTINGS_KEY_AI_TOOLS, "[1,2]")]);
  assert_eq!(
    read_ai_tools_settings_core(&conn),
    default_ai_tools_settings()
  );
}

#[test]
fn ai_tools_fields_fall_back_independently() {
  let conn = conn_with(&[(
    SETTINGS_KEY_AI_TOOLS,
    r#"{"enabled":true,"groups":{"pages":false,"schedule":"yes"}}"#,
  )]);
  let read = read_ai_tools_settings_core(&conn);
  assert!(read.enabled);
  assert!(!read.group_enabled("pages"));
  assert!(
    read.group_enabled("schedule"),
    "non-boolean group falls back to default true"
  );
  assert!(
    read.group_enabled("import"),
    "missing group falls back to default true"
  );
}

#[test]
fn appearance_fields_fall_back_independently() {
  let conn = conn_with(&[
    (SETTINGS_KEY_THEME_ID, r#""mono-zinc""#),
    (SETTINGS_KEY_COLOR_SCHEME, r#""dark""#),
  ]);
  let read = read_appearance_settings_core(&conn);
  assert_eq!(read.theme_id, "mono-zinc");
  assert_eq!(read.color_scheme, "dark");

  let conn = conn_with(&[
    (SETTINGS_KEY_THEME_ID, r#""Bad Theme!""#),
    (SETTINGS_KEY_COLOR_SCHEME, r#""neon""#),
  ]);
  assert_eq!(
    read_appearance_settings_core(&conn),
    AppearanceSettings::default()
  );
}

#[test]
fn theme_id_pattern_matches_shared_definition() {
  for valid in ["default", "a", "0abc", "classic-indigo", "a-"] {
    assert!(is_valid_theme_id(valid), "{valid} must be valid");
  }
  for invalid in ["", "-abc", "Abc", "a_b", "a b", "a/b", "../x"] {
    assert!(!is_valid_theme_id(invalid), "{invalid} must be invalid");
  }
}

#[test]
fn server_port_round_trip_and_invalid_write() {
  let conn = conn_with(&[]);
  assert_eq!(
    read_server_port_core(&conn),
    8080,
    "unset falls back to the default"
  );
  assert_eq!(
    write_server_port_core(&conn, 8090).expect("valid port"),
    8090
  );
  assert_eq!(read_server_port_core(&conn), 8090);
  for invalid in [0, 80, 1023, 65536] {
    assert!(
      matches!(
        write_server_port_core(&conn, invalid),
        Err(SettingsError::Invalid(_))
      ),
      "{invalid} must be refused"
    );
  }
  assert_eq!(
    read_server_port_core(&conn),
    8090,
    "refused writes store nothing"
  );

  let conn = conn_with(&[(SETTINGS_KEY_SERVER_PORT, "\"8090\"")]);
  assert_eq!(
    read_server_port_core(&conn),
    8080,
    "a string port resets to the default"
  );
  let conn = conn_with(&[(SETTINGS_KEY_SERVER_PORT, "8080.5")]);
  assert_eq!(
    read_server_port_core(&conn),
    8080,
    "a fractional port resets"
  );
}

#[test]
fn desktop_settings_round_trip_and_independent_fallback() {
  let conn = conn_with(&[]);
  assert_eq!(
    read_desktop_settings_core(&conn),
    DesktopSettings::default()
  );
  let written = write_desktop_settings_core(
    &conn,
    &DesktopSettings {
      close_behavior: "minimize".to_string(),
      remember_close_choice: true,
    },
  )
  .expect("valid desktop settings");
  assert_eq!(written.close_behavior, "minimize");
  assert_eq!(read_desktop_settings_core(&conn), written);
  assert!(matches!(
    write_desktop_settings_core(
      &conn,
      &DesktopSettings {
        close_behavior: "tray".to_string(),
        remember_close_choice: false,
      },
    ),
    Err(SettingsError::Invalid(_))
  ));

  // Each field falls back independently of the other.
  let conn = conn_with(&[
    (SETTINGS_KEY_CLOSE_BEHAVIOR, "\"bogus\""),
    (SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, "true"),
  ]);
  let read = read_desktop_settings_core(&conn);
  assert_eq!(read.close_behavior, "ask");
  assert!(read.remember_close_choice);
}

#[test]
fn appearance_write_validation_and_available_set_fallback() {
  let conn = conn_with(&[]);
  let written = write_appearance_settings_core(
    &conn,
    &AppearanceSettings {
      theme_id: "mono-zinc".to_string(),
      color_scheme: "dark".to_string(),
    },
  )
  .expect("valid appearance");
  assert_eq!(read_appearance_settings_core(&conn), written);
  assert!(matches!(
    write_appearance_settings_core(
      &conn,
      &AppearanceSettings {
        theme_id: "Bad Theme".to_string(),
        color_scheme: "dark".to_string(),
      },
    ),
    Err(SettingsError::Invalid(_))
  ));
  assert!(matches!(
    write_appearance_settings_core(
      &conn,
      &AppearanceSettings {
        theme_id: "mono-zinc".to_string(),
        color_scheme: "neon".to_string(),
      },
    ),
    Err(SettingsError::Invalid(_))
  ));

  // A saved theme missing from the available set falls back quietly.
  let available: HashSet<String> = ["default".to_string()].into_iter().collect();
  let read = read_appearance_settings_with_available_core(&conn, Some(&available));
  assert_eq!(read.theme_id, "default");
  assert_eq!(read.color_scheme, "dark", "the scheme is unaffected");
}

#[test]
fn ai_tools_write_round_trip_and_validation() {
  let conn = conn_with(&[]);
  let settings = AiToolsSettings {
    enabled: true,
    groups: AI_TOOL_GROUPS
      .iter()
      .map(|group| (group.to_string(), *group != "import"))
      .collect(),
  };
  let written = write_ai_tools_settings_core(&conn, &settings).expect("valid ai tools");
  assert_eq!(written, settings);
  assert_eq!(read_ai_tools_settings_core(&conn), settings);
  // Stored JSON keeps Bun's key order: enabled, then groups in order.
  let raw = read_raw_core(&conn, SETTINGS_KEY_AI_TOOLS).expect("stored");
  assert_eq!(
    raw,
    r#"{"enabled":true,"groups":{"pages":true,"attachments":true,"schedule":true,"settings":true,"import":false}}"#
  );

  // A group missing from the value makes the whole write invalid.
  let incomplete = AiToolsSettings {
    enabled: true,
    groups: vec![("pages".to_string(), true)],
  };
  assert!(matches!(
    write_ai_tools_settings_core(&conn, &incomplete),
    Err(SettingsError::Invalid(_))
  ));
}

#[test]
fn backup_settings_defaults_fallbacks_and_writes() {
  let conn = conn_with(&[]);
  let defaults = read_backup_settings_core(&conn);
  assert_eq!(defaults, default_backup_settings());
  assert_eq!(defaults.slot("daily").expect("daily").interval_hours, 24);
  assert_eq!(defaults.slot("weekly").expect("weekly").interval_hours, 168);
  assert_eq!(
    defaults.slot("monthly").expect("monthly").interval_hours,
    720
  );
  assert!(defaults.slot("daily").expect("daily").enabled);
  assert_eq!(defaults.slot("daily").expect("daily").last_run_at, None);

  // Per-field fallback: bad interval and unparseable stamp reset,
  // a valid enabled flag survives.
  let conn = conn_with(&[(
    SETTINGS_KEY_BACKUP_SLOTS,
    r#"{"slots":{"daily":{"enabled":false,"intervalHours":0,"lastRunAt":"not-a-date"},"weekly":{"enabled":true,"intervalHours":48,"lastRunAt":"2026-01-02T03:04:05.000Z"}}}"#,
  )]);
  let read = read_backup_settings_core(&conn);
  let daily = read.slot("daily").expect("daily");
  assert!(!daily.enabled);
  assert_eq!(daily.interval_hours, 24, "out-of-range interval falls back");
  assert_eq!(daily.last_run_at, None, "unparseable stamp resets to null");
  let weekly = read.slot("weekly").expect("weekly");
  assert_eq!(weekly.interval_hours, 48);
  assert_eq!(
    weekly.last_run_at.as_deref(),
    Some("2026-01-02T03:04:05.000Z")
  );
  assert_eq!(
    read.slot("monthly").expect("monthly").interval_hours,
    720,
    "an absent slot falls back whole"
  );

  // Write round-trip + interval refusal writes nothing.
  let conn = conn_with(&[]);
  let mut next = default_backup_settings();
  next.slots[0].1.interval_hours = 12;
  let written = write_backup_settings_core(&conn, &next).expect("valid intervals");
  assert_eq!(read_backup_settings_core(&conn), written);
  let mut bad = default_backup_settings();
  bad.slots[1].1.interval_hours = 0;
  assert!(matches!(
    write_backup_settings_core(&conn, &bad),
    Err(SettingsError::Invalid(_))
  ));
  assert_eq!(read_backup_settings_core(&conn), written);

  // recordBackupRun stamps only the named slot.
  let stamped = record_backup_run_core(&conn, "weekly", "2026-02-03T04:05:06.000Z").expect("stamp");
  assert_eq!(
    stamped
      .slot("weekly")
      .expect("weekly")
      .last_run_at
      .as_deref(),
    Some("2026-02-03T04:05:06.000Z")
  );
  assert_eq!(stamped.slot("daily").expect("daily").last_run_at, None);
}

#[test]
fn read_all_settings_reports_reset_keys_in_bun_order() {
  // Fresh DB: the seeded migration keys are valid; theme/scheme/
  // ai.tools are absent (not reset — Bun only reports stored-but-
  // invalid for those three).
  let conn = conn_with(&[
    (SETTINGS_KEY_SERVER_PORT, "8080"),
    (SETTINGS_KEY_CLOSE_BEHAVIOR, "\"ask\""),
    (SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, "false"),
    (
      SETTINGS_KEY_BACKUP_SLOTS,
      r#"{"slots":{"daily":{"enabled":true,"intervalHours":24,"lastRunAt":null},"weekly":{"enabled":true,"intervalHours":168,"lastRunAt":null},"monthly":{"enabled":true,"intervalHours":720,"lastRunAt":null}}}"#,
    ),
  ]);
  let all = read_all_settings_core(&conn);
  assert_eq!(all.reset_keys, Vec::<String>::new(), "{all:?}");
  assert_eq!(all.port, 8080);

  // Corrupt every key: reset list follows Bun's check order, and
  // each read still yields its default.
  let conn = conn_with(&[
    (SETTINGS_KEY_SERVER_PORT, "\"nope\""),
    (SETTINGS_KEY_CLOSE_BEHAVIOR, "\"tray\""),
    (SETTINGS_KEY_REMEMBER_CLOSE_CHOICE, "\"yes\""),
    (SETTINGS_KEY_THEME_ID, "\"Bad Theme\""),
    (SETTINGS_KEY_COLOR_SCHEME, "\"neon\""),
    (SETTINGS_KEY_BACKUP_SLOTS, "[1,2]"),
    (SETTINGS_KEY_AI_TOOLS, "{\"enabled\":\"yes\"}"),
  ]);
  let all = read_all_settings_core(&conn);
  assert_eq!(
    all.reset_keys,
    [
      SETTINGS_KEY_SERVER_PORT,
      SETTINGS_KEY_CLOSE_BEHAVIOR,
      SETTINGS_KEY_REMEMBER_CLOSE_CHOICE,
      SETTINGS_KEY_THEME_ID,
      SETTINGS_KEY_COLOR_SCHEME,
      SETTINGS_KEY_BACKUP_SLOTS,
      SETTINGS_KEY_AI_TOOLS,
    ]
  );
  assert_eq!(all.port, 8080);
  assert_eq!(all.desktop, DesktopSettings::default());
  assert_eq!(all.appearance, AppearanceSettings::default());
  assert_eq!(all.backup, default_backup_settings());
  assert_eq!(all.ai_tools, default_ai_tools_settings());
  // Reset is in-memory only: the corrupt rows are untouched.
  assert_eq!(
    read_raw_core(&conn, SETTINGS_KEY_SERVER_PORT).as_deref(),
    Some("\"nope\"")
  );
}

#[test]
fn statement_cache_keeps_settings_reads_and_writes_correct_under_churn() {
  let conn = conn_with(&[]);
  for round in 0..50 {
    let port = 1024 + round;
    write_raw_core(&conn, SETTINGS_KEY_SERVER_PORT, &port.to_string()).expect("write raw");
    assert_eq!(
      read_raw_core(&conn, SETTINGS_KEY_SERVER_PORT),
      Some(port.to_string())
    );
    let _ = read_server_port_core(&conn);
    let _ = read_desktop_settings_core(&conn);
    let _ = read_appearance_settings_core(&conn);
    let _ = read_backup_settings_core(&conn);
    let _ = read_ai_tools_settings_core(&conn);
    let _ = read_all_settings_core(&conn);
  }
  // The cached upsert is a true update after the first insert.
  write_raw_core(&conn, "churn", "1").expect("insert");
  write_raw_core(&conn, "churn", "2").expect("update");
  assert_eq!(read_raw_core(&conn, "churn").as_deref(), Some("2"));
  assert_eq!(read_raw_core(&conn, "absent"), None);

  // A SQL error still reads as "no setting" (and is logged): after the
  // table is gone both the cached read and the upsert fail softly.
  conn
    .execute("DROP TABLE settings", [])
    .expect("drop settings");
  assert_eq!(read_raw_core(&conn, "churn"), None);
}

#[test]
fn multi_key_settings_writes_are_one_transaction() {
  // A trigger aborts the second upsert of each pair; the first must
  // roll back with it instead of leaving a mixed pair behind.
  let conn = conn_with(&[(SETTINGS_KEY_CLOSE_BEHAVIOR, "\"quit\"")]);
  conn
    .execute_batch(
      "CREATE TRIGGER fail_remember BEFORE INSERT ON settings \
       WHEN NEW.key = 'desktop.rememberCloseChoice' \
       BEGIN SELECT RAISE(ABORT, 'boom'); END;
       CREATE TRIGGER fail_remember_update BEFORE UPDATE ON settings \
       WHEN NEW.key = 'desktop.rememberCloseChoice' \
       BEGIN SELECT RAISE(ABORT, 'boom'); END;",
    )
    .expect("desktop trigger");
  let result = write_desktop_settings_core(
    &conn,
    &DesktopSettings {
      close_behavior: "minimize".to_string(),
      remember_close_choice: true,
    },
  );
  assert!(result.is_err(), "the second upsert aborts");
  assert_eq!(
    read_raw_core(&conn, SETTINGS_KEY_CLOSE_BEHAVIOR).as_deref(),
    Some("\"quit\""),
    "the first upsert rolled back with the second"
  );
  assert_eq!(
    read_raw_core(&conn, SETTINGS_KEY_REMEMBER_CLOSE_CHOICE),
    None
  );
  conn
    .execute_batch("DROP TRIGGER fail_remember; DROP TRIGGER fail_remember_update;")
    .expect("drop desktop triggers");

  let conn2 = conn_with(&[(SETTINGS_KEY_THEME_ID, "\"default\"")]);
  conn2
    .execute_batch(
      "CREATE TRIGGER fail_scheme BEFORE INSERT ON settings \
       WHEN NEW.key = 'appearance.colorScheme' \
       BEGIN SELECT RAISE(ABORT, 'boom'); END;
       CREATE TRIGGER fail_scheme_update BEFORE UPDATE ON settings \
       WHEN NEW.key = 'appearance.colorScheme' \
       BEGIN SELECT RAISE(ABORT, 'boom'); END;",
    )
    .expect("appearance trigger");
  let result = write_appearance_settings_core(
    &conn2,
    &AppearanceSettings {
      theme_id: "mono-zinc".to_string(),
      color_scheme: "dark".to_string(),
    },
  );
  assert!(result.is_err(), "the second upsert aborts");
  assert_eq!(
    read_raw_core(&conn2, SETTINGS_KEY_THEME_ID).as_deref(),
    Some("\"default\""),
    "the first upsert rolled back with the second"
  );
}
