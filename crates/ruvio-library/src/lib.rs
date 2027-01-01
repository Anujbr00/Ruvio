//! Pure watching/library/progress rules (Phase 3 step 1).
//!
//! Field-for-field ports of the pure parts of Nuvio's Kotlin
//! `features/watching`, `features/watchprogress`, `features/watched`
//! and `features/library` (see `docs/phase3-design.md` §4/§7).
//!
//! This crate performs **no I/O and reads no clock**: every function
//! that needs "today", "now", or the viewer's timezone receives them
//! through [`release_dates::ReleaseContext`] (Phase 3 Q2-A — the
//! composition root injects `todayIsoDate` + `localDateAt(epochMs)`
//! beside the app `Clock`). Persistence goes through the existing
//! storage traits in later steps; repositories are not ported here.
//!
//! Approved divergences from Kotlin (docs/phase3-design.md Appendix A):
//! - Q3: effective sources are forced (Nuvio progress / Local library)
//!   in `ruvio_models::effective_*` — provider payloads still
//!   round-trip untouched, stored preferences are never rewritten.
//! - Q5: series primary action returns an action *kind*, no label.

pub mod continuity;
pub mod display;
pub mod library_rules;
pub mod policies;
pub mod progress;
pub mod release_dates;
pub mod watched;

pub use continuity::*;
pub use display::*;
pub use library_rules::*;
pub use policies::*;
pub use progress::*;
pub use release_dates::*;
pub use watched::*;
