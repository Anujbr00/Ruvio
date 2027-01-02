//! Shared data models for Ruvio.
//!
//! Every type here mirrors a Kotlin data class/enum of the same name in the
//! Nuvio (Kotlin Multiplatform) app so wire formats stay identical:
//! Stremio addon JSON is camelCase, Supabase (PostgREST/RPC) columns are
//! snake_case, and persisted local state matches the Kotlin serializers.

pub mod addon;
pub mod collection;
pub mod debrid;
pub mod download;
pub mod library;
pub mod media;
pub mod party;
pub mod plugin;
pub mod profile;
pub mod server;
pub mod stream;
pub mod tracking;
pub mod watching;
pub mod usenet;
pub mod misc;

pub use addon::*;
pub use collection::*;
pub use debrid::*;
pub use download::*;
pub use library::*;
pub use media::*;
pub use misc::*;
pub use party::*;
pub use plugin::*;
pub use profile::*;
pub use server::*;
pub use stream::*;
pub use tracking::*;
pub use watching::*;
pub use usenet::*;
