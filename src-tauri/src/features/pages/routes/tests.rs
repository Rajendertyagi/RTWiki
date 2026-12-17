  use super::*;

  #[test]
  fn inline_body_schemas_round_trip_to_the_capture_shapes() {
    // Each hand-written schema must survive utoipa's Schema
    // (de)serialisation unchanged — the parity tests then compare
    // the generated document against the Phase 0 fixture.
    let create =
      serde_json::to_value(<CreatePageBody as utoipa::PartialSchema>::schema()).expect("serialize");
    let create = create.get("schema").unwrap_or(&create);
    assert_eq!(create["type"], json!("object"));
    assert_eq!(create["required"], json!(["title"]));
    assert_eq!(
      create["properties"]["parentId"]["anyOf"][0]["pattern"],
      json!(UUID_PATTERN)
    );
    let update =
      serde_json::to_value(<UpdatePageBody as utoipa::PartialSchema>::schema()).expect("serialize");
    let update = update.get("schema").unwrap_or(&update);
    assert_eq!(update["required"], json!(["version"]));
    assert_eq!(update["properties"]["version"]["maximum"], json!(MAX_SAFE_INTEGER));
  }

  #[test]
  fn js_number_matches_bun_pagination_parsing() {
    assert_eq!(js_number("10"), 10.0);
    assert_eq!(js_number(""), 0.0);
    assert_eq!(js_number(" 10 "), 10.0);
    assert_eq!(js_number("0x10"), 16.0);
    assert_eq!(js_number("1e2"), 100.0);
    assert!(js_number("abc").is_nan());
    assert!(js_number("10.5").fract() != 0.0);
  }

  #[test]
  fn zod_first_issue_messages_match_the_probed_build() {
    // Create: declaration order title → pageType → parentId.
    assert_eq!(
      parse_create_page(&json!({"title": "", "pageType": "bogus"})).unwrap_err(),
      "Too small: expected string to have >=1 characters"
    );
    assert_eq!(
      parse_create_page(&json!({"title": "t", "parentId": "nope"})).unwrap_err(),
      "Invalid UUID"
    );
    assert_eq!(
      parse_create_page(&json!({"title": "t", "templateId": null})).unwrap_err(),
      "Invalid input: expected string, received null"
    );
    // Unknown keys are stripped, never rejected.
    assert!(parse_create_page(&json!({"title": "t", "bogusKey": 1})).is_ok());
    // Update: every invalid version form takes the custom message.
    for body in [
      json!({"title": "x"}),
      json!({"version": "1"}),
      json!({"version": 0}),
      json!({"version": 1.5}),
      json!({"version": null}),
    ] {
      assert_eq!(
        parse_update_page(&body).unwrap_err(),
        VERSION_REQUIRED_MESSAGE,
        "{body}"
      );
    }
    // Convert/move keep the standard number messages.
    assert_eq!(
      parse_convert_page(&json!({"targetType": "html", "expectedVersion": 1.5})).unwrap_err(),
      "Invalid input: expected int, received number"
    );
    assert_eq!(
      parse_convert_page(&json!({"targetType": "html"})).unwrap_err(),
      "Invalid input: expected number, received undefined"
    );
  }

  #[test]
  fn diagram_edit_body_messages_match_the_probed_build() {
    // Declaration order: version (custom message for every invalid
    // form) → source → language.
    for body in [
      json!({}),
      json!({"source": "x"}),
      json!({"version": 0, "source": "x"}),
      json!({"version": 1.5, "source": "x"}),
      json!({"version": "1", "source": "x"}),
      json!({"version": null, "source": "x"}),
    ] {
      assert_eq!(
        parse_update_diagram_source(&body).unwrap_err(),
        VERSION_REQUIRED_MESSAGE,
        "{body}"
      );
    }
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 1})).unwrap_err(),
      "Invalid input: expected string, received undefined"
    );
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 1, "source": 5})).unwrap_err(),
      "Invalid input: expected string, received number"
    );
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 1, "source": null})).unwrap_err(),
      "Invalid input: expected string, received null"
    );
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 1, "source": "x".repeat(100_001)}))
        .unwrap_err(),
      "Too big: expected string to have <=100000 characters"
    );
    // Zod v4 counts code points: 100000 astral characters pass.
    assert!(parse_update_diagram_source(
      &json!({"version": 1, "source": "\u{1F600}".repeat(100_000)})
    )
    .is_ok());
    for language in [json!("bogus"), json!(null), json!(5)] {
      assert_eq!(
        parse_update_diagram_source(
          &json!({"version": 1, "source": "x", "language": language})
        )
        .unwrap_err(),
        "Invalid option: expected one of \"mermaid\"|\"plantuml\"|\"graphviz\"",
        "{language}"
      );
    }
    // Unknown keys stripped; language optional.
    assert_eq!(
      parse_update_diagram_source(&json!({"version": 2, "source": "x", "extra": 1})).unwrap(),
      (2, "x".to_string(), None)
    );
    assert_eq!(
      parse_update_diagram_source(
        &json!({"version": 2, "source": "x", "language": "plantuml"})
      )
      .unwrap()
      .2,
      Some(VisualPageDiagramLanguage::Plantuml)
    );
  }
