use super::themes::{filename_display_name, list_themes};

#[test]
fn filename_display_name_matches_bun_derivation() {
  assert_eq!(filename_display_name("default"), "Default");
  assert_eq!(filename_display_name("mono-zinc"), "Mono Zinc");
  assert_eq!(
    filename_display_name("classic-indigo-blue"),
    "Classic Indigo Blue"
  );
  assert_eq!(filename_display_name("a"), "A");
  assert_eq!(filename_display_name("0abc"), "0abc");
  assert_eq!(filename_display_name("a--b"), "A- B");
  assert_eq!(filename_display_name("trailing-"), "Trailing-");
}

#[test]
fn themes_listing_reads_declared_names_and_sorts() {
  let dir = std::env::temp_dir().join(format!("rtwiki-themes-test-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("themes dir");
  std::fs::write(dir.join("zeta.json"), r#"{"name":"Zeta Theme"}"#).expect("zeta");
  std::fs::write(dir.join("mono-zinc.json"), r#"{"colorScheme":"dark"}"#).expect("mono");
  std::fs::write(dir.join("notes.txt"), "ignored").expect("txt");
  let themes = list_themes(&dir);
  assert_eq!(
    themes,
    [
      ("mono-zinc".to_string(), "Mono Zinc".to_string()),
      ("zeta".to_string(), "Zeta Theme".to_string()),
    ]
  );
  let _ = std::fs::remove_dir_all(&dir);
  assert!(
    list_themes(&dir).is_empty(),
    "a missing directory lists nothing"
  );
}

#[test]
fn themes_listing_is_cached_until_the_directory_changes() {
  let dir = std::env::temp_dir().join(format!("rtwiki-themes-cache-test-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("themes dir");
  std::fs::write(dir.join("zeta.json"), r#"{"name":"Zeta Theme"}"#).expect("zeta");
  let first = list_themes(&dir);
  assert_eq!(first, [("zeta".to_string(), "Zeta Theme".to_string())]);

  // A content-only rewrite leaves the directory mtime unchanged: the
  // cached listing is served.
  std::fs::write(dir.join("zeta.json"), r#"{"name":"Changed"}"#).expect("rewrite");
  assert_eq!(
    list_themes(&dir),
    first,
    "content rewrite without a directory change is cached"
  );

  // A new file changes the directory mtime: the listing is rebuilt,
  // with the rewritten content now read.
  std::fs::write(dir.join("alpha.json"), r#"{"name":"Alpha"}"#).expect("alpha");
  assert_eq!(
    list_themes(&dir),
    [
      ("alpha".to_string(), "Alpha".to_string()),
      ("zeta".to_string(), "Changed".to_string()),
    ]
  );
  let _ = std::fs::remove_dir_all(&dir);
}
