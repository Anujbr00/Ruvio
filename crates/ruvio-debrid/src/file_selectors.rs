//! Per-provider torrent file selectors. Ports
//! `DebridFileSelectors.kt` (Phase 5 step 5) semantics-for-
//! semantics, including the strict-name → release-name → episode-
//! pattern → index → largest fallback chain and its deliberate
//! "hint given but unmatched ⇒ null" rule.
//!
//! The Kotlin episode pattern uses lookarounds, which the `regex`
//! crate cannot express; the boundary checks are done manually
//! around the same core pattern.

use regex::Regex;
use ruvio_models::StreamClientResolve;

use crate::clients::{PremiumizeDirectFile, RealDebridFileInfo, TorBoxFileInfo};

const VIDEO_EXTENSIONS: [&str; 10] = [
    ".mp4", ".mkv", ".webm", ".avi", ".mov", ".m4v", ".ts", ".m2ts", ".wmv", ".flv",
];

pub fn has_video_extension(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    VIDEO_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

fn remove_video_extension(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for ext in VIDEO_EXTENSIONS {
        if lower.ends_with(ext) {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    name.to_string()
}

fn normalized_path(path: &str) -> String {
    let trimmed = path.trim().replace('\\', "/");
    trimmed.strip_prefix('/').unwrap_or(&trimmed).to_string()
}

fn normalize_ampersand_conjunction(s: &str) -> String {
    s.replace(" & ", " and ")
}

fn eq_ic(a: &str, b: &str, ignore_case: bool) -> bool {
    if ignore_case {
        a.to_lowercase() == b.to_lowercase()
    } else {
        a == b
    }
}

fn ends_with_ic(a: &str, suffix: &str, ignore_case: bool) -> bool {
    if ignore_case {
        a.to_lowercase().ends_with(&suffix.to_lowercase())
    } else {
        a.ends_with(suffix)
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Kotlin `PremiumizeDirectDownloadFileDto.displayName()`.
pub fn premiumize_display_name(path: &str) -> String {
    let after_slash = path.rsplit('/').next().unwrap_or(path);
    let after_backslash = after_slash.rsplit('\\').next().unwrap_or(after_slash);
    if after_backslash.trim().is_empty() {
        path.to_string()
    } else {
        after_backslash.to_string()
    }
}

fn matching_files<'a, T>(
    playable: &[&'a T],
    name: &str,
    path: &dyn Fn(&T) -> String,
) -> Vec<&'a T> {
    for ignore_case in [false, true] {
        let matches: Vec<&T> = playable
            .iter()
            .filter(|f| {
                let file_path = normalized_path(&path(f));
                eq_ic(&file_path, name, ignore_case)
                    || (name.contains('/')
                        && ends_with_ic(&file_path, &format!("/{name}"), ignore_case))
            })
            .copied()
            .collect();
        if !matches.is_empty() {
            return matches;
        }
    }
    let name_basename = basename(name);
    for ignore_case in [false, true] {
        let matches: Vec<&T> = playable
            .iter()
            .filter(|f| {
                eq_ic(basename(&normalized_path(&path(f))), name_basename, ignore_case)
            })
            .copied()
            .collect();
        if !matches.is_empty() {
            return matches;
        }
    }

    let amp_name = normalize_ampersand_conjunction(name);
    for ignore_case in [false, true] {
        let matches: Vec<&T> = playable
            .iter()
            .filter(|f| {
                let file_path = normalize_ampersand_conjunction(&normalized_path(&path(f)));
                eq_ic(&file_path, &amp_name, ignore_case)
                    || (amp_name.contains('/')
                        && ends_with_ic(&file_path, &format!("/{amp_name}"), ignore_case))
            })
            .copied()
            .collect();
        if !matches.is_empty() {
            return matches;
        }
    }
    let amp_basename = basename(&amp_name).to_string();
    for ignore_case in [false, true] {
        let matches: Vec<&T> = playable
            .iter()
            .filter(|f| {
                let file_path = normalize_ampersand_conjunction(&normalized_path(&path(f)));
                eq_ic(basename(&file_path), &amp_basename, ignore_case)
            })
            .copied()
            .collect();
        if !matches.is_empty() {
            return matches;
        }
    }
    Vec::new()
}

fn matching_release_name<'a, T>(
    playable: &[&'a T],
    name: &str,
    path: &dyn Fn(&T) -> String,
) -> Vec<&'a T> {
    let normalizers: [fn(&str) -> String; 2] = [
        |s| s.to_string(),
        |s| normalize_ampersand_conjunction(s),
    ];
    for normalize in normalizers {
        let release = normalize(name);
        for ignore_case in [false, true] {
            let matches: Vec<&T> = playable
                .iter()
                .filter(|f| {
                    let raw = remove_video_extension(&normalized_path(&path(f)));
                    let file = normalize(&raw);
                    if release.contains('/') {
                        eq_ic(&file, &release, ignore_case)
                            || ends_with_ic(&file, &format!("/{release}"), ignore_case)
                    } else {
                        eq_ic(basename(&file), &release, ignore_case)
                    }
                })
                .copied()
                .collect();
            if !matches.is_empty() {
                return matches;
            }
        }
    }
    Vec::new()
}

/// The Kotlin episode pattern without lookarounds; boundaries are
/// checked by the caller. `(?i)(?:s0*<S>e0*<E>|0*<S>x0*<E>)`.
fn episode_regex(season: i64, episode: i64) -> Regex {
    Regex::new(&format!(r"(?i)(?:s0*{season}e0*{episode}|0*{season}x0*{episode})"))
        .expect("episode pattern")
}

fn episode_pattern_matches(regex: &Regex, basename: &str) -> bool {
    for m in regex.find_iter(basename) {
        let prev_ok = basename[..m.start()]
            .chars()
            .last()
            .map(|c| !(c.is_ascii_alphanumeric()))
            .unwrap_or(true);
        let next_ok = basename[m.end()..]
            .chars()
            .next()
            .map(|c| !c.is_ascii_digit())
            .unwrap_or(true);
        if prev_ok && next_ok {
            return true;
        }
    }
    false
}

fn single_or_none<T>(matches: Vec<&T>) -> Option<&T> {
    if matches.len() == 1 {
        matches.into_iter().next()
    } else {
        None
    }
}

/// The shared selection core (`selectDebridFile` in Kotlin).
fn select_debrid_file<'a, T>(
    files: &'a [T],
    resolve: &StreamClientResolve,
    season: Option<i64>,
    episode: Option<i64>,
    path: &dyn Fn(&T) -> String,
    is_playable: &dyn Fn(&T) -> bool,
    size: &dyn Fn(&T) -> i64,
) -> Option<&'a T> {
    let playable: Vec<&T> = files.iter().filter(|f| is_playable(f)).collect();
    if playable.is_empty() {
        return None;
    }

    let raw_name = resolve.stream.as_ref().and_then(|s| s.raw.as_ref()).and_then(|r| r.filename.clone());
    let mut names: Vec<String> = Vec::new();
    for candidate in [resolve.filename.clone(), raw_name] {
        if let Some(c) = candidate {
            let n = normalized_path(&c);
            if !n.trim().is_empty() && !names.contains(&n) {
                names.push(n);
            }
        }
    }
    for name in &names {
        let matches = matching_files(&playable, name, path);
        if !matches.is_empty() {
            return single_or_none(matches);
        }
    }
    // Some addons send the release/folder name without an extension;
    // try only after every strict match.
    for name in &names {
        let matches = matching_release_name(&playable, name, path);
        if !matches.is_empty() {
            return single_or_none(matches);
        }
    }

    let season = season.or(resolve.season);
    let episode = episode.or(resolve.episode);
    let pattern = match (season, episode) {
        (Some(s), Some(e)) => Some(episode_regex(s, e)),
        _ => None,
    };
    if let Some(regex) = &pattern {
        let matches: Vec<&T> = playable
            .iter()
            .filter(|f| {
                let p = normalized_path(&path(f));
                episode_pattern_matches(regex, basename(&p))
            })
            .copied()
            .collect();
        if !matches.is_empty() {
            return single_or_none(matches);
        }
    }

    if !names.is_empty() || pattern.is_some() {
        return None;
    }

    if let Some(index) = resolve.file_idx {
        if index >= 0 {
            if let Some(file) = files.get(index as usize) {
                if is_playable(file) {
                    return Some(file);
                }
            }
        }
        return None;
    }

    // Kotlin maxByOrNull: first largest wins ties.
    let mut best: Option<&T> = None;
    let mut best_size = i64::MIN;
    for f in playable {
        let s = size(f);
        if best.is_none() || s > best_size {
            best = Some(f);
            best_size = s;
        }
    }
    best
}

/// TorBox files: path is `displayName()`, playable when the MIME
/// type is video or the name ends in a video extension.
pub fn select_torbox_file<'a>(
    files: &'a [TorBoxFileInfo],
    resolve: &StreamClientResolve,
    season: Option<i64>,
    episode: Option<i64>,
) -> Option<&'a TorBoxFileInfo> {
    select_debrid_file(
        files,
        resolve,
        season,
        episode,
        &|f: &TorBoxFileInfo| f.display_name(),
        &|f: &TorBoxFileInfo| {
            f.mime_type
                .as_deref()
                .map(|m| m.to_ascii_lowercase().starts_with("video/"))
                .unwrap_or(false)
                || has_video_extension(&f.display_name())
        },
        &|f: &TorBoxFileInfo| f.size,
    )
}

/// Real-Debrid files: path is the torrent path, playable when the
/// file-name segment ends in a video extension.
pub fn select_real_debrid_file<'a>(
    files: &'a [RealDebridFileInfo],
    resolve: &StreamClientResolve,
    season: Option<i64>,
    episode: Option<i64>,
) -> Option<&'a RealDebridFileInfo> {
    select_debrid_file(
        files,
        resolve,
        season,
        episode,
        &|f: &RealDebridFileInfo| f.path.clone(),
        &|f: &RealDebridFileInfo| has_video_extension(&f.display_name()),
        &|f: &RealDebridFileInfo| f.bytes,
    )
}

/// Premiumize direct-download files: playable when a link is present
/// and the file-name segment ends in a video extension.
pub fn select_premiumize_file<'a>(
    files: &'a [PremiumizeDirectFile],
    resolve: &StreamClientResolve,
    season: Option<i64>,
    episode: Option<i64>,
) -> Option<&'a PremiumizeDirectFile> {
    select_debrid_file(
        files,
        resolve,
        season,
        episode,
        &|f: &PremiumizeDirectFile| f.path.clone().unwrap_or_default(),
        &|f: &PremiumizeDirectFile| {
            f.link
                .as_deref()
                .map(|l| !l.trim().is_empty())
                .unwrap_or(false)
                && has_video_extension(&premiumize_display_name(&f.path.clone().unwrap_or_default()))
        },
        &|f: &PremiumizeDirectFile| f.size.unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_models::{StreamClientResolveRaw, StreamClientResolveStream};

    fn tb(id: i64, name: &str, size: i64) -> TorBoxFileInfo {
        TorBoxFileInfo {
            id: id.to_string(),
            name: name.to_string(),
            short_name: None,
            absolute_path: None,
            mime_type: None,
            size,
        }
    }

    fn resolve(
        file_idx: Option<i64>,
        season: Option<i64>,
        episode: Option<i64>,
        filename: Option<&str>,
        title: Option<&str>,
    ) -> StreamClientResolve {
        StreamClientResolve {
            resolve_type: Some("debrid".into()),
            service: Some("torbox".into()),
            is_cached: Some(true),
            info_hash: Some("hash".into()),
            file_idx,
            filename: filename.map(str::to_string),
            title: title.map(str::to_string),
            season,
            episode,
            ..Default::default()
        }
    }

    fn id_of(f: Option<&TorBoxFileInfo>) -> Option<String> {
        f.map(|f| f.id.clone())
    }

    #[test]
    fn torbox_does_not_treat_index_as_provider_file_id() {
        let files = vec![tb(1, "small.mkv", 1), tb(8, "target.mkv", 2)];
        let selected = select_torbox_file(&files, &resolve(Some(8), None, None, None, None), None, None);
        assert!(selected.is_none());
    }

    #[test]
    fn torbox_prefers_filename_before_index() {
        let files = vec![
            tb(0, "Request High Bitrate Stuff in Here.txt", 1),
            tb(85, "The Office US S01-S09/The.Office.US.S01E01.Pilot.1080p.BluRay.Remux.mkv", 5_303_936_915),
            tb(1, "The Office US S01-S09/The.Office.US.S08E13.Jury.Duty.1080p.BluRay.Remux.mkv", 5_859_312_140),
        ];
        let selected = select_torbox_file(
            &files,
            &resolve(Some(1), Some(1), Some(1), Some("The.Office.US.S01E01.Pilot.1080p.BluRay.Remux.mkv"), None),
            Some(1),
            Some(1),
        );
        assert_eq!(id_of(selected), Some("85".into()));
    }

    #[test]
    fn torbox_index_is_source_list_index() {
        let files = vec![
            tb(0, "Request High Bitrate Stuff in Here.txt", 1),
            tb(85, "Show.S01E01.mkv", 500),
            tb(1, "Show.S08E13.mkv", 900),
        ];
        let selected = select_torbox_file(&files, &resolve(Some(1), None, None, None, None), None, None);
        assert_eq!(id_of(selected), Some("85".into()));
    }

    #[test]
    fn torbox_episode_pattern_before_largest() {
        let files = vec![
            tb(1, "The.Office.US.S08E13.Jury.Duty.mkv", 900),
            tb(85, "The.Office.US.S01E01.Pilot.mkv", 500),
        ];
        let selected = select_torbox_file(
            &files,
            &resolve(None, Some(1), Some(1), None, Some("The Office")),
            Some(1),
            Some(1),
        );
        assert_eq!(id_of(selected), Some("85".into()));
    }

    #[test]
    fn torbox_falls_back_to_largest_playable() {
        let files = vec![
            tb(1, "sample.txt", 999),
            tb(2, "episode.mkv", 200),
            tb(3, "episode-1080p.mp4", 500),
        ];
        let selected = select_torbox_file(&files, &resolve(None, None, None, None, None), None, None);
        assert_eq!(id_of(selected), Some("3".into()));
    }

    #[test]
    fn torbox_out_of_range_index_not_shifted() {
        let files = vec![tb(5, "first.mkv", 100), tb(9, "second.mkv", 200)];
        assert!(select_torbox_file(&files, &resolve(Some(2), None, None, None, None), None, None).is_none());
        assert!(select_torbox_file(&files, &resolve(Some(-1), None, None, None, None), None, None).is_none());
        assert_eq!(
            id_of(select_torbox_file(&files, &resolve(Some(0), None, None, None, None), None, None)),
            Some("5".into())
        );
    }

    #[test]
    fn explicit_filename_priority_over_raw_and_episode() {
        let files = vec![tb(4, "Show.S01E01.mkv", 200), tb(8, "Show.S01E02.mkv", 100)];
        let mut metadata = resolve(None, None, None, Some("Show.S01E02.mkv"), None);
        metadata.stream = Some(StreamClientResolveStream {
            raw: Some(StreamClientResolveRaw {
                filename: Some("Show.S01E01.mkv".into()),
                ..Default::default()
            }),
        });
        assert_eq!(
            id_of(select_torbox_file(&files, &metadata, Some(1), Some(1))),
            Some("8".into())
        );
        let mut metadata2 = metadata.clone();
        metadata2.filename = None;
        assert_eq!(
            id_of(select_torbox_file(&files, &metadata2, None, None)),
            Some("4".into())
        );
    }

    #[test]
    fn unicode_filename_preserved() {
        let files = vec![
            tb(1, "作品一.mkv", 300),
            tb(2, "作品二.mp4", 200),
            tb(3, "作品二.mkv", 100),
            tb(4, "Show.S01E02.mkv", 400),
            tb(5, "Show-S01E02.mkv", 100),
        ];
        assert_eq!(
            id_of(select_torbox_file(&files, &resolve(None, None, None, Some("作品二.mkv"), None), None, None)),
            Some("3".into())
        );
        assert_eq!(
            id_of(select_torbox_file(&files, &resolve(None, None, None, Some("Show-S01E02.mkv"), None), None, None)),
            Some("5".into())
        );
    }

    #[test]
    fn ampersand_filename_hint_matches_and() {
        let files = vec![tb(
            0,
            "Madhurame Jeevitham (2026) 1080p - (DD+5.1 - 640Kbps and AAC 2.0) - ESub.mkv",
            2_044_866_613,
        )];
        let selected = select_torbox_file(
            &files,
            &resolve(
                Some(0),
                None,
                None,
                Some("Madhurame Jeevitham (2026) 1080p - (DD+5.1 - 640Kbps & AAC 2.0) - ESub.mkv"),
                None,
            ),
            None,
            None,
        );
        assert_eq!(id_of(selected), Some("0".into()));
    }

    #[test]
    fn exact_path_and_windows_separators() {
        let files = vec![
            tb(1, "Show/Season 1/Episode 02.mkv", 200),
            tb(2, "Show/Season 2/Episode 02.mkv", 100),
        ];
        assert_eq!(
            id_of(select_torbox_file(
                &files,
                &resolve(None, None, None, Some("Season 2\\Episode 02.mkv"), None),
                None,
                None
            )),
            Some("2".into())
        );
        assert!(select_torbox_file(
            &files,
            &resolve(Some(0), None, None, Some("Episode 02.mkv"), None),
            None,
            None
        )
        .is_none());
    }

    #[test]
    fn exact_case_before_insensitive() {
        let files = vec![
            tb(1, "Season 4/Attack on Titan - 02.mkv", 200),
            tb(2, "Season 1/Attack On Titan - 02.mkv", 100),
        ];
        assert_eq!(
            id_of(select_torbox_file(
                &files,
                &resolve(None, None, None, Some("Attack On Titan - 02.mkv"), None),
                None,
                None
            )),
            Some("2".into())
        );
        assert!(select_torbox_file(
            &files,
            &resolve(None, None, None, Some("ATTACK ON TITAN - 02.MKV"), None),
            None,
            None
        )
        .is_none());
        let last = &files[1..];
        assert_eq!(
            id_of(select_torbox_file(
                last,
                &resolve(None, None, None, Some("ATTACK ON TITAN - 02.MKV"), None),
                None,
                None
            )),
            Some("2".into())
        );
    }

    #[test]
    fn episode_boundaries_and_folder_ignored() {
        let files = vec![
            tb(1, "Show.S01E02/Show.S01E20.mkv", 900),
            tb(2, "Show.1x20.mkv", 800),
            tb(3, "Show.1x02.mkv", 100),
        ];
        assert_eq!(
            id_of(select_torbox_file(&files, &resolve(None, None, None, None, None), Some(1), Some(2))),
            Some("3".into())
        );
        assert!(select_torbox_file(
            &files[..2],
            &resolve(Some(0), None, None, None, None),
            Some(1),
            Some(2)
        )
        .is_none());
    }

    #[test]
    fn missing_or_ambiguous_episode_no_fallback() {
        let files = vec![
            tb(1, "Show.S01E01.mkv", 900),
            tb(2, "Show.S01E02.720p.mkv", 200),
            tb(3, "Show.S01E02.1080p.mkv", 400),
        ];
        assert!(select_torbox_file(&files, &resolve(None, None, None, None, None), Some(1), Some(3)).is_none());
        assert!(select_torbox_file(&files, &resolve(None, None, None, None, None), Some(1), Some(2)).is_none());
        assert!(select_torbox_file(
            &files,
            &resolve(Some(0), None, None, Some("missing.mkv"), None),
            None,
            None
        )
        .is_none());
    }

    #[test]
    fn realdebrid_episode_before_largest() {
        let files = vec![
            RealDebridFileInfo { id: 1, path: "/Show.S01E01.mkv".into(), bytes: 1_000, selected: false },
            RealDebridFileInfo { id: 2, path: "/Show.S01E02.mkv".into(), bytes: 2_000, selected: false },
        ];
        let selected = select_real_debrid_file(
            &files,
            &resolve(None, Some(1), Some(1), None, None),
            None,
            None,
        );
        assert_eq!(selected.map(|f| f.id), Some(1));
    }

    #[test]
    fn premiumize_ignores_non_video_and_matches_episode() {
        let files = vec![
            PremiumizeDirectFile { path: Some("Show/Readme.txt".into()), size: Some(9_000), link: Some("https://pm/readme".into()) },
            PremiumizeDirectFile { path: Some("Show/Show.S01E02.mkv".into()), size: Some(2_000), link: Some("https://pm/e02".into()) },
            PremiumizeDirectFile { path: Some("Show/Show.S01E01.mkv".into()), size: Some(1_000), link: Some("https://pm/e01".into()) },
        ];
        let selected = select_premiumize_file(
            &files,
            &resolve(None, Some(1), Some(1), None, None),
            None,
            None,
        );
        assert_eq!(selected.and_then(|f| f.path.as_deref()), Some("Show/Show.S01E01.mkv"));
    }

    #[test]
    fn premiumize_largest_playable_needs_link() {
        let files = vec![
            PremiumizeDirectFile { path: Some("small.mp4".into()), size: Some(1_000), link: Some("https://pm/small".into()) },
            PremiumizeDirectFile { path: Some("large.mkv".into()), size: Some(3_000), link: Some("https://pm/large".into()) },
            PremiumizeDirectFile { path: Some("large-without-link.mkv".into()), size: Some(9_000), link: None },
        ];
        let selected = select_premiumize_file(&files, &resolve(None, None, None, None, None), None, None);
        assert_eq!(selected.and_then(|f| f.path.as_deref()), Some("large.mkv"));
    }

    #[test]
    fn folder_hint_without_extension() {
        let release = "Movie 2026 4K 2160p WEB DL DUAL DDP5.1 H 265-GRP";
        let files = vec![TorBoxFileInfo {
            mime_type: Some("video/x-matroska".into()),
            ..tb(0, &format!("{release}/{release}.mkv"), 19_000)
        }];
        assert_eq!(
            id_of(select_torbox_file(&files, &resolve(None, None, None, Some(release), None), None, None)),
            Some("0".into())
        );
    }

    #[test]
    fn extensionless_hint_picks_main_over_sample() {
        let release = "Movie.2026.2160p.WEB-DL.DDP5.1.H.265-GRP";
        let files = vec![
            tb(0, &format!("{release}/Sample/{release}.sample.mkv"), 50),
            tb(1, &format!("{release}/{release}.mkv"), 19_000),
        ];
        assert_eq!(
            id_of(select_torbox_file(&files, &resolve(None, None, None, Some(release), None), None, None)),
            Some("1".into())
        );
    }

    #[test]
    fn missed_hint_no_lone_sample_fallback() {
        let files = vec![
            tb(0, "Movie.2026/Movie.2026.rar", 19_000),
            tb(1, "Movie.2026/Sample/Movie.2026.sample.mkv", 50),
        ];
        assert!(select_torbox_file(
            &files,
            &resolve(None, None, None, Some("Movie.2026.mkv"), None),
            None,
            None
        )
        .is_none());
    }

    #[test]
    fn missed_hint_unknown_season_no_other_episode() {
        let files = vec![tb(0, "Show.S01E04.mkv", 900)];
        assert!(select_torbox_file(
            &files,
            &resolve(None, None, Some(5), Some("Show.S01E05.mkv"), None),
            None,
            Some(5)
        )
        .is_none());
    }

    #[test]
    fn strict_match_any_hint_beats_extensionless() {
        let files = vec![
            tb(0, "Rel/Rel.mkv", 900),
            tb(1, "Rel/Sample/Rel.mkv", 50),
        ];
        let mut metadata = resolve(None, None, None, Some("Rel"), None);
        metadata.stream = Some(StreamClientResolveStream {
            raw: Some(StreamClientResolveRaw {
                filename: Some("Rel/Rel.mkv".into()),
                ..Default::default()
            }),
        });
        assert_eq!(
            id_of(select_torbox_file(&files, &metadata, None, None)),
            Some("0".into())
        );
    }

    #[test]
    fn extensionless_folder_hint_scoped() {
        let files = vec![
            tb(1, "Show/Season 1/Episode 02.mkv", 900),
            tb(2, "Show/Season 2/Episode 02.mkv", 900),
        ];
        assert_eq!(
            id_of(select_torbox_file(
                &files,
                &resolve(None, None, None, Some("Season 2/Episode 02"), None),
                None,
                None
            )),
            Some("2".into())
        );
    }

    #[test]
    fn extensionless_ampersand_hint() {
        let files = vec![tb(0, "Tom and Jerry 2021 1080p/Tom and Jerry 2021 1080p.mkv", 900)];
        assert_eq!(
            id_of(select_torbox_file(
                &files,
                &resolve(None, None, None, Some("Tom & Jerry 2021 1080p"), None),
                None,
                None
            )),
            Some("0".into())
        );
    }

    #[test]
    fn release_hint_ending_video_like_token() {
        let release = "Movie.2026.720p.HD.TS";
        let files = vec![tb(0, &format!("{release}/{release}.mkv"), 900)];
        assert_eq!(
            id_of(select_torbox_file(&files, &resolve(None, None, None, Some(release), None), None, None)),
            Some("0".into())
        );
    }

    #[test]
    fn extensionless_ignores_unknown_suffix() {
        let files = vec![
            TorBoxFileInfo {
                mime_type: Some("video/x-matroska".into()),
                ..tb(0, "Movie.2026.1080p.Sample", 50)
            },
            tb(1, "Pack/Movie.2026.1080p.mkv", 900),
        ];
        assert_eq!(
            id_of(select_torbox_file(
                &files,
                &resolve(None, None, None, Some("Movie.2026.1080p"), None),
                None,
                None
            )),
            Some("1".into())
        );
    }

    #[test]
    fn recorded_releases_all_providers_both_orders() {
        // Mirrors DebridFileSelectorReleaseTest executed cases.
        struct Release {
            season: i64,
            episode: i64,
            file_idx: i64,
            filename: &'static str,
            expected: i64,
            files: Vec<(i64, &'static str, i64)>,
        }
        let releases = vec![
            Release {
                season: 1, episode: 2, file_idx: 5,
                filename: "The.Office.S01E02.720p.BluRay.x264.DUAL-WWW.BLUDV.TV.mkv",
                expected: 3,
                files: vec![
                    (11, "Vida de Escritório (The Office) 2005 - 1ª Temporada Completa Acesse o ORIGINAL WWW.BLUDV.TV/BLUDV.TV.mp4", 53346313),
                    (3, "Vida de Escritório (The Office) 2005 - 1ª Temporada Completa Acesse o ORIGINAL WWW.BLUDV.TV/The.Office.S01E02.720p.BluRay.x264.DUAL-WWW.BLUDV.TV.mkv", 567375172),
                ],
            },
            Release {
                season: 1, episode: 2, file_idx: 246,
                filename: "Breaking Bad (2008) - S01E02 - Cat's in the Bag... (1080p BluRay x265 Silence).mkv",
                expected: 3,
                files: vec![
                    (78, "Breaking Bad (2008) Season 1-5 S01-S05 (1080p BluRay x265 HEVC 10bit AAC 5.1 Silence)/Featurettes/Season 5/Featurettes 5.1/Deleted Scenes/1.mkv", 12515022),
                    (3, "Breaking Bad (2008) Season 1-5 S01-S05 (1080p BluRay x265 HEVC 10bit AAC 5.1 Silence)/Season 1/Breaking Bad (2008) - S01E02 - Cat's in the Bag... (1080p BluRay x265 Silence).mkv", 2185130378),
                ],
            },
            Release {
                season: 1, episode: 2, file_idx: 6,
                filename: "Game.Of.Thrones.S01E02.BluRay.720p.DUAL.WWW.COMANDOTORRENTS.COM.mkv",
                expected: 42,
                files: vec![
                    (5, "[ACESSE COMANDOTORRENTS.COM] Game of Thrones 1ª a 7ª Temporada Completa [720p] [BluRay] [DUAL]/[COMANDOTORRENTS.COM] Game of Thrones 7ª Temporada Completa 2017 [1080p] [DUAL]/COMANDOTORRENTS.COM.mp4", 7767348),
                    (42, "[ACESSE COMANDOTORRENTS.COM] Game of Thrones 1ª a 7ª Temporada Completa [720p] [BluRay] [DUAL]/[COMANDOTORRENTS.COM] Game of Thrones 1ª Temporada Completa 2011 [720p] [DUAL]/Game.Of.Thrones.S01E02.BluRay.720p.DUAL.WWW.COMANDOTORRENTS.COM.mkv", 786979890),
                ],
            },
            Release {
                season: 1, episode: 2, file_idx: 3,
                filename: "[TatakaeFuniSubs] Attack on Titan - S01E02 (BD 1080p AV1) [Dual Audio] [7B6EA33D].mkv",
                expected: 15,
                files: vec![
                    (2, "Attack on Titan S01-04 (BD 1080p) [Dual Audio] [TatakaeFuniSubs]/Season 1/[TatakaeFuniSubs] Attack on Titan - S01E14 (BD 1080p AV1) [Dual Audio] [6981699D].mkv", 356036376),
                    (15, "Attack on Titan S01-04 (BD 1080p) [Dual Audio] [TatakaeFuniSubs]/Season 1/[TatakaeFuniSubs] Attack on Titan - S01E02 (BD 1080p AV1) [Dual Audio] [7B6EA33D].mkv", 521477716),
                ],
            },
            Release {
                season: 2, episode: 3, file_idx: 24,
                filename: "Stranger.Things.S02E03.720p.WEB-DL.6CH.x264.DUAL-WWW.BLUDV.COM.mkv",
                expected: 6,
                files: vec![
                    (2, "Stranger Things 2017 - 2ª Temporada Completa [WEB-DL] WWW.BLUDV.COM/BLUDV.mp4", 33957794),
                    (6, "Stranger Things 2017 - 2ª Temporada Completa [WEB-DL] WWW.BLUDV.COM/Stranger.Things.S02E03.720p.WEB-DL.6CH.x264.DUAL-WWW.BLUDV.COM.mkv", 922263595),
                ],
            },
            Release {
                season: 1, episode: 2, file_idx: 1,
                filename: "Sentenced to Be a Hero - S01E02 (BD 1080p x265 Opus) [Dual Audio] [PMR].mkv",
                expected: 4,
                files: vec![
                    (3, "Sentenced to Be a Hero S01 (BD 1080p x265 Opus) [Dual Audio] [PMR]/Sentenced to Be a Hero - S01E01 (BD 1080p x265 Opus) [Dual Audio] [PMR].mkv", 12359794201),
                    (4, "Sentenced to Be a Hero S01 (BD 1080p x265 Opus) [Dual Audio] [PMR]/Sentenced to Be a Hero - S01E02 (BD 1080p x265 Opus) [Dual Audio] [PMR].mkv", 4817912734),
                ],
            },
        ];
        for release in &releases {
            let resolve = StreamClientResolve {
                filename: Some(release.filename.into()),
                file_idx: Some(release.file_idx),
                season: Some(release.season),
                episode: Some(release.episode),
                ..Default::default()
            };
            let expected_name = release.files.iter().find(|f| f.0 == release.expected).unwrap().1;
            for reversed in [false, true] {
                let mut ordered: Vec<(i64, &'static str, i64)> = release.files.clone();
                if reversed {
                    ordered.reverse();
                }
                let tb_files: Vec<TorBoxFileInfo> =
                    ordered.iter().map(|(id, name, size)| tb(*id, name, *size)).collect();
                assert_eq!(
                    select_torbox_file(&tb_files, &resolve, Some(release.season), Some(release.episode)).map(|f| f.id.as_str()),
                    Some(release.expected.to_string().as_str()),
                    "torbox {}",
                    release.filename
                );
                let rd_files: Vec<RealDebridFileInfo> = ordered
                    .iter()
                    .map(|(id, name, size)| RealDebridFileInfo {
                        id: *id,
                        path: name.to_string(),
                        bytes: *size,
                        selected: false,
                    })
                    .collect();
                assert_eq!(
                    select_real_debrid_file(&rd_files, &resolve, Some(release.season), Some(release.episode)).map(|f| f.id),
                    Some(release.expected),
                    "realdebrid {}",
                    release.filename
                );
                let pm_files: Vec<PremiumizeDirectFile> = ordered
                    .iter()
                    .map(|(id, name, size)| PremiumizeDirectFile {
                        path: Some(name.to_string()),
                        size: Some(*size),
                        link: Some(format!("https://example.com/{id}")),
                    })
                    .collect();
                assert_eq!(
                    select_premiumize_file(&pm_files, &resolve, Some(release.season), Some(release.episode))
                        .and_then(|f| f.path.as_deref()),
                    Some(expected_name),
                    "premiumize {}",
                    release.filename
                );
            }
        }
    }
}
