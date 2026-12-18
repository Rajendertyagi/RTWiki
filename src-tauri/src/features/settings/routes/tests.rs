use super::themes::{filename_display_name, list_themes};

/// Sets a directory's mtime, the key the theme listing is cached by. Windows
/// cannot open a directory as a file without `FILE_FLAG_BACKUP_SEMANTICS`, and
/// setting a timestamp needs write access, so there the handle is opened
/// read+write with that flag; elsewhere a read-only handle is enough.
fn set_directory_mtime(dir: &std::path::Path, time: std::time::SystemTime) {
  let mut options = std::fs::OpenOptions::new();
  #[cfg(windows)]
  {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    options
      .read(true)
      .write(true)
      .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
  }
  #[cfg(not(windows))]
  options.read(true);
  options
    .open(dir)
    .expect("open the themes directory")
    .set_modified(time)
    .expect("set the directory mtime");
}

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
  use std::time::Duration;

  let dir = std::env::temp_dir().join(format!("rtwiki-themes-cache-test-{}", std::process::id()));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("themes dir");
  std::fs::write(dir.join("zeta.json"), r#"{"name":"Zeta Theme"}"#).expect("zeta");
  let first = list_themes(&dir);
  assert_eq!(first, [("zeta".to_string(), "Zeta Theme".to_string())]);
  let cached_mtime = std::fs::metadata(&dir)
    .expect("themes dir metadata")
    .modified()
    .expect("themes dir mtime");

  // A content-only rewrite is served from the cache as long as the
  // directory mtime is unchanged. The mtime is pinned explicitly because a
  // rewrite may itself touch the parent directory's mtime on Windows, which
  // made this assertion flaky.
  std::fs::write(dir.join("zeta.json"), r#"{"name":"Changed"}"#).expect("rewrite");
  set_directory_mtime(&dir, cached_mtime);
  assert_eq!(
    list_themes(&dir),
    first,
    "content rewrite without a directory change is cached"
  );

  // A changed directory mtime forces a rescan, deterministically (no
  // reliance on a file operation updating the directory mtime within the
  // same tick): the new file appears and the rewritten content is read.
  std::fs::write(dir.join("alpha.json"), r#"{"name":"Alpha"}"#).expect("alpha");
  set_directory_mtime(&dir, cached_mtime + Duration::from_secs(10));
  assert_eq!(
    list_themes(&dir),
    [
      ("alpha".to_string(), "Alpha".to_string()),
      ("zeta".to_string(), "Changed".to_string()),
    ],
    "a directory mtime change rebuilds the listing"
  );
  let _ = std::fs::remove_dir_all(&dir);
}
