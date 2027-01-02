//! Pages slice (plan §2.2): `models` (canonical types/DTOs/validation),
//! `repo` (parameterised SQL over the single DB worker), `search`
//! (searchable-text extraction), `diagrams` (diagram extraction +
//! targeted edit content surgery) and `service` (business rules:
//! content validation, revision capture, operation logging, batch
//! operations, conversions, restore/prune) and `routes` (Phase 4
//! Round B/C HTTP handlers over the service, including the three
//! diagram routes).

pub mod diagrams;
pub mod models;
pub mod preview;
pub mod repo;
pub mod routes;
pub mod search;
pub mod service;

pub use diagrams::{
  extract_diagrams, parse_diagram_index, update_diagram_source, DiagramEntry,
  VisualPageDiagramLanguage, MAX_RICH_BLOCK_DEPTH, MAX_SAFE_INTEGER, MAX_VISUAL_PAGE_BLOCKS,
};
pub use models::{
  BacklinkRef, BatchCreatePagesInput, BatchDeletePagesInput, BatchMovePageInput,
  BatchMovePagesInput, BatchRestorePagesInput, ChildSnapshot, ConvertPageInput, CreatePageInput,
  ListPagesOptions, MovePageResult, NoteColor, NoteIcon, OperationKind, OperationRecord,
  OperationStatus, Page, PageDocument, PageError, PageListResult, PageMoveInput, PageSummary,
  PageType, PruneResult, RecoveryActor, RevisionCaptureKind, RevisionSnapshot, SiblingRef,
  UpdatePageInput,
};
pub use preview::{
  extract_page_plain_text, extract_page_preview_text, extract_page_preview_text_for_type_str,
  extract_page_preview_text_with_limit, PREVIEW_MAX_BLOCK_DEPTH, PREVIEW_MAX_CHARS,
};
pub use search::{
  compose_searchable_content, extract_searchable_content, extract_searchable_html,
  extract_searchable_rich, SEARCH_EXTRACTION_MAX_CHARS, SEARCH_INDEX_MAX_CHARS,
  SEARCH_MAX_BLOCK_DEPTH,
};
pub use service::{
  attachment_ids_in_content, can_convert_page, capture_revision_core, convert_page, create_page,
  create_page_core, create_pages_batch, duplicate_page, edit_diagram_source, get_page,
  get_page_or_throw, is_visual_page_type, latest_pre_delete_revision_id, list_backlinks,
  list_outgoing_links, list_page_revisions, list_pages, list_recovery_operations,
  list_trashed_pages, list_tree_pages, log_operation_core, move_page, move_pages,
  move_pages_with_options,
  page_exists_including_trashed, permanently_delete_page, prune_recovery_data,
  reindex_pages_referencing_attachment, restore_page, restore_pages, search_content_for_page_core,
  soft_delete_page, soft_delete_pages, BacklinkEntry, ConversionInfo, ConvertPageResult,
  RestorePageInput, CONVERSION_LOSSY_WARNING,
};
