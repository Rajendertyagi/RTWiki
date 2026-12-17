use super::*;

#[test]
fn image_and_media_tables_are_the_shared_allowlists() {
  assert_eq!(
    accepted_image_format_for("image/png").map(|f| f.ext),
    Some("png")
  );
  assert_eq!(accepted_image_format_for("image/svg+xml"), None);
  assert_eq!(
    accepted_media_format_for("video/MP4").map(|f| f.ext),
    Some("mp4")
  );
  assert_eq!(accepted_media_format_for("audio/midi"), None);
}

#[test]
fn intents_round_trip() {
  for intent in ImportIntent::ALL {
    assert_eq!(ImportIntent::from_str_exact(intent.as_str()), Some(intent));
  }
  assert_eq!(ImportIntent::from_str_exact("drop"), None);
}
