use super::themes::{filename_display_name, list_themes_blocking, listing_failure};
use crate::core::logging::{LogContext, Logger, SharedLogger};
use crate::core::state::ThemeListCache;
use std::sync::{Arc, Mutex};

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

/// A fresh, unique themes directory per test.
fn themes_dir(tag: &str) -> std::path::PathBuf {
  let dir = std::env::temp_dir().join(format!(
    "rtwiki-themes-{tag}-{}-{:?}",
    std::process::id(),
    std::thread::current().id()
  ));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).expect("themes dir");
  dir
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
  let cache = ThemeListCache::default();
  let dir = themes_dir("listing");
  std::fs::write(dir.join("zeta.json"), r#"{"name":"Zeta Theme"}"#).expect("zeta");
  std::fs::write(dir.join("mono-zinc.json"), r#"{"colorScheme":"dark"}"#).expect("mono");
  std::fs::write(dir.join("notes.txt"), "ignored").expect("txt");
  assert_eq!(
    list_themes_blocking(&cache, &dir),
    [
      ("mono-zinc".to_string(), "Mono Zinc".to_string()),
      ("zeta".to_string(), "Zeta Theme".to_string()),
    ]
  );
  let _ = std::fs::remove_dir_all(&dir);
  assert!(
    list_themes_blocking(&cache, &dir).is_empty(),
    "a missing directory lists nothing"
  );
}

#[test]
fn themes_listing_is_cached_until_the_directory_changes() {
  use std::time::Duration;

  let cache = ThemeListCache::default();
  let dir = themes_dir("cache");
  std::fs::write(dir.join("zeta.json"), r#"{"name":"Zeta Theme"}"#).expect("zeta");
  let first = list_themes_blocking(&cache, &dir);
  assert_eq!(first, [("zeta".to_string(), "Zeta Theme".to_string())]);
  let cached_mtime = std::fs::metadata(&dir)
    .expect("themes dir metadata")
    .modified()
    .expect("themes dir mtime");

  // A content-only rewrite is served from the cache as long as the
  // directory mtime is unchanged: a rescan would read "Changed". The mtime
  // is pinned explicitly because a rewrite may itself touch the parent
  // directory's mtime on Windows, which made this assertion flaky.
  std::fs::write(dir.join("zeta.json"), r#"{"name":"Changed"}"#).expect("rewrite");
  set_directory_mtime(&dir, cached_mtime);
  assert_eq!(
    list_themes_blocking(&cache, &dir),
    first,
    "content rewrite without a directory change is cached"
  );

  // A changed directory mtime forces a rescan, deterministically (no
  // reliance on a file operation updating the directory mtime within the
  // same tick): the new file appears and the rewritten content is read.
  std::fs::write(dir.join("alpha.json"), r#"{"name":"Alpha"}"#).expect("alpha");
  set_directory_mtime(&dir, cached_mtime + Duration::from_secs(10));
  assert_eq!(
    list_themes_blocking(&cache, &dir),
    [
      ("alpha".to_string(), "Alpha".to_string()),
      ("zeta".to_string(), "Changed".to_string()),
    ],
    "a directory mtime change rebuilds the listing"
  );

  // Removing a theme file changes the directory mtime too, so the next
  // listing rescans instead of serving the removed entry from cache.
  std::fs::remove_file(dir.join("alpha.json")).expect("remove alpha");
  set_directory_mtime(&dir, cached_mtime + Duration::from_secs(20));
  assert_eq!(
    list_themes_blocking(&cache, &dir),
    [("zeta".to_string(), "Changed".to_string())],
    "a removed theme disappears after the directory changes"
  );
  let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn theme_listing_recovers_from_a_poisoned_cache() {
  let cache = ThemeListCache::default();
  let dir = themes_dir("poison");
  std::fs::write(dir.join("zeta.json"), r#"{"name":"Zeta Theme"}"#).expect("zeta");
  let expected = vec![("zeta".to_string(), "Zeta Theme".to_string())];
  assert_eq!(list_themes_blocking(&cache, &dir), expected);

  // Panic while holding the cache lock, poisoning the mutex.
  let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cache.poison()));
  assert!(poisoned.is_err(), "the poison helper panics under the lock");
  assert!(cache.is_poisoned(), "the panic poisoned the cache lock");

  // Every later access takes the `into_inner` recovery path; the listing is
  // still served and refreshed rather than lost.
  cache.invalidate();
  assert_eq!(list_themes_blocking(&cache, &dir), expected);
  let _ = std::fs::remove_dir_all(&dir);
}

/// Captures error events as `level|message|key=value …`.
#[derive(Clone, Default)]
struct CapturingLogger {
  events: Arc<Mutex<Vec<String>>>,
}

impl Logger for CapturingLogger {
  fn info(&self, _message: &str, _context: LogContext<'_>) {}
  fn warn(&self, _message: &str, _context: LogContext<'_>) {}
  fn error(&self, message: &str, context: LogContext<'_>) {
    let fields = context
      .iter()
      .map(|(key, value)| format!("{key}={value}"))
      .collect::<Vec<_>>()
      .join(" ");
    self
      .events
      .lock()
      .expect("log lock")
      .push(format!("error|{message}|{fields}"));
  }
}

#[test]
fn join_failure_fallback_logs_and_returns_an_empty_list() {
  // A real `spawn_blocking` join failure (a panic or runtime shutdown inside
  // the task) is not deterministically forceable from the listing's inputs,
  // so the fallback that handles it is unit-tested directly.
  let logger = CapturingLogger::default();
  let shared: SharedLogger = Arc::new(logger.clone());
  assert!(listing_failure(&shared, "task panicked").is_empty());
  let events = logger.events.lock().expect("log lock").clone();
  assert_eq!(events.len(), 1, "{events:?}");
  assert!(
    events[0].starts_with("error|Theme listing failed|"),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("event=\"theme_listing_failed\""),
    "{}",
    events[0]
  );
  assert!(
    events[0].contains("error=\"task panicked\""),
    "{}",
    events[0]
  );
}
