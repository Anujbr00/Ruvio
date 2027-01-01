//! Library display settings: pure sort/projection functions. Ports the
//! pure parts of `features/library/LibraryDisplaySettings.kt`
//! (approved Q6-A). The Flow-backed repository is deferred with the UI.

use ruvio_models::{LibraryItem, LibrarySection, LibrarySourceMode, TrackingListStatus};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeMap;

/// Kotlin `LOCAL_LIBRARY_ALL_KEY` (LibraryStatusTabs.kt).
pub const LOCAL_LIBRARY_ALL_KEY: &str = "local:all";

/// Ports `LibraryLayoutMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LibraryLayoutMode {
    #[serde(rename = "HORIZONTAL")]
    Horizontal,
    #[serde(rename = "VERTICAL")]
    Vertical,
}

impl LibraryLayoutMode {
    pub fn from_name(value: Option<&str>) -> Self {
        match value {
            Some("VERTICAL") => Self::Vertical,
            _ => Self::Horizontal,
        }
    }
}

/// Ports `LibrarySortOption` (declaration order matters).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LibrarySortOption {
    #[serde(rename = "DEFAULT")]
    Default,
    #[serde(rename = "ADDED_DESC")]
    AddedDesc,
    #[serde(rename = "ADDED_ASC")]
    AddedAsc,
    #[serde(rename = "RELEASED_DESC")]
    ReleasedDesc,
    #[serde(rename = "RELEASED_ASC")]
    ReleasedAsc,
    #[serde(rename = "TITLE_ASC")]
    TitleAsc,
    #[serde(rename = "TITLE_DESC")]
    TitleDesc,
}

impl LibrarySortOption {
    pub const ALL: [LibrarySortOption; 7] = [
        Self::Default,
        Self::AddedDesc,
        Self::AddedAsc,
        Self::ReleasedDesc,
        Self::ReleasedAsc,
        Self::TitleAsc,
        Self::TitleDesc,
    ];

    pub fn from_name(value: Option<&str>) -> Self {
        Self::ALL
            .iter()
            .copied()
            .find(|o| o.name() == value.unwrap_or(""))
            .unwrap_or(Self::Default)
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Default => "DEFAULT",
            Self::AddedDesc => "ADDED_DESC",
            Self::AddedAsc => "ADDED_ASC",
            Self::ReleasedDesc => "RELEASED_DESC",
            Self::ReleasedAsc => "RELEASED_ASC",
            Self::TitleAsc => "TITLE_ASC",
            Self::TitleDesc => "TITLE_DESC",
        }
    }
}

/// Ports `LibraryWatchedFilter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LibraryWatchedFilter {
    #[default]
    #[serde(rename = "ALL")]
    All,
    #[serde(rename = "WATCHED")]
    Watched,
    #[serde(rename = "UNWATCHED")]
    Unwatched,
}

/// Ports `LibraryDisplaySettingsUiState`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LibraryDisplaySettingsUiState {
    #[serde(rename = "layoutMode")]
    pub layout_mode: LibraryLayoutMode,
    #[serde(rename = "sortOption")]
    pub sort_option: LibrarySortOption,
    #[serde(rename = "selectedSectionKey")]
    pub selected_section_key: Option<String>,
    #[serde(rename = "selectedType")]
    pub selected_type: Option<String>,
}

impl Default for LibraryLayoutMode {
    fn default() -> Self {
        Self::Horizontal
    }
}

impl Default for LibrarySortOption {
    fn default() -> Self {
        Self::Default
    }
}

/// Ports `LibrarySourceMode.isRemoteTrackingSource`.
pub fn is_remote_tracking_source(source_mode: LibrarySourceMode) -> bool {
    source_mode != LibrarySourceMode::Local
}

/// Ports `availableLibrarySortOptions`.
pub fn available_library_sort_options(source_mode: LibrarySourceMode) -> Vec<LibrarySortOption> {
    let release_options = [LibrarySortOption::ReleasedDesc, LibrarySortOption::ReleasedAsc];
    if source_mode == LibrarySourceMode::MdbList {
        return LibrarySortOption::ALL.to_vec();
    }
    if is_remote_tracking_source(source_mode) {
        return LibrarySortOption::ALL
            .iter()
            .copied()
            .filter(|o| !release_options.contains(o))
            .collect();
    }
    LibrarySortOption::ALL
        .iter()
        .copied()
        .filter(|o| *o != LibrarySortOption::Default && !release_options.contains(o))
        .collect()
}

/// Ports `effectiveLibrarySortOption`.
pub fn effective_library_sort_option(
    selected: LibrarySortOption,
    source_mode: LibrarySourceMode,
) -> LibrarySortOption {
    if available_library_sort_options(source_mode).contains(&selected) {
        return selected;
    }
    if is_remote_tracking_source(source_mode) {
        LibrarySortOption::Default
    } else {
        LibrarySortOption::AddedDesc
    }
}

fn is_blank(s: &str) -> bool {
    s.trim().is_empty()
}

/// Ports `libraryTitleTieBreakKey`: name (unless blank → id), lowercased.
pub fn library_title_tie_break_key(item: &LibraryItem) -> String {
    let base = if is_blank(&item.name) {
        item.id.clone()
    } else {
        item.name.clone()
    };
    base.to_lowercase()
}

fn is_regex_whitespace(c: char) -> bool {
    // Kotlin Regex \s without UNICODE_CHARACTER_CLASS: [ \t\n\x0B\f\r]
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

/// Ports `libraryTitleSortKey`: tie-break key trimmed, leading article
/// (`^(the|an|a)\s+`, case-insensitive) removed.
pub fn library_title_sort_key(item: &LibraryItem) -> String {
    let trimmed = library_title_tie_break_key(item);
    let trimmed = trimmed.trim().to_string();
    for article in ["the", "an", "a"] {
        if let Some(rest) = trimmed.strip_prefix(article) {
            if rest.starts_with(is_regex_whitespace) {
                return rest.trim_start_matches(is_regex_whitespace).to_string();
            }
        }
    }
    trimmed
}

/// Ports `libraryReleaseYear`: first `\d{4}` run in `releaseInfo`.
pub fn library_release_year(item: &LibraryItem) -> Option<i64> {
    let info = item.release_info.as_deref()?;
    let bytes = info.as_bytes();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i..i + 4].iter().all(|b| b.is_ascii_digit()) {
            return info[i..i + 4].parse().ok();
        }
        i += 1;
    }
    None
}

fn provider_order_cmp(
    ranks: &BTreeMap<String, i64>,
    a: &LibraryItem,
    b: &LibraryItem,
) -> Ordering {
    let ra = ranks
        .get(&library_display_item_key(a))
        .copied()
        .unwrap_or(i64::MAX);
    let rb = ranks
        .get(&library_display_item_key(b))
        .copied()
        .unwrap_or(i64::MAX);
    ra.cmp(&rb).then_with(|| a.id.cmp(&b.id))
}

/// Ports `sortLibraryItems`.
pub fn sort_library_items(
    items: &[LibraryItem],
    selected: LibrarySortOption,
    source_mode: LibrarySourceMode,
    list_key: Option<&str>,
    provider_order: Option<&BTreeMap<String, i64>>,
) -> Vec<LibraryItem> {
    let mut sorted: Vec<LibraryItem> = items.to_vec();
    let effective = effective_library_sort_option(selected, source_mode);
    match effective {
        LibrarySortOption::Default => {
            sorted.sort_by(|a, b| {
                let rank = |item: &LibraryItem| -> i64 {
                    list_key
                        .and_then(|k| item.list_ranks.get(k).copied())
                        .or(item.trakt_rank)
                        .unwrap_or(i64::MAX)
                };
                rank(a)
                    .cmp(&rank(b))
                    .then_with(|| b.saved_at_epoch_ms.cmp(&a.saved_at_epoch_ms))
                    .then_with(|| {
                        library_title_tie_break_key(a)
                            .cmp(&library_title_tie_break_key(b))
                    })
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        LibrarySortOption::AddedDesc
        | LibrarySortOption::AddedAsc
        | LibrarySortOption::ReleasedDesc
        | LibrarySortOption::ReleasedAsc => {
            if let Some(ranks) = provider_order {
                sorted.sort_by(|a, b| provider_order_cmp(ranks, a, b));
            } else {
                match effective {
                    LibrarySortOption::AddedDesc => sorted.sort_by(|a, b| {
                        b.saved_at_epoch_ms
                            .cmp(&a.saved_at_epoch_ms)
                            .then_with(|| {
                                library_title_tie_break_key(a)
                                    .cmp(&library_title_tie_break_key(b))
                            })
                            .then_with(|| a.id.cmp(&b.id))
                    }),
                    LibrarySortOption::AddedAsc => sorted.sort_by(|a, b| {
                        a.saved_at_epoch_ms
                            .cmp(&b.saved_at_epoch_ms)
                            .then_with(|| {
                                library_title_tie_break_key(a)
                                    .cmp(&library_title_tie_break_key(b))
                            })
                            .then_with(|| a.id.cmp(&b.id))
                    }),
                    LibrarySortOption::ReleasedDesc => sorted.sort_by(|a, b| {
                        // compareByDescending on nullable year: nulls last.
                        let ya = library_release_year(a);
                        let yb = library_release_year(b);
                        let ord = match (ya, yb) {
                            (Some(x), Some(y)) => y.cmp(&x),
                            (Some(_), None) => Ordering::Less,
                            (None, Some(_)) => Ordering::Greater,
                            (None, None) => Ordering::Equal,
                        };
                        ord.then_with(|| {
                            library_title_tie_break_key(a)
                                .cmp(&library_title_tie_break_key(b))
                        })
                        .then_with(|| a.id.cmp(&b.id))
                    }),
                    _ => sorted.sort_by(|a, b| {
                        // RELEASED_ASC: nullsLast year ascending.
                        let ya = library_release_year(a);
                        let yb = library_release_year(b);
                        let ord = match (ya, yb) {
                            (Some(x), Some(y)) => x.cmp(&y),
                            (Some(_), None) => Ordering::Less,
                            (None, Some(_)) => Ordering::Greater,
                            (None, None) => Ordering::Equal,
                        };
                        ord.then_with(|| {
                            library_title_tie_break_key(a)
                                .cmp(&library_title_tie_break_key(b))
                        })
                        .then_with(|| a.id.cmp(&b.id))
                    }),
                }
            }
        }
        LibrarySortOption::TitleAsc => {
            sorted.sort_by(|a, b| {
                library_title_sort_key(a)
                    .cmp(&library_title_sort_key(b))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        LibrarySortOption::TitleDesc => {
            sorted.sort_by(|a, b| {
                library_title_sort_key(b)
                    .cmp(&library_title_sort_key(a))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
    }
    sorted
}

/// Ports `sortLibrarySections`.
pub fn sort_library_sections(
    sections: &[LibrarySection],
    selected: LibrarySortOption,
    source_mode: LibrarySourceMode,
    provider_orders: &BTreeMap<String, BTreeMap<String, i64>>,
) -> Vec<LibrarySection> {
    sections
        .iter()
        .map(|section| {
            let mut out = section.clone();
            out.items = sort_library_items(
                &section.items,
                selected,
                source_mode,
                Some(&section.media_type),
                provider_orders.get(&section.media_type),
            );
            out
        })
        .collect()
}

/// Ports `String.normalizedLibraryType()`: trim + lowercase.
pub fn normalized_library_type(value: &str) -> String {
    value.trim().to_lowercase()
}

/// Ports `libraryDisplayItemKey`.
pub fn library_display_item_key(item: &LibraryItem) -> String {
    format!("{}:{}", normalized_library_type(&item.media_type), item.id.trim())
}

fn has_library_genre(item: &LibraryItem, genre: &str) -> bool {
    item.genres
        .iter()
        .any(|g| g.trim().eq_ignore_ascii_case(genre))
}

/// Ports `LibraryVerticalEntry`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryVerticalEntry {
    pub item: LibraryItem,
    pub section: LibrarySection,
}

/// Ports `LibraryFilterOption`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryFilterOption {
    pub key: String,
    pub count: i64,
}

/// Ports `LibraryVerticalProjection`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryVerticalProjection {
    #[serde(rename = "availableSections")]
    pub available_sections: Vec<LibrarySection>,
    #[serde(rename = "selectedSectionKey")]
    pub selected_section_key: Option<String>,
    #[serde(rename = "availableTypes")]
    pub available_types: Vec<String>,
    #[serde(rename = "selectedType")]
    pub selected_type: Option<String>,
    pub entries: Vec<LibraryVerticalEntry>,
    #[serde(rename = "typeCounts")]
    pub type_counts: BTreeMap<String, i64>,
    #[serde(rename = "allTypesCount")]
    pub all_types_count: i64,
    #[serde(rename = "availableGenres")]
    pub available_genres: Vec<LibraryFilterOption>,
    #[serde(rename = "selectedGenre")]
    pub selected_genre: Option<String>,
    #[serde(rename = "availableYears")]
    pub available_years: Vec<LibraryFilterOption>,
    #[serde(rename = "selectedYear")]
    pub selected_year: Option<String>,
}

const LIBRARY_TYPE_ORDER: [&str; 5] = ["movie", "series", "tv", "show", "anime"];

/// Ports `buildLibraryVerticalProjection`.
#[allow(clippy::too_many_arguments)]
pub fn build_library_vertical_projection(
    sections: &[LibrarySection],
    source_mode: LibrarySourceMode,
    selected_section_key: Option<&str>,
    selected_type: Option<&str>,
    sort_option: LibrarySortOption,
    provider_orders: &BTreeMap<String, BTreeMap<String, i64>>,
    selected_genre: Option<&str>,
    selected_year: Option<&str>,
    watched_filter: LibraryWatchedFilter,
    is_watched: &dyn Fn(&LibraryItem) -> bool,
) -> LibraryVerticalProjection {
    let available_sections: Vec<LibrarySection> =
        if is_remote_tracking_source(source_mode) {
            sections.to_vec()
        } else {
            let all_items: Vec<LibraryItem> =
                sections.iter().flat_map(|s| s.items.clone()).collect();
            let mut out = vec![LibrarySection {
                media_type: LOCAL_LIBRARY_ALL_KEY.to_string(),
                display_title: "All".to_string(),
                items: all_items,
            }];
            out.extend(sections.iter().cloned());
            out
        };

    let selected_section: Option<&LibrarySection> =
        if is_remote_tracking_source(source_mode) {
            sections
                .iter()
                .find(|s| Some(s.media_type.as_str()) == selected_section_key)
                .or_else(|| sections.first())
        } else {
            sections
                .iter()
                .find(|s| Some(s.media_type.as_str()) == selected_section_key)
        };

    let base_entries: Vec<LibraryVerticalEntry> = match selected_section {
        Some(section) => section
            .items
            .iter()
            .map(|item| LibraryVerticalEntry {
                item: item.clone(),
                section: section.clone(),
            })
            .collect(),
        None => sections
            .iter()
            .flat_map(|section| {
                section.items.iter().map(move |item| LibraryVerticalEntry {
                    item: item.clone(),
                    section: section.clone(),
                })
            })
            .collect(),
    };

    // Deduplicate by display key, first wins (insertion order preserved).
    let mut deduplicated: Vec<LibraryVerticalEntry> = Vec::new();
    let mut seen_keys: Vec<String> = Vec::new();
    for entry in base_entries {
        let key = library_display_item_key(&entry.item);
        if !seen_keys.contains(&key) {
            seen_keys.push(key);
            deduplicated.push(entry);
        }
    }

    let normalized_item_type = |item: &LibraryItem| -> String {
        normalized_library_type(item.media_category.as_deref().unwrap_or(&item.media_type))
    };

    let mut available_types: Vec<String> = Vec::new();
    for entry in &deduplicated {
        let t = normalized_item_type(&entry.item);
        if is_blank(&t) {
            continue;
        }
        if !available_types.contains(&t) {
            available_types.push(t);
        }
    }
    let type_order_index = |t: &str| -> usize {
        LIBRARY_TYPE_ORDER
            .iter()
            .position(|known| *known == t)
            .unwrap_or(LIBRARY_TYPE_ORDER.len())
    };
    available_types.sort_by(|a, b| {
        type_order_index(a)
            .cmp(&type_order_index(b))
            .then_with(|| a.cmp(b))
    });

    let effective_type = selected_type
        .map(normalized_library_type)
        .filter(|t| available_types.contains(t));

    let type_filtered_entries: Vec<&LibraryVerticalEntry> = deduplicated
        .iter()
        .filter(|entry| {
            effective_type.is_none()
                || effective_type.as_deref() == Some(normalized_item_type(&entry.item).as_str())
        })
        .collect();

    let effective_genre = selected_genre.filter(|genre| {
        type_filtered_entries
            .iter()
            .any(|entry| has_library_genre(&entry.item, genre))
    });
    let effective_year = selected_year.filter(|year| {
        type_filtered_entries.iter().any(|entry| {
            library_release_year(&entry.item).map(|y| y.to_string()).as_deref() == Some(*year)
        })
    });

    // Genre options (respecting effective year), counts, sorted by lowercase key.
    let genre_counts = |year_filter_active: bool| -> Vec<LibraryFilterOption> {
        let mut counts: BTreeMap<String, i64> = BTreeMap::new();
        for entry in &type_filtered_entries {
            if year_filter_active {
                if library_release_year(&entry.item).map(|y| y.to_string()).as_deref()
                    != effective_year
                {
                    continue;
                }
            }
            for genre in entry.item.genres.iter().map(|g| g.trim()).filter(|g| !is_blank(g)) {
                *counts.entry(genre.to_string()).or_insert(0) += 1;
            }
        }
        let mut options: Vec<LibraryFilterOption> = counts
            .into_iter()
            .map(|(key, count)| LibraryFilterOption { key, count })
            .collect();
        options.sort_by(|a, b| a.key.to_lowercase().cmp(&b.key.to_lowercase()));
        options
    };
    let genre_options = genre_counts(effective_year.is_some());

    // Year options (respecting effective genre), sorted by key descending.
    let mut year_counts: BTreeMap<String, i64> = BTreeMap::new();
    for entry in &type_filtered_entries {
        if let Some(genre) = effective_genre {
            if !has_library_genre(&entry.item, genre) {
                continue;
            }
        }
        if let Some(year) = library_release_year(&entry.item).map(|y| y.to_string()) {
            *year_counts.entry(year).or_insert(0) += 1;
        }
    }
    let mut year_options: Vec<LibraryFilterOption> = year_counts
        .into_iter()
        .map(|(key, count)| LibraryFilterOption { key, count })
        .collect();
    year_options.sort_by(|a, b| b.key.cmp(&a.key));

    let entries_for_type_counts: Vec<&LibraryVerticalEntry> = deduplicated
        .iter()
        .filter(|entry| {
            (effective_genre.is_none()
                || has_library_genre(&entry.item, effective_genre.unwrap_or("")))
                && (effective_year.is_none()
                    || library_release_year(&entry.item)
                        .map(|y| y.to_string())
                        .as_deref()
                        == effective_year)
        })
        .collect();
    let mut type_counts: BTreeMap<String, i64> = BTreeMap::new();
    for entry in &entries_for_type_counts {
        *type_counts
            .entry(normalized_item_type(&entry.item))
            .or_insert(0) += 1;
    }

    let filtered_entries: Vec<&LibraryVerticalEntry> = type_filtered_entries
        .iter()
        .copied()
        .filter(|entry| {
            if let Some(genre) = effective_genre {
                if !has_library_genre(&entry.item, genre) {
                    return false;
                }
            }
            if let Some(year) = effective_year {
                if library_release_year(&entry.item).map(|y| y.to_string()).as_deref()
                    != Some(year)
                {
                    return false;
                }
            }
            match watched_filter {
                LibraryWatchedFilter::All => true,
                LibraryWatchedFilter::Watched => is_watched(&entry.item),
                LibraryWatchedFilter::Unwatched => !is_watched(&entry.item),
            }
        })
        .collect();

    let mut entry_by_key: BTreeMap<String, LibraryVerticalEntry> = BTreeMap::new();
    for entry in &filtered_entries {
        entry_by_key.insert(library_display_item_key(&entry.item), (*entry).clone());
    }
    let filtered_items: Vec<LibraryItem> =
        filtered_entries.iter().map(|e| e.item.clone()).collect();
    let selected_type_key = selected_section.map(|s| s.media_type.as_str());
    let sorted_items = sort_library_items(
        &filtered_items,
        sort_option,
        source_mode,
        selected_type_key,
        selected_type_key.and_then(|k| provider_orders.get(k)),
    );
    let sorted_entries: Vec<LibraryVerticalEntry> = sorted_items
        .iter()
        .filter_map(|item| entry_by_key.get(&library_display_item_key(item)).cloned())
        .collect();

    let output_selected_section_key = match selected_section {
        Some(section) => Some(section.media_type.clone()),
        None => {
            if is_remote_tracking_source(source_mode) {
                None
            } else {
                Some(LOCAL_LIBRARY_ALL_KEY.to_string())
            }
        }
    };

    LibraryVerticalProjection {
        available_sections,
        selected_section_key: output_selected_section_key,
        available_types,
        selected_type: effective_type,
        entries: sorted_entries,
        type_counts,
        all_types_count: entries_for_type_counts.len() as i64,
        available_genres: genre_options,
        selected_genre: effective_genre.map(|s| s.to_string()),
        available_years: year_options,
        selected_year: effective_year.map(|s| s.to_string()),
    }
}

/// Stored form (snake_case wire names, defaults always encoded).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredLibraryDisplaySettings {
    #[serde(default, rename = "layout_mode")]
    layout_mode: String,
    #[serde(default, rename = "sort_option")]
    sort_option: String,
    #[serde(rename = "selected_section_key")]
    selected_section_key: Option<String>,
    #[serde(rename = "selected_type")]
    selected_type: Option<String>,
}

/// Ports `encodeLibraryDisplaySettings`.
pub fn encode_library_display_settings(state: &LibraryDisplaySettingsUiState) -> String {
    let stored = StoredLibraryDisplaySettings {
        layout_mode: match state.layout_mode {
            LibraryLayoutMode::Horizontal => "HORIZONTAL".to_string(),
            LibraryLayoutMode::Vertical => "VERTICAL".to_string(),
        },
        sort_option: state.sort_option.name().to_string(),
        selected_section_key: state.selected_section_key.clone(),
        selected_type: state.selected_type.clone(),
    };
    serde_json::to_string(&stored).unwrap_or_default()
}

/// Ports `decodeLibraryDisplaySettings`: blank/invalid payload, unknown
/// enum names and missing fields fall back to defaults field-by-field.
pub fn decode_library_display_settings(payload: Option<&str>) -> LibraryDisplaySettingsUiState {
    let stored = payload
        .filter(|p| !p.trim().is_empty())
        .and_then(|p| serde_json::from_str::<StoredLibraryDisplaySettings>(p).ok());
    match stored {
        Some(stored) => LibraryDisplaySettingsUiState {
            layout_mode: LibraryLayoutMode::from_name(Some(&stored.layout_mode)),
            sort_option: LibrarySortOption::from_name(Some(&stored.sort_option)),
            selected_section_key: stored.selected_section_key,
            selected_type: stored.selected_type,
        },
        None => LibraryDisplaySettingsUiState::default(),
    }
}

// ---------- Local status sections (LibraryStatusTabs.kt) ----------

/// Kotlin `LOCAL_LIBRARY_STATUS_GROUP` (LibraryStatusTabs.kt).
pub const LOCAL_LIBRARY_STATUS_GROUP: &str = "local:status";

/// Status iteration order for section grouping: Kotlin
/// `TrackingListStatus.entries` declaration order.
pub const TRACKING_LIST_STATUS_ORDER: [TrackingListStatus; 5] = [
    TrackingListStatus::Watching,
    TrackingListStatus::PlanToWatch,
    TrackingListStatus::OnHold,
    TrackingListStatus::Completed,
    TrackingListStatus::Dropped,
];

/// Ports `localLibraryStatusKey(status)`:
/// `"local:status:{wireValue}"`.
pub fn local_library_status_key(status: TrackingListStatus) -> String {
    format!("{}:{}", LOCAL_LIBRARY_STATUS_GROUP, status.wire_value())
}

/// Ports `isLocalLibraryStatusKey(key)`.
pub fn is_local_library_status_key(key: &str) -> bool {
    TRACKING_LIST_STATUS_ORDER
        .iter()
        .any(|status| local_library_status_key(*status) == key)
}

/// Fallback title for `TrackingListStatus.localizedTitle()` (the
/// Kotlin `localizedStringOrDefault` fallback strings; shells swap
/// in localized resources).
pub fn tracking_status_title(status: TrackingListStatus) -> &'static str {
    match status {
        TrackingListStatus::Watching => "Watching",
        TrackingListStatus::PlanToWatch => "Plan to Watch",
        TrackingListStatus::OnHold => "On Hold",
        TrackingListStatus::Completed => "Completed",
        TrackingListStatus::Dropped => "Dropped",
    }
}

/// Ports `localLibraryStatusSections(items)`: groups items by
/// effective status in enum order, omitting empty groups. Input
/// order is preserved within each group (Kotlin `publish()` sorts
/// by `savedAtEpochMs` desc first).
pub fn local_library_status_sections(items: &[LibraryItem]) -> Vec<LibrarySection> {
    let mut sections = Vec::new();
    for status in TRACKING_LIST_STATUS_ORDER {
        let group: Vec<LibraryItem> = items
            .iter()
            .filter(|item| item.effective_status() == status)
            .cloned()
            .collect();
        if !group.is_empty() {
            sections.push(LibrarySection {
                media_type: local_library_status_key(status),
                display_title: tracking_status_title(status).to_string(),
                items: group,
            });
        }
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_models::TrackingListStatus;

    fn item(id: &str, status: Option<TrackingListStatus>) -> LibraryItem {
        LibraryItem {
            id: id.to_string(),
            media_type: "movie".to_string(),
            name: id.to_string(),
            status,
            ..Default::default()
        }
    }

    // NOT execution-compared — mirrors LibraryStatusTabs.kt
    // `localLibraryStatusSections` (enum order, empty omitted,
    // effective-status grouping for status-less rows).
    #[test]
    fn status_sections_group_in_enum_order() {
        let items = vec![
            item("done", Some(TrackingListStatus::Completed)),
            item("watching-1", Some(TrackingListStatus::Watching)),
            item("unstatused", None),
            item("watching-2", Some(TrackingListStatus::Watching)),
        ];
        let sections = local_library_status_sections(&items);
        let keys: Vec<&str> = sections.iter().map(|s| s.media_type.as_str()).collect();
        assert_eq!(
            keys,
            [
                "local:status:watching",
                "local:status:plantowatch",
                "local:status:completed"
            ],
            "enum order, empty hold/dropped omitted"
        );
        assert_eq!(sections[0].display_title, "Watching");
        let watching_ids: Vec<&str> =
            sections[0].items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(watching_ids, ["watching-1", "watching-2"], "input order kept");
        assert_eq!(sections[1].items[0].id, "unstatused", "null status groups as plan-to-watch");
        assert!(is_local_library_status_key("local:status:hold"));
        assert!(!is_local_library_status_key("local:all"));
        assert!(!is_local_library_status_key("local:status:bogus"));
    }
}
