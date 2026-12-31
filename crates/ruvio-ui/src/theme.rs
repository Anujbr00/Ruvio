//! Design tokens ported from `core/ui/ThemeColors.kt` and `core/ui/Tokens.kt`.
//!
//! Colors are `0xFFRRGGBB` ints like Kotlin's `Color(0xFF...)`; helpers give
//! renderer-friendly `[f32; 3]` / `[f32; 4]` forms (egui `gamma_multiply`
//! aside, shells convert once). Spacing/radii/type sizes are density-
//! independent points mirroring the Kotlin `dp`/`sp` values.

use serde::{Deserialize, Serialize};

/// `0xFFRRGGBB` → `[r, g, b]` in 0..=1 (sRGB values, as authored).
pub fn rgb(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xFF) as f32 / 255.0,
        ((hex >> 8) & 0xFF) as f32 / 255.0,
        (hex & 0xFF) as f32 / 255.0,
    ]
}

/// `0xFFRRGGBB` + alpha → `[r, g, b, a]`.
pub fn rgba(hex: u32, alpha: f32) -> [f32; 4] {
    let [r, g, b] = rgb(hex);
    [r, g, b, alpha.clamp(0.0, 1.0)]
}

pub const WHITE: u32 = 0xFF_FFFFFF;
pub const BLACK: u32 = 0xFF_000000;

// ---------- App themes (ThemeColors.kt palettes, verbatim hex values) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum AppTheme {
    Gold,
    Jade,
    RoseGold,
    ArcticBlue,
    Graphite,
    Custom,
    Crimson,
    Ocean,
    Violet,
    Emerald,
    Amber,
    Rose,
    #[default]
    White,
}

impl AppTheme {
    pub fn all() -> [AppTheme; 13] {
        [
            AppTheme::Gold,
            AppTheme::Jade,
            AppTheme::RoseGold,
            AppTheme::ArcticBlue,
            AppTheme::Graphite,
            AppTheme::Custom,
            AppTheme::Crimson,
            AppTheme::Ocean,
            AppTheme::Violet,
            AppTheme::Emerald,
            AppTheme::Amber,
            AppTheme::Rose,
            AppTheme::White,
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            AppTheme::Gold => "Gold",
            AppTheme::Jade => "Jade",
            AppTheme::RoseGold => "Rose Gold",
            AppTheme::ArcticBlue => "Arctic Blue",
            AppTheme::Graphite => "Graphite",
            AppTheme::Custom => "Custom",
            AppTheme::Crimson => "Crimson",
            AppTheme::Ocean => "Ocean",
            AppTheme::Violet => "Violet",
            AppTheme::Emerald => "Emerald",
            AppTheme::Amber => "Amber",
            AppTheme::Rose => "Rose",
            AppTheme::White => "White",
        }
    }

    /// Case/underscore-insensitive lookup ("rose_gold", "ArcticBlue", …).
    pub fn from_name(name: &str) -> Option<AppTheme> {
        let normalized: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        AppTheme::all().into_iter().find(|t| t.label().to_ascii_lowercase().replace(' ', "") == normalized || format!("{t:?}").to_ascii_lowercase() == normalized)
    }

    pub fn palette(&self) -> ThemePalette {
        match self {
            AppTheme::Gold => ThemePalette {
                secondary: 0xFF_E8A91C,
                secondary_variant: 0xFF_9A6200,
                accent_gradient: &[0xFF_8A5700, 0xFF_E8A91C, 0xFF_FFF1A8, 0xFF_FFD45C, 0xFF_9A6200],
                native_accent_hex: "#FFD45C",
                on_secondary: 0xFF_111111,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_FFD45C,
                focus_background: 0xFF_3D2D1A,
                background: 0xFF_0F0E0B,
                background_elevated: 0xFF_1D1A14,
                background_card: 0xFF_262116,
            },
            AppTheme::Jade => ThemePalette {
                secondary: 0xFF_22D37C,
                secondary_variant: 0xFF_0BBF9A,
                accent_gradient: &[0xFF_7BF08D, 0xFF_22D37C, 0xFF_0BBF9A],
                native_accent_hex: "#7BF08D",
                on_secondary: 0xFF_111111,
                on_secondary_variant: 0xFF_111111,
                focus_ring: 0xFF_7BF08D,
                focus_background: 0xFF_153A2C,
                background: 0xFF_0B0F0D,
                background_elevated: 0xFF_141D18,
                background_card: 0xFF_16251D,
            },
            AppTheme::RoseGold => ThemePalette {
                secondary: 0xFF_EC70A9,
                secondary_variant: 0xFF_B75AFF,
                accent_gradient: &[0xFF_B75AFF, 0xFF_EC70A9, 0xFF_FFB37A],
                native_accent_hex: "#FFB37A",
                on_secondary: 0xFF_111111,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_FFB37A,
                focus_background: 0xFF_442037,
                background: 0xFF_100C0F,
                background_elevated: 0xFF_1F161D,
                background_card: 0xFF_281A24,
            },
            AppTheme::ArcticBlue => ThemePalette {
                secondary: 0xFF_3185F5,
                secondary_variant: 0xFF_4D55E8,
                accent_gradient: &[0xFF_4DE3FF, 0xFF_3185F5, 0xFF_4D55E8],
                native_accent_hex: "#4DE3FF",
                on_secondary: WHITE,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_4DE3FF,
                focus_background: 0xFF_172844,
                background: 0xFF_0B0E14,
                background_elevated: 0xFF_141A24,
                background_card: 0xFF_161E2A,
            },
            AppTheme::Graphite => ThemePalette {
                secondary: 0xFF_AAB2BE,
                secondary_variant: 0xFF_687381,
                accent_gradient: &[0xFF_F3F5F7, 0xFF_AAB2BE, 0xFF_687381],
                native_accent_hex: "#F3F5F7",
                on_secondary: 0xFF_111111,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_F3F5F7,
                focus_background: 0xFF_30343A,
                background: 0xFF_0C0D0F,
                background_elevated: 0xFF_17191D,
                background_card: 0xFF_20242A,
            },
            AppTheme::Crimson => ThemePalette {
                secondary: 0xFF_E53935,
                secondary_variant: 0xFF_C62828,
                accent_gradient: &[0xFF_E53935, 0xFF_C62828],
                native_accent_hex: "#E53935",
                on_secondary: WHITE,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_FF5252,
                focus_background: 0xFF_3D1A1A,
                background: 0xFF_0D0D0D,
                background_elevated: 0xFF_1A1A1A,
                background_card: 0xFF_241A1A,
            },
            AppTheme::Ocean => ThemePalette {
                secondary: 0xFF_1E88E5,
                secondary_variant: 0xFF_1565C0,
                accent_gradient: &[0xFF_1E88E5, 0xFF_1565C0],
                native_accent_hex: "#1E88E5",
                on_secondary: WHITE,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_42A5F5,
                focus_background: 0xFF_1A2D3D,
                background: 0xFF_0D0D0F,
                background_elevated: 0xFF_1A1A1E,
                background_card: 0xFF_1A1F24,
            },
            AppTheme::Violet => ThemePalette {
                secondary: 0xFF_8E24AA,
                secondary_variant: 0xFF_6A1B9A,
                accent_gradient: &[0xFF_8E24AA, 0xFF_6A1B9A],
                native_accent_hex: "#8E24AA",
                on_secondary: WHITE,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_AB47BC,
                focus_background: 0xFF_2D1A3D,
                background: 0xFF_0D0D0F,
                background_elevated: 0xFF_1A1A1E,
                background_card: 0xFF_1F1A24,
            },
            AppTheme::Emerald => ThemePalette {
                secondary: 0xFF_43A047,
                secondary_variant: 0xFF_2E7D32,
                accent_gradient: &[0xFF_43A047, 0xFF_2E7D32],
                native_accent_hex: "#43A047",
                on_secondary: WHITE,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_66BB6A,
                focus_background: 0xFF_1A3D1E,
                background: 0xFF_0D0D0D,
                background_elevated: 0xFF_1A1A1A,
                background_card: 0xFF_1A241A,
            },
            AppTheme::Amber => ThemePalette {
                secondary: 0xFF_FB8C00,
                secondary_variant: 0xFF_EF6C00,
                accent_gradient: &[0xFF_FB8C00, 0xFF_EF6C00],
                native_accent_hex: "#FB8C00",
                on_secondary: WHITE,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_FFA726,
                focus_background: 0xFF_3D2D1A,
                background: 0xFF_0F0D0D,
                background_elevated: 0xFF_1E1A1A,
                background_card: 0xFF_24201A,
            },
            AppTheme::Rose => ThemePalette {
                secondary: 0xFF_D81B60,
                secondary_variant: 0xFF_C2185B,
                accent_gradient: &[0xFF_D81B60, 0xFF_C2185B],
                native_accent_hex: "#D81B60",
                on_secondary: WHITE,
                on_secondary_variant: WHITE,
                focus_ring: 0xFF_EC407A,
                focus_background: 0xFF_3D1A2D,
                background: 0xFF_0D0D0D,
                background_elevated: 0xFF_1A1A1A,
                background_card: 0xFF_241A1F,
            },
            // Custom falls back to the White palette until the custom-theme
            // editor (Kotlin CustomThemeEditor) is ported; White is also the
            // Kotlin default when no theme is stored.
            AppTheme::Custom | AppTheme::White => ThemePalette {
                secondary: 0xFF_F5F5F5,
                secondary_variant: 0xFF_E0E0E0,
                accent_gradient: &[0xFF_F5F5F5, 0xFF_E0E0E0],
                native_accent_hex: "#F5F5F5",
                on_secondary: 0xFF_111111,
                on_secondary_variant: 0xFF_111111,
                focus_ring: WHITE,
                focus_background: 0xFF_303030,
                background: 0xFF_0D0D0D,
                background_elevated: 0xFF_1A1A1A,
                background_card: 0xFF_222222,
            },
        }
    }
}

/// One Kotlin `ThemeColorPalette`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemePalette {
    pub secondary: u32,
    pub secondary_variant: u32,
    pub accent_gradient: &'static [u32],
    pub native_accent_hex: &'static str,
    pub on_secondary: u32,
    pub on_secondary_variant: u32,
    pub focus_ring: u32,
    pub focus_background: u32,
    pub background: u32,
    pub background_elevated: u32,
    pub background_card: u32,
}

// ---------- Resolved theme (Tokens.defaultNuvioThemeTokens) ----------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeColors {
    pub background: u32,
    pub background_amoled: u32,
    pub surface: u32,
    pub surface_card: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    pub text_muted: u32,
    pub text_disabled: [f32; 4],
    pub text_inverse: u32,
    pub accent: u32,
    pub accent_strong: u32,
    pub on_accent: u32,
    pub focus_ring: u32,
    pub focus_background: u32,
    pub border_subtle: [f32; 4],
    pub border_default: u32,
    pub border_strong: u32,
    pub success: u32,
    pub warning: u32,
    pub danger: u32,
    pub info: u32,
    pub overlay_scrim: [f32; 4],
    pub player_controls_background: [f32; 4],
    pub player_timeline_track: [f32; 4],
    pub player_timeline_fill: u32,
    pub shimmer: [f32; 4],
    pub skeleton: [f32; 4],
}

impl ThemeColors {
    pub fn from_palette(palette: &ThemePalette, amoled: bool) -> Self {
        Self {
            background: if amoled { BLACK } else { palette.background },
            background_amoled: BLACK,
            surface: palette.background_elevated,
            surface_card: palette.background_card,
            text_primary: 0xFF_F5F7F8,
            text_secondary: 0xFF_B8BEC5,
            text_muted: 0xFF_969CA3,
            text_disabled: rgba(0xFF_969CA3, 0.38),
            text_inverse: 0xFF_111111,
            accent: palette.secondary,
            accent_strong: palette.secondary_variant,
            on_accent: palette.on_secondary,
            focus_ring: palette.focus_ring,
            focus_background: palette.focus_background,
            border_subtle: rgba(0xFF_252A2A, 0.55),
            border_default: 0xFF_252A2A,
            border_strong: 0xFF_3A4040,
            success: 0xFF_66BB6A,
            warning: 0xFF_FFC857,
            danger: 0xFF_E36A8A,
            info: 0xFF_42A5F5,
            overlay_scrim: rgba(BLACK, 0.56),
            player_controls_background: rgba(BLACK, 0.72),
            player_timeline_track: rgba(WHITE, 0.30),
            player_timeline_fill: palette.secondary,
            shimmer: rgba(WHITE, 0.10),
            skeleton: rgba(WHITE, 0.06),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spacing {
    pub screen_horizontal: f32,
    pub screen_top: f32,
    pub screen_bottom: f32,
    pub section_gap: f32,
    pub list_gap: f32,
    pub rail_gap: f32,
    pub card_padding: f32,
    pub card_padding_compact: f32,
    pub control_gap: f32,
    pub dialog_padding: f32,
    pub sheet_padding: f32,
    pub player_overlay_padding: f32,
}

impl Default for Spacing {
    fn default() -> Self {
        Self {
            screen_horizontal: 16.0,
            screen_top: 10.0,
            screen_bottom: 18.0,
            section_gap: 24.0,
            list_gap: 12.0,
            rail_gap: 14.0,
            card_padding: 18.0,
            card_padding_compact: 14.0,
            control_gap: 8.0,
            dialog_padding: 20.0,
            sheet_padding: 20.0,
            player_overlay_padding: 24.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Radii {
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub xxl: f32,
    pub card: f32,
    pub compact_card: f32,
    pub sheet: f32,
    pub dialog: f32,
    pub button: f32,
    pub chip: f32,
    pub poster: f32,
    pub avatar: f32,
    pub player_panel: f32,
}

impl Default for Radii {
    fn default() -> Self {
        Self {
            xs: 4.0,
            sm: 6.0,
            md: 8.0,
            lg: 12.0,
            xl: 16.0,
            xxl: 24.0,
            card: 24.0,
            compact_card: 12.0,
            sheet: 24.0,
            dialog: 28.0,
            button: 16.0,
            chip: 999.0,
            poster: 12.0,
            avatar: 999.0,
            player_panel: 24.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OpacityTokens {
    pub disabled: f32,
    pub secondary: f32,
    pub muted: f32,
    pub selected: f32,
    pub hover: f32,
    pub pressed: f32,
    pub subtle: f32,
    pub medium: f32,
    pub strong: f32,
    pub overlay_light: f32,
    pub overlay_medium: f32,
    pub overlay_heavy: f32,
}

impl Default for OpacityTokens {
    fn default() -> Self {
        Self {
            disabled: 0.38,
            secondary: 0.70,
            muted: 0.60,
            selected: 0.15,
            hover: 0.08,
            pressed: 0.12,
            subtle: 0.06,
            medium: 0.52,
            strong: 0.75,
            overlay_light: 0.35,
            overlay_medium: 0.56,
            overlay_heavy: 0.82,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionTokens {
    pub fast_millis: u64,
    pub normal_millis: u64,
    pub sheet_enter_millis: u64,
    pub sheet_exit_millis: u64,
    pub slow_millis: u64,
    pub cinematic_millis: u64,
}

impl Default for MotionTokens {
    fn default() -> Self {
        Self {
            fast_millis: 150,
            normal_millis: 220,
            sheet_enter_millis: 300,
            sheet_exit_millis: 250,
            slow_millis: 400,
            cinematic_millis: 700,
        }
    }
}

/// Type scale (`NuvioTokens.Type`, in sp ≈ points for desktop).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypeTokens {
    pub label_xs: f32,
    pub label_sm: f32,
    pub body_sm: f32,
    pub body_md: f32,
    pub body_app: f32,
    pub body_lg: f32,
    pub title_sm: f32,
    pub title_md: f32,
    pub headline: f32,
    pub title_lg: f32,
    pub display_sm: f32,
    pub page_display: f32,
    pub display_md: f32,
}

impl Default for TypeTokens {
    fn default() -> Self {
        Self {
            label_xs: 11.0,
            label_sm: 12.0,
            body_sm: 13.0,
            body_md: 14.0,
            body_app: 15.0,
            body_lg: 16.0,
            title_sm: 18.0,
            title_md: 22.0,
            headline: 26.0,
            title_lg: 28.0,
            display_sm: 32.0,
            page_display: 38.0,
            display_md: 48.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutClass {
    Phone,
    LargePhone,
    Tablet,
    LargeTablet,
    Desktop,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Breakpoints {
    pub phone: f32,
    pub large_phone: f32,
    pub tablet: f32,
    pub large_tablet: f32,
    pub desktop: f32,
    pub player_wide: f32,
}

impl Default for Breakpoints {
    fn default() -> Self {
        Self { phone: 0.0, large_phone: 420.0, tablet: 600.0, large_tablet: 840.0, desktop: 1024.0, player_wide: 1280.0 }
    }
}

impl Breakpoints {
    pub fn classify(&self, width: f32) -> LayoutClass {
        if width >= self.desktop {
            LayoutClass::Desktop
        } else if width >= self.large_tablet {
            LayoutClass::LargeTablet
        } else if width >= self.tablet {
            LayoutClass::Tablet
        } else if width >= self.large_phone {
            LayoutClass::LargePhone
        } else {
            LayoutClass::Phone
        }
    }

    pub fn is_wide_player(&self, width: f32) -> bool {
        width >= self.player_wide
    }
}

/// Component sizing (`NuvioComponentTokens` numeric subset).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComponentTokens {
    pub nav_icon_size: f32,
    pub nav_item_max_width: f32,
    pub sheet_max_width: f32,
    pub dialog_max_width: f32,
    pub chip_horizontal_padding: f32,
    pub chip_vertical_padding: f32,
    pub poster_radius: f32,
    pub avatar_size: f32,
    pub player_panel_max_width: f32,
}

impl Default for ComponentTokens {
    fn default() -> Self {
        Self {
            nav_icon_size: 32.0,
            nav_item_max_width: 150.0,
            sheet_max_width: 520.0,
            dialog_max_width: 460.0,
            chip_horizontal_padding: 14.0,
            chip_vertical_padding: 8.0,
            poster_radius: 12.0,
            avatar_size: 48.0,
            player_panel_max_width: 600.0,
        }
    }
}

/// Fully resolved theme presented to a renderer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NuvioTheme {
    pub app_theme: AppTheme,
    pub amoled: bool,
    pub colors: ThemeColors,
    pub spacing: Spacing,
    pub radii: Radii,
    pub opacity: OpacityTokens,
    pub motion: MotionTokens,
    pub type_scale: TypeTokens,
    pub breakpoints: Breakpoints,
    pub components: ComponentTokens,
}

impl NuvioTheme {
    pub fn new(app_theme: AppTheme, amoled: bool) -> Self {
        let palette = app_theme.palette();
        Self {
            app_theme,
            amoled,
            colors: ThemeColors::from_palette(&palette, amoled),
            spacing: Spacing::default(),
            radii: Radii::default(),
            opacity: OpacityTokens::default(),
            motion: MotionTokens::default(),
            type_scale: TypeTokens::default(),
            breakpoints: Breakpoints::default(),
            components: ComponentTokens::default(),
        }
    }
}

impl Default for NuvioTheme {
    fn default() -> Self {
        Self::new(AppTheme::White, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_match_kotlin_hex() {
        assert_eq!(AppTheme::Gold.palette().secondary, 0xFF_E8A91C);
        assert_eq!(AppTheme::Gold.palette().native_accent_hex, "#FFD45C");
        assert_eq!(AppTheme::ArcticBlue.palette().background, 0xFF_0B0E14);
        assert_eq!(AppTheme::from_name("rose_gold"), Some(AppTheme::RoseGold));
        assert_eq!(AppTheme::from_name("ARCTICBLUE"), Some(AppTheme::ArcticBlue));
    }

    #[test]
    fn amoled_forces_black_background() {
        let theme = NuvioTheme::new(AppTheme::Gold, true);
        assert_eq!(theme.colors.background, BLACK);
        assert_eq!(theme.colors.accent, 0xFF_E8A91C);
    }

    #[test]
    fn breakpoints_classify() {
        let bp = Breakpoints::default();
        assert_eq!(bp.classify(390.0), LayoutClass::Phone);
        assert_eq!(bp.classify(1280.0), LayoutClass::Desktop);
        assert!(bp.is_wide_player(1280.0));
    }
}
