use super::*;

#[test]
fn dto_validation_gates() {
  let mut input = CreatePageInput {
    title: "Ok".to_string(),
    page_type: PageType::Rich,
    content: String::new(),
    parent_id: None,
    icon: None,
    color: None,
    template_id: None,
    is_template: None,
    is_snippet: None,
  };
  assert!(input.validate().is_ok());
  input.title = "x".repeat(201);
  assert!(matches!(input.validate(), Err(PageError::Validation(_))));
  input.title = "Ok".to_string();
  input.template_id = Some("not-a-uuid".to_string());
  assert!(matches!(input.validate(), Err(PageError::Validation(_))));
}

// (14b) The prepared-statement cache keeps results correct under churn:
// more repeated statements than the default capacity, then the hot
// readers still answer exactly.
