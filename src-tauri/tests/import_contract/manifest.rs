use super::*;

// ---------------------------------------------------------------------------
// AI manifest: generated from the OpenAPI tags, full capture
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ai_manifest_is_generated_from_tags_full_capture() {
    let fx = make_fixture();
    enable_ai_tools(&fx.worker).await;

    let spec = get(&fx.router, "/openapi.json").await;
    assert_eq!(spec.status, StatusCode::OK);
    // Repeated reads are byte-identical (Bun caches one generated document).
    let spec_again = get(&fx.router, "/openapi.json").await;
    assert_eq!(spec.body, spec_again.body);
    let spec = spec.json();
    let paths = spec["paths"].as_object().expect("paths");
    assert_eq!(paths.len(), 26, "full capture path count");

    // Every operation carrying the ai-safe tag, in spec order.
    let mut expected: Vec<(String, String)> = Vec::new();
    for (path, item) in paths {
        for (method, operation) in item.as_object().expect("path item") {
            if operation["tags"]
                .as_array()
                .is_some_and(|tags| tags.iter().any(|tag| tag == "ai-safe"))
            {
                expected.push((method.to_uppercase(), path.clone()));
            }
        }
    }
    assert_eq!(expected.len(), 31, "full capture ai-safe operation count");

    let tools = get(&fx.router, "/api/ai/tools").await;
    assert_eq!(tools.status, StatusCode::OK);
    let tools = tools.json();
    assert_eq!(tools["enabled"], json!(true));
    let tools = tools["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), expected.len(), "manifest must equal the tag set");

    // Set equality in both directions: nothing untagged is exposed, nothing
    // tagged is missing. Names come from the spec's operationIds.
    for (method, path) in &expected {
        let tool = tools
            .iter()
            .find(|tool| {
                tool["method"].as_str() == Some(method.as_str())
                    && tool["path"].as_str() == Some(path.as_str())
            })
            .unwrap_or_else(|| panic!("missing tool for {method} {path}: {tools:?}"));
        if let Some(operation_id) = spec["paths"][path][method.to_lowercase()]["operationId"].as_str()
        {
            assert_eq!(
                tool["name"], json!(operation_id),
                "tool name must be the spec operationId for {method} {path}"
            );
        }
    }
    for tool in tools {
        let method = tool["method"].as_str().expect("method");
        let path = tool["path"].as_str().expect("path");
        assert!(
            expected
                .iter()
                .any(|(m, p)| m == method && p == path),
            "untagged operation exposed as a tool: {method} {path}"
        );
    }

    // The AI surface never exposes a destructive, irreversible or recovery
    // operation (Bun's openapi-ai-tools policy), and only GET reads outside
    // the two POST upload tools.
    let tool_paths: Vec<&str> = tools
        .iter()
        .map(|tool| tool["path"].as_str().expect("path"))
        .collect();
    for fragment in ["/permanent", "/backup", "/shutdown", "/presets/apply", "/trash", "/revisions", "/view"] {
        assert!(
            !tool_paths.iter().any(|path| path.contains(fragment)),
            "{fragment} must never be an AI tool: {tool_paths:?}"
        );
    }
    assert!(
        !tools.iter().any(|tool| tool["method"] == json!("PUT")),
        "settings writes are PUT and stay out of the manifest"
    );
    assert!(
        !tools.iter().any(|tool| {
            let path = tool["path"].as_str().unwrap_or("");
            path.contains("/attachments/") && path.contains("/restore")
        }),
        "attachment restore is a recovery surface, not an AI tool"
    );
    // Only the GET reads on /api/schedule are tools; every schedule write
    // (entries, reminders, presets) stays out of the manifest.
    assert!(
        !tools
            .iter()
            .any(|tool| tool["path"].as_str().is_some_and(|path| path.contains("/api/schedule"))
                && tool["method"] != json!("GET")),
        "schedule writes must never be AI tools"
    );

    // Both upload tools advertise the multipart file contract, and the import
    // tool additionally advertises its optional text fields.
    for path in ["/api/attachments", "/api/import"] {
        let tool = tools
            .iter()
            .find(|tool| tool["method"] == json!("POST") && tool["path"] == json!(path))
            .unwrap_or_else(|| panic!("upload tool for {path}"));
        let media = &tool["requestBody"]["content"]["multipart/form-data"]["schema"];
        assert_eq!(media["type"], json!("object"), "{path}");
        assert_eq!(media["properties"]["file"]["type"], json!("string"), "{path}");
        assert_eq!(media["properties"]["file"]["format"], json!("binary"), "{path}");
        assert!(
            media["required"]
                .as_array()
                .is_some_and(|required| required.contains(&json!("file"))),
            "{path}"
        );
    }
    let import_tool = tools
        .iter()
        .find(|tool| tool["method"] == json!("POST") && tool["path"] == json!("/api/import"))
        .expect("import tool");
    let import_props =
        &import_tool["requestBody"]["content"]["multipart/form-data"]["schema"]["properties"];
    assert_eq!(import_props["title"]["type"], json!("string"));
    assert_eq!(import_props["parentId"]["format"], json!("uuid"));
    assert_eq!(import_props["source"]["type"], json!("string"));
    let attachment_tool = tools
        .iter()
        .find(|tool| tool["method"] == json!("POST") && tool["path"] == json!("/api/attachments"))
        .expect("attachment tool");
    let attachment_props = attachment_tool["requestBody"]["content"]["multipart/form-data"]
        ["schema"]["properties"]
        .as_object()
        .expect("properties");
    assert_eq!(
        attachment_props.keys().map(String::as_str).collect::<Vec<_>>(),
        ["file"],
        "the attachment tool keeps the file-only contract"
    );
}

// ---------------------------------------------------------------------------
// The shared error-code vocabulary
// ---------------------------------------------------------------------------

#[test]
fn import_error_codes_cover_the_shared_tuple() {
    // `src/shared/schemas/import.ts` ImportErrorCode, in its declared order.
    const SHARED: [&str; 18] = [
        "wrong_media_type",
        "too_large",
        "forbidden",
        "no_file",
        "empty",
        "unsupported_source",
        "invalid_field",
        "text_too_long",
        "unsupported_type",
        "svg_not_supported",
        "too_many_pixels",
        "extract_failed",
        "legacy_office",
        "password_protected",
        "conversion_failed",
        "parent_not_found",
        "version_conflict",
        "internal",
    ];
    // The ingest-owned reasons (the other four are emitted by the route
    // envelope or the app guard, and are asserted by the refusal matrix).
    let reasons = [
        IngestRejectionReason::NoFile,
        IngestRejectionReason::Empty,
        IngestRejectionReason::UnsupportedType,
        IngestRejectionReason::SvgNotSupported,
        IngestRejectionReason::TooManyPixels,
        IngestRejectionReason::ExtractFailed,
        IngestRejectionReason::LegacyOffice,
        IngestRejectionReason::PasswordProtected,
        IngestRejectionReason::UnsupportedSource,
        IngestRejectionReason::InvalidField,
        IngestRejectionReason::TextTooLong,
        IngestRejectionReason::ConversionFailed,
        IngestRejectionReason::ParentNotFound,
        IngestRejectionReason::VersionConflict,
    ];
    for reason in reasons {
        assert!(
            SHARED.contains(&reason.import_error_code()),
            "{} is not in the shared tuple",
            reason.import_error_code()
        );
    }
    // The route-only codes are the remainder of the tuple.
    for code in ["wrong_media_type", "too_large", "forbidden", "internal"] {
        assert!(SHARED.contains(&code));
    }
}
