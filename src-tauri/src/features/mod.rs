//! Vertical feature slices (plan §2.2 `features/`): routes + service +
//! repo + models together per capability. Phase 3 Round A adds only the
//! `pages` slice's models/repo/search modules; HTTP routes are Phase 4 and
//! the service layer is Round B.

pub mod attachments;
pub mod backup;
pub mod import;
pub mod pages;
pub mod schedule;
pub mod settings;
pub mod system;
