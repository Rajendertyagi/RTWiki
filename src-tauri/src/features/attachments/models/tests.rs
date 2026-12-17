use super::*;

#[test]
fn disposition_plain_and_unicode_names() {
  assert_eq!(
    content_disposition("attachment", Some("lecture.pdf"), "pdf"),
    "attachment; filename=\"lecture.pdf\"; filename*=UTF-8''lecture.pdf"
  );
  // Non-ASCII: ASCII fallback underscores it; RFC 5987 percent-encodes
  // the UTF-8 bytes (é = 0xC3 0xA9).
  assert_eq!(
    content_disposition("inline", Some("café.pdf"), "pdf"),
    "inline; filename=\"caf_.pdf\"; filename*=UTF-8''caf%C3%A9.pdf"
  );
}

#[test]
fn disposition_traversal_and_missing_names() {
  // Directory parts never reach the header.
  assert_eq!(
    content_disposition("attachment", Some("../../etc/passwd"), "pdf"),
    "attachment; filename=\"passwd.pdf\"; filename*=UTF-8''passwd"
  );
  assert_eq!(
    content_disposition("attachment", None, "pdf"),
    "attachment; filename=\"document.pdf\"; filename*=UTF-8''document.pdf"
  );
  assert_eq!(
    content_disposition("attachment", Some("..."), "pdf"),
    "attachment; filename=\"document.pdf\"; filename*=UTF-8''..."
  );
}

#[test]
fn disposition_header_breakers_are_encoded() {
  // A quote/semicolon/CR/LF in the name cannot end the header: the
  // ASCII form replaces them, the encoded form percent-encodes them.
  let value = content_disposition("attachment", Some("a\"b;c\nd.pdf"), "pdf");
  assert!(!value.contains('\n'), "{value}");
  assert!(value.contains("%22"), "{value}");
  assert!(value.contains("%3B"), "{value}");
  // The LF itself was stripped as a control character by baseName.
  assert!(!value.contains("%0A"), "{value}");
}

#[test]
fn format_lookups_match_bun_policy() {
  assert_eq!(
    accepted_document_format_for(Some("application/pdf")).map(|f| f.ext),
    Some("pdf")
  );
  // Parameters and case are normalised away.
  assert_eq!(
    accepted_document_format_for(Some("Text/Plain;charset=utf-8")).map(|f| f.ext),
    Some("txt")
  );
  assert!(accepted_document_format_for(Some("text/plain")).is_some_and(|f| f.signatureless));
  assert_eq!(accepted_document_format_for(Some("image/png")), None);
  assert!(is_legacy_office_mime_type(Some("application/msword")));
  assert!(!is_legacy_office_mime_type(Some("application/pdf")));
  assert!(is_servable_document("application/pdf"));
  assert!(!is_servable_document("text/plain"));
  assert!(!is_servable_document("application/msword"));
  assert!(!is_servable_document("image/png"));
}

#[test]
fn kind_mapping_matches_bun_torecord() {
  assert_eq!(
    AttachmentKind::from_stored("document"),
    AttachmentKind::Document
  );
  assert_eq!(AttachmentKind::from_stored("media"), AttachmentKind::Media);
  assert_eq!(AttachmentKind::from_stored("image"), AttachmentKind::Image);
  assert_eq!(AttachmentKind::from_stored("bogus"), AttachmentKind::Image);
}
