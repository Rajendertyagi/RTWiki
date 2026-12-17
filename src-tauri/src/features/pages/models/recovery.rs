use super::*;

/// The only operations recorded in `operation_log` — exactly eight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OperationKind {
  #[serde(rename = "page.update")]
  PageUpdate,
  #[serde(rename = "page.trash")]
  PageTrash,
  #[serde(rename = "page.restore")]
  PageRestore,
  #[serde(rename = "page.revision.restore")]
  PageRevisionRestore,
  #[serde(rename = "page.permanent_delete")]
  PagePermanentDelete,
  #[serde(rename = "attachment.trash")]
  AttachmentTrash,
  #[serde(rename = "attachment.restore")]
  AttachmentRestore,
  #[serde(rename = "attachment.permanent_delete")]
  AttachmentPermanentDelete,
}

impl OperationKind {
  /// Every operation kind, in `OperationKind` tuple order.
  pub const ALL: [OperationKind; 8] = [
    OperationKind::PageUpdate,
    OperationKind::PageTrash,
    OperationKind::PageRestore,
    OperationKind::PageRevisionRestore,
    OperationKind::PagePermanentDelete,
    OperationKind::AttachmentTrash,
    OperationKind::AttachmentRestore,
    OperationKind::AttachmentPermanentDelete,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      OperationKind::PageUpdate => "page.update",
      OperationKind::PageTrash => "page.trash",
      OperationKind::PageRestore => "page.restore",
      OperationKind::PageRevisionRestore => "page.revision.restore",
      OperationKind::PagePermanentDelete => "page.permanent_delete",
      OperationKind::AttachmentTrash => "attachment.trash",
      OperationKind::AttachmentRestore => "attachment.restore",
      OperationKind::AttachmentPermanentDelete => "attachment.permanent_delete",
    }
  }

  /// Exact-match parse; `None` outside the closed set.
  pub fn from_str_exact(value: &str) -> Option<OperationKind> {
    OperationKind::ALL
      .iter()
      .copied()
      .find(|k| k.as_str() == value)
  }
}

/// A log row exists only for a committed operation; there is no pending state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OperationStatus {
  #[serde(rename = "committed")]
  Committed,
}

impl OperationStatus {
  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    "committed"
  }

  /// Exact-match parse; `None` for anything else.
  pub fn from_str_exact(value: &str) -> Option<OperationStatus> {
    if value == "committed" {
      Some(OperationStatus::Committed)
    } else {
      None
    }
  }
}

/// Who initiated a recovery operation or captured a revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RecoveryActor {
  #[serde(rename = "local-client")]
  LocalClient,
  #[serde(rename = "system")]
  System,
  #[serde(rename = "ai")]
  Ai,
}

impl RecoveryActor {
  /// Every actor, in `RecoveryActor` tuple order.
  pub const ALL: [RecoveryActor; 3] = [
    RecoveryActor::LocalClient,
    RecoveryActor::System,
    RecoveryActor::Ai,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      RecoveryActor::LocalClient => "local-client",
      RecoveryActor::System => "system",
      RecoveryActor::Ai => "ai",
    }
  }

  /// Exact-match parse; `None` outside the closed set.
  pub fn from_str_exact(value: &str) -> Option<RecoveryActor> {
    RecoveryActor::ALL
      .iter()
      .copied()
      .find(|a| a.as_str() == value)
  }
}

/// When a revision was captured: before an update, before a soft delete,
/// or before a restore. There is deliberately no `before_import` value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RevisionCaptureKind {
  #[serde(rename = "before_update")]
  BeforeUpdate,
  #[serde(rename = "before_soft_delete")]
  BeforeSoftDelete,
  #[serde(rename = "before_restore")]
  BeforeRestore,
}

impl RevisionCaptureKind {
  /// Every capture kind, in `RevisionCaptureKind` tuple order.
  pub const ALL: [RevisionCaptureKind; 3] = [
    RevisionCaptureKind::BeforeUpdate,
    RevisionCaptureKind::BeforeSoftDelete,
    RevisionCaptureKind::BeforeRestore,
  ];

  /// The stored string.
  pub fn as_str(&self) -> &'static str {
    match self {
      RevisionCaptureKind::BeforeUpdate => "before_update",
      RevisionCaptureKind::BeforeSoftDelete => "before_soft_delete",
      RevisionCaptureKind::BeforeRestore => "before_restore",
    }
  }

  /// Exact-match parse; `None` outside the closed set.
  pub fn from_str_exact(value: &str) -> Option<RevisionCaptureKind> {
    RevisionCaptureKind::ALL
      .iter()
      .copied()
      .find(|k| k.as_str() == value)
  }
}

// ---------------------------------------------------------------------------
// Page record and repository transfer types
// ---------------------------------------------------------------------------
