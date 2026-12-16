//! Backend lifecycle pieces the desktop shell will drive (plan §2.2
//! `shell/`). Only the headless, tested services live here in Phase 8
//! Round B; window/tray/browser-mode wiring and the Tauri lifecycle cutover
//! stay Phase 9.
//!
//! | Module | Port of |
//! |---|---|
//! | [`markers`] | the `clean-exit` marker half of `src/server/bootstrap.ts` |
//! | [`startup`] | the running-copy probe and the read-only port probe (`bootstrap.ts`) |
//! | [`lifecycle`] | `bootstrap.ts` startup order + `shutdown-coordinator.ts` |

pub mod lifecycle;
pub mod markers;
pub mod startup;
