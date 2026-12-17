use super::*;

// ---------------------------------------------------------------------------
// Portable paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn runtime_paths_come_from_the_executable_location_not_the_cwd() {
  let exe = Path::new("C:/Somewhere/RTWiki/RTWiki.exe");
  let paths = runtime_paths_for_exe_path(exe).expect("paths");
  let cwd = std::env::current_dir().expect("cwd");
  assert_eq!(paths.exe_dir, PathBuf::from("C:/Somewhere/RTWiki"));
  assert_eq!(paths.data_dir, PathBuf::from("C:/Somewhere/RTWiki/data"));
  assert_eq!(
    paths.database_path,
    PathBuf::from("C:/Somewhere/RTWiki/data/rtwiki.sqlite")
  );
  assert_ne!(paths.data_dir, cwd.join("data"));
  // The real process resolves the same way: from its executable, never cwd.
  let resolved = rtwiki_lib::core::config::resolve_runtime_paths().expect("resolve");
  assert!(resolved.data_dir.ends_with("data"));
  assert_ne!(resolved.data_dir, cwd.join("data"));
}
