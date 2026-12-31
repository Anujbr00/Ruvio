//! Ruvio UI layer in pure Rust.
//!
//! This crate ports the presentation half of the Kotlin Compose UI
//! (`core/ui` theme/tokens, `AppScreenTab`, `navigation/Routes.kt`,
//! and per-screen derivations) into renderer-agnostic structs every
//! shell can drive:
//!
//! - [`theme`] — `ThemeColors.kt` palettes + `Tokens.kt` spacing/radii/
//!   opacity/motion/type/breakpoints, resolved into [`theme::NuvioTheme`].
//! - [`nav`] — tabs and routes with Kotlin chrome rules.
//! - [`viewmodel`] — poster/detail/continue-watching/profile/settings
//!   view-models mapped from `ruvio-models`.
//! - [`format`] — runtime/size/percent/episode-label/year formatting.
//! - [`state`] — back-stack navigation, async screen state, preferences.
//!
//! Rendering itself lives in shells: `ruvio-desktop` (egui) now, a
//! Kotlin Compose shell via `ruvio-ffi` later. Nothing here depends on
//! a window toolkit, so the same UI state compiles into both.

pub mod format;
pub mod nav;
pub mod state;
pub mod theme;
pub mod viewmodel;

pub use nav::{AppTab, Route};
pub use state::{AppUiState, AsyncState, NavigationState, UiPreferences};
pub use theme::{AppTheme, NuvioTheme, ThemeColors, ThemePalette};
pub use viewmodel::{ContinueWatchingCard, DetailView, PosterCard, ProfileChip, Rail, SettingsRow};
