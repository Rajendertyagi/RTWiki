use rtwiki_lib::core::error::ApiErrorCode;
use std::path::PathBuf;

fn fixture_path() -> PathBuf {
  PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    .join("tests")
    .join("fixtures")
    .join("error-catalog.json")
}

#[test]
fn api_error_code_catalog_matches_golden_fixture() {
  let codes: Vec<&str> = ApiErrorCode::ALL.iter().map(|code| code.as_str()).collect();
  let path = fixture_path();

  if std::env::var("UPDATE_ERROR_CATALOG").as_deref() == Ok("1") {
    let serialized = serde_json::to_string_pretty(&codes).expect("serialize error catalog");
    std::fs::write(&path, format!("{serialized}\n")).expect("write error catalog fixture");
    return;
  }

  let raw = std::fs::read_to_string(&path).expect("read error-catalog.json fixture");
  let expected: Vec<String> = serde_json::from_str(&raw).expect("parse error-catalog.json");
  let actual: Vec<String> = codes.iter().map(|s| (*s).to_string()).collect();
  assert_eq!(
    actual, expected,
    "ApiErrorCode::ALL drifted from tests/fixtures/error-catalog.json; regenerate deliberately with UPDATE_ERROR_CATALOG=1"
  );

  for code in ApiErrorCode::ALL {
    let encoded = serde_json::to_value(code).expect("serialize ApiErrorCode");
    assert_eq!(encoded.as_str(), Some(code.as_str()), "serde mismatch for {code:?}");
    let decoded: ApiErrorCode = serde_json::from_value(encoded).expect("deserialize ApiErrorCode");
    assert_eq!(decoded, *code, "round-trip mismatch for {code:?}");
  }
}
