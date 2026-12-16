//! Import and ingestion slice (plan Phase 7): one shared pipeline consumed by
//! the attachment upload route, the import route family and the attachment
//! Markdown route.
//!
//! - `models`   canonical types, refusals, warnings and the image/media
//!              allowlists;
//! - `pipeline` the one ingestion core (detect → route → convert → prepare →
//!              commit) plus the File Note revision commit;
//! - `service`  the process-local preview store;
//! - `routes`   `POST /api/import`, `/preview`, `/confirm`, `/file-note-revision`
//!              and `DELETE /preview/{id}`, plus the shared bounded multipart
//!              reader both upload routes use.

pub mod models;
pub mod pipeline;
pub mod routes;
pub mod service;
