//! Navigation model ported from `AppScreenTab.kt` and `navigation/Routes.kt`
//! (the routes shells actually push). Renderer-agnostic: shells keep a
//! back stack per tab; this file only defines destinations and their
//! chrome/tab affinities, mirroring the Kotlin `AppRoute` defaults.

use serde::{Deserialize, Serialize};

/// Top-level tabs (`AppScreenTab`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum AppTab {
    #[default]
    Home,
    Search,
    Library,
    Settings,
}

impl AppTab {
    pub fn all() -> [AppTab; 4] {
        [AppTab::Home, AppTab::Search, AppTab::Library, AppTab::Settings]
    }

    pub fn label(&self) -> &'static str {
        match self {
            AppTab::Home => "Home",
            AppTab::Search => "Search",
            AppTab::Library => "Library",
            AppTab::Settings => "Settings",
        }
    }

    /// Kotlin `fromName` defaults to Home on unknown names.
    pub fn from_name(name: &str) -> AppTab {
        AppTab::try_from_name(name).unwrap_or(AppTab::Home)
    }

    pub fn try_from_name(name: &str) -> Option<AppTab> {
        AppTab::all().into_iter().find(|t| t.label().eq_ignore_ascii_case(name))
    }
}

/// Destinations shells push onto a tab stack. Field-for-field subset of the
/// Kotlin sealed `AppRoute` hierarchy covering every screen the desktop
/// shell renders; add variants as shells grow (settings leaves, party
/// room, stream picker, player, ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Route {
    /// Tab root (also the implicit bottom of every stack).
    Tabs,
    Detail {
        media_type: String,
        id: String,
        title: Option<String>,
    },
    PersonDetail {
        person_id: i64,
        person_name: String,
    },
    EntityBrowse {
        entity_kind: String,
        entity_id: i64,
        entity_name: String,
    },
    SettingsPage {
        page: String,
        title: String,
    },
    Downloads,
    Calendar,
    Collections,
    Party {
        code: String,
    },
    Streams {
        launch_id: i64,
        title: String,
    },
    /// Full-screen playback (navigation chrome hidden, like Kotlin player).
    Playback {
        title: String,
        video_id: String,
    },
}

impl Route {
    pub fn detail(media_type: impl Into<String>, id: impl Into<String>, title: impl Into<String>) -> Self {
        Route::Detail {
            media_type: media_type.into(),
            id: id.into(),
            title: Some(title.into()),
        }
    }

    /// App-bar title, mirroring Kotlin `AppRoute.title` overrides.
    pub fn title(&self) -> Option<&str> {
        match self {
            Route::Tabs | Route::Downloads | Route::Calendar | Route::Collections => None,
            Route::Detail { title, .. } => title.as_deref(),
            Route::PersonDetail { person_name, .. } => Some(person_name),
            Route::EntityBrowse { entity_name, .. } => Some(entity_name),
            Route::SettingsPage { title, .. } => Some(title),
            Route::Party { code } => {
                if code.is_empty() {
                    Some("Watch Party")
                } else {
                    Some("Watch Party")
                }
            }
            Route::Streams { title, .. } => Some(title),
            Route::Playback { title, .. } => Some(title),
        }
    }

    /// Full-screen destinations (player) hide the tab bar, as in Kotlin.
    pub fn hides_navigation_bar(&self) -> bool {
        matches!(self, Route::Playback { .. })
    }

    /// Cross-tab routes select another tab's stack (Kotlin `preferredTabName`).
    pub fn preferred_tab(&self) -> Option<AppTab> {
        match self {
            Route::SettingsPage { .. } | Route::Party { .. } => Some(AppTab::Settings),
            Route::Downloads | Route::Calendar | Route::Collections => Some(AppTab::Library),
            _ => None,
        }
    }

    /// Stable identity for single-top semantics (Kotlin `navigationIdentity`).
    pub fn navigation_identity(&self) -> String {
        match self {
            Route::Tabs => "tabs".to_string(),
            Route::Detail { media_type, id, .. } => format!("detail:{media_type}:{id}"),
            Route::PersonDetail { person_id, .. } => format!("person:{person_id}"),
            Route::EntityBrowse { entity_kind, entity_id, .. } => format!("entity:{entity_kind}:{entity_id}"),
            Route::SettingsPage { page, .. } => format!("settings:{page}"),
            Route::Downloads => "downloads".to_string(),
            Route::Calendar => "calendar".to_string(),
            Route::Collections => "collections".to_string(),
            Route::Party { code } => format!("party:{code}"),
            Route::Streams { launch_id, .. } => format!("streams:{launch_id}"),
            Route::Playback { video_id, .. } => format!("playback:{video_id}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_names_round_trip() {
        for tab in AppTab::all() {
            assert_eq!(AppTab::from_name(tab.label()), tab);
        }
        assert_eq!(AppTab::from_name("nope"), AppTab::Home);
    }

    #[test]
    fn route_chrome_rules() {
        assert!(Route::Playback { title: "X".into(), video_id: "v1".into() }.hides_navigation_bar());
        assert!(!Route::Tabs.hides_navigation_bar());
        assert_eq!(Route::Downloads.preferred_tab(), Some(AppTab::Library));
        assert_eq!(Route::SettingsPage { page: "appearance".into(), title: "Appearance".into() }.title(), Some("Appearance"));
    }
}
