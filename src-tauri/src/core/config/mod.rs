//! Typed configuration and portable runtime paths.
//!
//! Port of `src/server/config/index.ts` plus the central constants from
//! `src/shared/constants/index.ts` that Phase 2 needs. Every value is
//! defined exactly once here (AGENTS.md §5); other modules import these
//! names instead of repeating literals.
//!
//! Path rules (ADR-005, `config/index.ts`):
//! - Compiled executable (`RTWiki.exe` / `RTWikiServer.exe`, see
//!   [`COMPILED_EXE_BASENAMES`]): every path derives from the executable
//!   directory — `data/`, `data/attachments/`, `data/backups/`, `logs/`,
//!   and the frontend assets in the sibling `web/` directory.
//! - Development: walk up from the executable/module location to the
//!   directory containing `package.json` (the repository root); runtime
//!   data lives in `<repo>/data` and `<repo>/logs`, frontend build output
//!   in `<repo>/build/web`.
//! - Never derived from the current working directory.

mod app_config;
mod constants;
mod paths;

pub use app_config::*;
pub use constants::*;
pub use paths::*;

#[cfg(test)]
mod tests;
