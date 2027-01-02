//! Pure watching/library/progress rules (Phase 3 step 1).
//!
//! Field-for-field ports of the pure parts of Nuvio's Kotlin
//! `features/watching`, `features/watchprogress`, `features/watched`
//! and `features/library` (see `docs/phase3-design.md` §4/§7).
//!
//! The pure-rule modules perform **no I/O and read no clock**: every
//! function that needs "today", "now", or the viewer's timezone
//! receives them through [`release_dates::ReleaseContext`] (Phase 3
//! Q2-A — the composition root injects `todayIsoDate` +
//! `localDateAt(epochMs)` beside the app `Clock`). The repository
//! modules (`watched_repository`, `watch_progress_repository`,
//! `continue_watching_preferences`, `resume_prompt`,
//! `watching_actions`) add the persistence layer over
//! `ruvio_storage::KeyValueStore` + `ruvio_config::Clock`
//! (steps 2-5); no other I/O happens here.
//!
//! Approved divergences from Kotlin (docs/phase3-design.md Appendix A):
//! - Q3: effective sources are forced (Nuvio progress / Local library)
//!   in `ruvio_models::effective_*` — provider payloads still
//!   round-trip untouched, stored preferences are never rewritten.
//! - Q5: series primary action returns an action *kind*, no label.

pub mod continuity;
pub mod cw_enrichment;
pub mod continue_watching;
pub mod continue_watching_preferences;
pub mod display;
pub mod library_repository;
pub mod library_rules;
pub mod metadata_projection;
pub mod policies;
pub mod progress;
pub mod release_dates;
pub mod resume_prompt;
pub mod watch_progress_repository;
pub mod watched;
pub mod watched_repository;
pub mod watching_actions;

pub use continuity::*;
pub use cw_enrichment::*;
pub use continue_watching::*;
pub use continue_watching_preferences::*;
pub use display::*;
pub use library_repository::*;
pub use library_rules::*;
pub use metadata_projection::*;
pub use policies::*;
pub use progress::*;
pub use release_dates::*;
pub use resume_prompt::*;
pub use watch_progress_repository::*;
pub use watched::*;
pub use watched_repository::*;
pub use watching_actions::*;
