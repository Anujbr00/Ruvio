//! Renderer-agnostic UI state: per-tab back stacks, selected tab, theme
//! selection, and async screen state (`Idle/Loading/Ready/Error`) shared
//! by every shell. Shells own the event loop; this module owns the data.

use serde::{Deserialize, Serialize};

use super::nav::{AppTab, Route};
use super::theme::{AppTheme, NuvioTheme};

/// Generic async screen state (Kotlin `UiState` equivalents).
#[derive(Debug, Clone, PartialEq)]
pub enum AsyncState<T> {
    Idle,
    Loading,
    Ready(T),
    Error(String),
}

impl<T> AsyncState<T> {
    pub fn is_loading(&self) -> bool {
        matches!(self, AsyncState::Loading)
    }

    pub fn data(&self) -> Option<&T> {
        match self {
            AsyncState::Ready(data) => Some(data),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            AsyncState::Error(message) => Some(message),
            _ => None,
        }
    }
}

/// Navigation state with one back stack per tab (Kotlin behaviour:
/// switching tabs preserves each tab's stack; re-tapping the current tab
/// pops to its root).
#[derive(Debug, Clone)]
pub struct NavigationState {
    pub current_tab: AppTab,
    stacks: [Vec<Route>; 4],
}

fn tab_index(tab: AppTab) -> usize {
    match tab {
        AppTab::Home => 0,
        AppTab::Search => 1,
        AppTab::Library => 2,
        AppTab::Settings => 3,
    }
}

impl Default for NavigationState {
    fn default() -> Self {
        Self {
            current_tab: AppTab::Home,
            stacks: [vec![Route::Tabs], vec![Route::Tabs], vec![Route::Tabs], vec![Route::Tabs]],
        }
    }
}

impl NavigationState {
    pub fn stack(&self) -> &[Route] {
        &self.stacks[tab_index(self.current_tab)]
    }

    pub fn current(&self) -> &Route {
        self.stack().last().unwrap_or(&Route::Tabs)
    }

    /// Push with single-top semantics: the same `navigation_identity` is
    /// not duplicated on top of itself.
    pub fn navigate(&mut self, route: Route) {
        if let Some(tab) = route.preferred_tab() {
            if tab != self.current_tab {
                self.current_tab = tab;
            }
        }
        let identity = route.navigation_identity();
        let stack = &mut self.stacks[tab_index(self.current_tab)];
        if stack.last().is_some_and(|top| top.navigation_identity() == identity) {
            return;
        }
        stack.push(route);
    }

    /// Pop one destination; returns false at a tab root (shell would exit).
    pub fn go_back(&mut self) -> bool {
        let stack = &mut self.stacks[tab_index(self.current_tab)];
        if stack.len() > 1 {
            stack.pop();
            true
        } else {
            false
        }
    }

    /// Tab tap: switching preserves stacks; re-tapping pops to root.
    pub fn select_tab(&mut self, tab: AppTab) {
        if tab == self.current_tab {
            let stack = &mut self.stacks[tab_index(tab)];
            stack.truncate(1);
        } else {
            self.current_tab = tab;
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.stack().len() > 1
    }
}

/// Top-level app state every shell drives.
#[derive(Debug, Clone)]
pub struct AppUiState {
    pub theme: NuvioTheme,
    pub navigation: NavigationState,
    /// Whether the signed-in chrome shows (auth gate on cold start).
    pub signed_in: bool,
    /// Last home rails, so returning to Home doesn't flash empty.
    pub home_rails: Vec<super::viewmodel::Rail>,
}

impl Default for AppUiState {
    fn default() -> Self {
        Self {
            theme: NuvioTheme::new(AppTheme::White, false),
            navigation: NavigationState::default(),
            signed_in: false,
            home_rails: Vec::new(),
        }
    }
}

/// Persisted UI preferences (serialized by platform storage in shells).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiPreferences {
    pub theme: AppTheme,
    pub amoled: bool,
    pub last_tab: AppTab,
    /// Whether the bottom bar is shown on the desktop shell (Kotlin
    /// `ShowBottomBar`: off on TVs/tablets-wide in some configs).
    pub show_bottom_bar: bool,
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            theme: AppTheme::White,
            amoled: false,
            last_tab: AppTab::Home,
            show_bottom_bar: true,
        }
    }
}

impl UiPreferences {
    pub fn theme(&self) -> NuvioTheme {
        NuvioTheme::new(self.theme, self.amoled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacks_preserved_across_tabs() {
        let mut nav = NavigationState::default();
        nav.navigate(Route::detail("series", "tt1", "Dark"));
        nav.select_tab(AppTab::Library);
        nav.navigate(Route::Downloads);
        nav.select_tab(AppTab::Home);
        assert_eq!(nav.current().navigation_identity(), "detail:series:tt1");
        // Re-tap current tab pops to root.
        nav.select_tab(AppTab::Home);
        assert_eq!(nav.current(), &Route::Tabs);
        assert!(!nav.go_back());
    }

    #[test]
    fn single_top_dedupes() {
        let mut nav = NavigationState::default();
        let route = Route::detail("movie", "tt9", "Film");
        nav.navigate(route.clone());
        nav.navigate(route);
        assert_eq!(nav.stack().len(), 2);
    }

    #[test]
    fn downloads_prefers_library_tab() {
        let mut nav = NavigationState::default();
        nav.navigate(Route::Downloads);
        assert_eq!(nav.current_tab, AppTab::Library);
    }
}
