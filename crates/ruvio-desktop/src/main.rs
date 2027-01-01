//! Ruvio desktop shell — native window via egui/eframe.
//!
//! Renders `ruvio-ui` state (theme tokens, per-tab navigation, view
//! models) and, as the backend crates come online, drives them through
//! `ruvio-app`. The first milestone is the chrome itself: auth gate →
//! tab bar (Home/Search/Library/Settings) → rails/grids/details pushed
//! on per-tab back stacks, themed by the Kotlin-ported palettes.
//!
//! Run: `cargo run -p ruvio-desktop`

use eframe::egui;
use ruvio_models::{MetaPreview, WatchProgressEntry};
use ruvio_ui::format;
use ruvio_ui::nav::{AppTab, Route};
use ruvio_ui::state::{AppUiState, UiPreferences};
use ruvio_ui::theme::AppTheme;
use ruvio_ui::viewmodel::{ContinueWatchingCard, PosterCard, Rail};

struct RuvioDesktopApp {
    ui: AppUiState,
    /// Demo catalog until ruvio-app home/search wiring lands; marked
    /// clearly in the UI as preview data.
    demo_catalog: Vec<MetaPreview>,
    demo_continue: Vec<WatchProgressEntry>,
    search_query: String,
    email: String,
    password: String,
    auth_error: Option<String>,
}

impl RuvioDesktopApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let prefs = load_preferences();
        let theme = prefs.theme();
        apply_egui_theme(&cc.egui_ctx, &theme);
        let mut ui = AppUiState::default();
        ui.theme = theme;
        ui.navigation.current_tab = prefs.last_tab;
        Self {
            ui,
            demo_catalog: demo_catalog(),
            demo_continue: demo_continue(),
            search_query: String::new(),
            email: String::new(),
            password: String::new(),
            auth_error: None,
        }
    }

    fn set_theme(&mut self, theme_name: AppTheme, ctx: &egui::Context) {
        let mut prefs = self.ui.theme.app_theme;
        let mut amoled = self.ui.theme.amoled;
        if prefs != theme_name {
            prefs = theme_name;
        } else {
            amoled = !amoled;
        }
        self.ui.theme = ruvio_ui::theme::NuvioTheme::new(prefs, amoled);
        apply_egui_theme(ctx, &self.ui.theme);
        save_preferences(&UiPreferences {
            theme: prefs,
            amoled,
            last_tab: self.ui.navigation.current_tab,
            show_bottom_bar: true,
        });
    }
}

fn load_preferences() -> UiPreferences {
    if let Some(path) = preferences_path() {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(prefs) = serde_json::from_str::<UiPreferences>(&text) {
                return prefs;
            }
        }
    }
    UiPreferences::default()
}

fn save_preferences(prefs: &UiPreferences) {
    if let Some(path) = preferences_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string_pretty(prefs) {
            let _ = std::fs::write(&path, text);
        }
    }
}

fn preferences_path() -> Option<std::path::PathBuf> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
    Some(dir.join("ruvio").join("ui-preferences.json"))
}

fn color32(hex: u32) -> egui::Color32 {
    egui::Color32::from_rgb(((hex >> 16) & 0xFF) as u8, ((hex >> 8) & 0xFF) as u8, (hex & 0xFF) as u8)
}

fn apply_egui_theme(ctx: &egui::Context, theme: &ruvio_ui::theme::NuvioTheme) {
    let c = &theme.colors;
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = color32(c.background);
    visuals.window_fill = color32(c.surface);
    visuals.extreme_bg_color = color32(c.background);
    visuals.faint_bg_color = color32(c.surface_card);
    visuals.override_text_color = Some(color32(c.text_primary));
    ctx.set_visuals(visuals);
}

fn demo_catalog() -> Vec<MetaPreview> {
    let trending = ["Dune: Part Two", "Oppenheimer", "Poor Things", "The Batman", "Top Gun: Maverick", "Severance", "Shogun", "The Last of Us"];
    let mut out = Vec::new();
    for (i, title) in trending.iter().enumerate() {
        out.push(MetaPreview {
            id: format!("tmdb:demo{i}"),
            media_type: if i % 3 == 2 { "series".into() } else { "movie".into() },
            name: title.to_string(),
            release_info: Some(format!("{}", 2023 + (i % 3))),
            imdb_rating: Some(format!("{:.1}", 7.5 + (i as f64 % 2.0) * 0.4 + 0.5)),
            ..Default::default()
        });
    }
    out
}

fn demo_continue() -> Vec<WatchProgressEntry> {
    vec![
        WatchProgressEntry {
            extra: Default::default(),
            last_source_url: None,
            content_type: "series".into(),
            parent_meta_id: "tmdb:demo6".into(),
            parent_meta_type: "series".into(),
            video_id: "tmdb:demo6:1:4".into(),
            title: "Shogun".into(),
            logo: None,
            poster: None,
            background: None,
            episode_title: Some("Anjin".into()),
            episode_thumbnail: None,
            season_number: Some(1),
            episode_number: Some(4),
            last_position_ms: 1_800_000,
            duration_ms: 3_600_000,
            last_updated_epoch_ms: 0,
            provider_name: None,
            provider_addon_id: None,
            last_stream_title: None,
            last_stream_subtitle: None,
            pause_description: None,
            is_completed: false,
            completion_fraction: Some(0.5),
            progress_percent: Some(50.0),
            source: "local".into(),
            tracking_provider_id: None,
            tracking_provider_item_id: None,
            tracking_source_url: None,
            progress_key: None,
            excluded_next_up_seasons: Default::default(),
        },
        WatchProgressEntry {
            extra: Default::default(),
            last_source_url: None,
            content_type: "movie".into(),
            parent_meta_id: "tmdb:demo0".into(),
            parent_meta_type: "movie".into(),
            video_id: "tmdb:demo0".into(),
            title: "Dune: Part Two".into(),
            logo: None,
            poster: None,
            background: None,
            season_number: None,
            episode_number: None,
            episode_title: None,
            episode_thumbnail: None,
            last_position_ms: 5_400_000,
            duration_ms: 9_960_000,
            last_updated_epoch_ms: 0,
            provider_name: None,
            provider_addon_id: None,
            last_stream_title: None,
            last_stream_subtitle: None,
            pause_description: None,
            is_completed: false,
            completion_fraction: Some(0.54),
            progress_percent: Some(54.0),
            source: "local".into(),
            tracking_provider_id: None,
            tracking_provider_item_id: None,
            tracking_source_url: None,
            progress_key: None,
            excluded_next_up_seasons: Default::default(),
        },
    ]
}

impl eframe::App for RuvioDesktopApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // --- Auth gate (Kotlin cold-start behaviour) ---
        if !self.ui.signed_in {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(80.0);
                    ui.heading("Ruvio");
                    ui.label("Sign in to continue");
                    ui.add_space(12.0);
                    ui.add(egui::TextEdit::singleline(&mut self.email).hint_text("Email"));
                    ui.add(egui::TextEdit::singleline(&mut self.password).password(true).hint_text("Password"));
                    if let Some(err) = &self.auth_error {
                        ui.colored_label(color32(0xFF_E36A8A), err);
                    }
                    if ui.button("Sign in").clicked() {
                        // ruvio-auth wiring lands with the app crate;
                        // the shell gate mirrors the Kotlin flow shape.
                        if self.email.trim().is_empty() || self.password.is_empty() {
                            self.auth_error = Some("Enter your email and password.".into());
                        } else {
                            self.ui.signed_in = true;
                        }
                    }
                    if ui.button("Continue as guest").clicked() {
                        self.ui.signed_in = true;
                    }
                });
            });
            return;
        }

        let current = self.ui.navigation.current().clone();
        let hides_nav = current.hides_navigation_bar();

        // --- Top bar (app-bar title per Kotlin AppRoute.title) ---
        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.ui.navigation.can_go_back() && ui.button("‹ Back").clicked() {
                    self.ui.navigation.go_back();
                }
                if let Some(title) = current.title() {
                    ui.heading(title);
                } else {
                    ui.heading("Ruvio");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Sign out").clicked() {
                        self.ui.signed_in = false;
                    }
                });
            });
        });

        // --- Bottom navigation (hidden for fullscreen playback) ---
        let requested_tab;
        if !hides_nav {
            requested_tab = Some(egui::TopBottomPanel::bottom("nav_bar").show(ctx, |ui| {
                let mut clicked: Option<AppTab> = None;
                ui.horizontal(|ui| {
                    for tab in AppTab::all() {
                        let selected = self.ui.navigation.current_tab == tab;
                        let label = tab.label();
                        if ui.selectable_label(selected, label).clicked() {
                            clicked = Some(tab);
                        }
                    }
                });
                clicked
            }).inner);
        } else {
            requested_tab = None;
        }
        if let Some(Some(tab)) = requested_tab {
            self.ui.navigation.select_tab(tab);
        }

        // --- Content by route ---
        egui::CentralPanel::default().show(ctx, |ui| {
            match &current {
                Route::Tabs => self.show_tab_root(ctx, ui),
                Route::Detail { media_type, id, title } => self.show_detail(ctx, ui, media_type, id, title.as_deref()),
                Route::PersonDetail { person_id, person_name } => {
                    ui.heading(person_name);
                    ui.label(format!("Person #{person_id} — filmography loads from metadata service."));
                }
                Route::EntityBrowse { entity_kind, entity_id, entity_name } => {
                    ui.heading(entity_name);
                    ui.label(format!("Browse {entity_kind} #{entity_id}"));
                }
                Route::SettingsPage { page, title } => self.show_settings_page(ctx, ui, page, title),
                Route::Downloads => self.show_downloads(ui),
                Route::Calendar => {
                    ui.heading("Calendar");
                    ui.label("Upcoming episodes and premieres from your calendar series.");
                }
                Route::Collections => self.show_collections(ui),
                Route::Party { code } => {
                    ui.heading(if code.is_empty() { "Watch Party".into() } else { format!("Watch Party · {code}") });
                    ui.label("Create or join a room; playback stays in sync for everyone.");
                }
                Route::Streams { title, .. } => {
                    ui.heading(format!("Streams · {title}"));
                    ui.label("Stream sources from your addons and debrid providers appear here.");
                }
                Route::Playback { title, video_id } => self.show_playback(ui, title, video_id),
            }
        });
    }
}

impl RuvioDesktopApp {
    fn show_tab_root(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        match self.ui.navigation.current_tab {
            AppTab::Home => self.show_home(ui),
            AppTab::Search => self.show_search(ctx, ui),
            AppTab::Library => self.show_library(ui),
            AppTab::Settings => self.show_settings_root(ctx, ui),
        }
    }

    fn show_home(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.label("Preview data — wire ruvio-app home/catalog next.");
            ui.add_space(8.0);

            // Continue watching strip.
            if !self.demo_continue.is_empty() {
                let cards: Vec<ContinueWatchingCard> = self.demo_continue.iter().map(ContinueWatchingCard::from_entry).collect();
                ui.heading("Continue Watching");
                ui.horizontal_wrapped(|ui| {
                    for card in &cards {
                        let mut text = format!("{} · {}", card.title, card.progress_percent_label());
                        if !card.episode_label.is_empty() {
                            text.push_str(&format!(" · {}", card.episode_label));
                        }
                        if !card.remaining_label.is_empty() {
                            text.push_str(&format!(" · {}", card.remaining_label));
                        }
                        if ui.button(text).clicked() {
                            let route = Route::detail(card.media_type.clone(), card.parent_id.clone(), card.title.clone());
                            self.ui.navigation.navigate(route);
                        }
                    }
                });
                ui.add_space(12.0);
            }

            // Trending rail.
            let rail = Rail::from_previews("trending", "Trending", &self.demo_catalog);
            ui.heading(&rail.title);
            self.poster_grid(ui, &rail.cards);
        });
    }

    fn show_search(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Search");
            let edit = ui.add(egui::TextEdit::singleline(&mut self.search_query).hint_text("Titles, people…").desired_width(360.0));
            if edit.lost_focus() && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                // Search executes against metadata/addons via ruvio-app.
            }
        });
        ui.add_space(8.0);
        let query = self.search_query.trim().to_lowercase();
        let results: Vec<PosterCard> = if query.is_empty() {
            self.demo_catalog.iter().map(PosterCard::from_meta_preview).collect()
        } else {
            self.demo_catalog
                .iter()
                .filter(|m| m.name.to_lowercase().contains(&query))
                .map(PosterCard::from_meta_preview)
                .collect()
        };
        if results.is_empty() {
            ui.label("No results.");
        } else {
            self.poster_grid(ui, &results);
        }
    }

    fn show_library(&mut self, ui: &mut egui::Ui) {
        ui.heading("Library");
        ui.horizontal(|ui| {
            if ui.button("Downloads").clicked() {
                self.ui.navigation.navigate(Route::Downloads);
            }
            if ui.button("Calendar").clicked() {
                self.ui.navigation.navigate(Route::Calendar);
            }
            if ui.button("Collections").clicked() {
                self.ui.navigation.navigate(Route::Collections);
            }
        });
        ui.add_space(8.0);
        ui.label("Watchlist, watched history, and continue-watching live here once sync is wired.");
    }

    fn show_settings_root(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        ui.heading("Settings");
        for row in ruvio_ui::viewmodel::settings_rows() {
            ui.horizontal(|ui| {
                if ui.button(row.title).clicked() {
                    self.ui.navigation.navigate(Route::SettingsPage {
                        page: row.page.to_string(),
                        title: row.title.to_string(),
                    });
                }
                ui.label(row.subtitle);
            });
        }
        ui.add_space(12.0);
        ui.label("Theme");
        for theme in AppTheme::all() {
            let selected = self.ui.theme.app_theme == theme;
            if ui.selectable_label(selected, theme.label()).clicked() {
                self.set_theme(theme, ctx);
            }
        }
        ui.checkbox(&mut self.ui.theme.amoled, "AMOLED black background");
    }

    fn show_settings_page(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, page: &str, title: &str) {
        ui.heading(title);
        if page == "appearance" {
            ui.label("Accent theme");
            for theme in AppTheme::all() {
                let selected = self.ui.theme.app_theme == theme;
                if ui.selectable_label(selected, theme.label()).clicked() {
                    self.set_theme(theme, ctx);
                }
            }
            let mut amoled = self.ui.theme.amoled;
            if ui.checkbox(&mut amoled, "AMOLED").changed() {
                let current = self.ui.theme.app_theme;
                self.ui.theme.amoled = amoled;
                self.ui.theme = ruvio_ui::theme::NuvioTheme::new(current, amoled);
                apply_egui_theme(ctx, &self.ui.theme);
            }
        } else {
            ui.label(format!("{title} settings load from ruvio-app services."));
        }
    }

    fn show_downloads(&mut self, ui: &mut egui::Ui) {
        ui.heading("Downloads");
        ui.label("Offline downloads (HTTP resume + torrent via ruvio-downloads/ruvio-p2p).");
    }

    fn show_collections(&mut self, ui: &mut egui::Ui) {
        ui.heading("Collections");
        ui.label("Your collections sync across devices.");
    }

    fn show_detail(&mut self, _ctx: &egui::Context, ui: &mut egui::Ui, media_type: &str, id: &str, title: Option<&str>) {
        let found = self.demo_catalog.iter().find(|m| m.id == id);
        let display_title = title.map(|t| t.to_string()).or_else(|| found.map(|m| m.name.clone())).unwrap_or_else(|| id.to_string());
        ui.heading(&display_title);
        if let Some(meta) = found {
            let card = PosterCard::from_meta_preview(meta);
            ui.label(card.subtitle);
            ui.label(format!("Type: {}", card.media_type));
        }
        ui.add_space(8.0);
        ui.label(format!("Details for {media_type} {id} — episodes, cast, trailers and streams load via ruvio-addons/metadata."));
        if ui.button("Choose stream").clicked() {
            self.ui.navigation.navigate(Route::Streams {
                launch_id: 1,
                title: display_title.clone(),
            });
        }
        if ui.button("Play trailer").clicked() {
            self.ui.navigation.navigate(Route::Playback {
                title: format!("{display_title} — Trailer"),
                video_id: format!("{id}:trailer"),
            });
        }
    }

    fn show_playback(&mut self, ui: &mut egui::Ui, title: &str, video_id: &str) {
        ui.vertical_centered(|ui| {
            ui.add_space(60.0);
            ui.heading(title);
            ui.label(format!("Video {video_id}"));
            ui.label("Playback engine (libmpv) binds here in the media milestone; chrome matches the Kotlin player layout.");
            let _ = format::format_clock_ms(0);
        });
    }

    fn poster_grid(&mut self, ui: &mut egui::Ui, cards: &[PosterCard]) {
        egui::Grid::new("poster_grid").num_columns(4).show(ui, |ui| {
            for (i, card) in cards.iter().enumerate() {
                let label = format!("{}\n{}", card.title, card.subtitle);
                if ui.button(label).clicked() {
                    let route = Route::detail(card.media_type.clone(), card.id.clone(), card.title.clone());
                    self.ui.navigation.navigate(route);
                }
                if (i + 1) % 4 == 0 {
                    ui.end_row();
                }
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([760.0, 520.0])
            .with_title("Ruvio"),
        ..Default::default()
    };
    eframe::run_native(
        "Ruvio",
        options,
        Box::new(|cc| Ok(Box::new(RuvioDesktopApp::new(cc)))),
    )
}
