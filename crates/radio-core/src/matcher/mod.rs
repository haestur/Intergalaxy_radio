//! Track deduplication and cross-provider artist matching engine.

use std::collections::HashSet;

use uuid::Uuid;

use crate::models::{
    ArtistSourceInfo, ArtistSyncStatus, CanonicalArtist, CanonicalTrack, ExternalArtist,
    ExternalTrack, TrackSourceInfo,
};

/// Maximum duration difference (milliseconds) allowed when matching tracks without ISRC.
pub const MAX_DURATION_DIFF_MS: u64 = 3000;

/// Minimum Jaro-Winkler similarity threshold for normalized track titles.
pub const MIN_TITLE_SIMILARITY: f64 = 0.92;

/// Minimum Jaro-Winkler similarity threshold for normalized/transliterated artist names.
pub const MIN_ARTIST_SIMILARITY: f64 = 0.90;

/// Minimum Jaro-Winkler similarity threshold for cross-provider artist matching.
pub const MIN_ARTIST_EXACT_SIMILARITY: f64 = 0.95;

const PAREN_NOISE_KEYWORDS: &[&str] = &[
    "feat",
    "ft",
    "featuring",
    "remaster",
    "remastered",
    "remastering",
    "radio edit",
    "original mix",
    "explicit",
    "clean",
    "deluxe",
    "bonus track",
    "acoustic",
    "live",
    "version",
    "edit",
];

const DASH_NOISE_KEYWORDS: &[&str] = &[
    "remaster",
    "remastered",
    "remastering",
    "radio edit",
    "original mix",
    "explicit",
    "clean",
    "deluxe",
    "bonus track",
    "live",
];

/// Normalizes a track title or artist label for fuzzy matching.
///
/// Lowercases text, strips service suffixes such as `(feat. ...)`, `(Remastered ...)`,
/// `(Radio Edit)`, `(Original Mix)`, `[Explicit]`, `- Remastered`, and normalizes
/// punctuation and whitespace.
#[must_use]
pub fn normalize_label(input: &str) -> String {
    let lower = input.trim().to_lowercase().replace('ё', "е");
    let stripped_parens = strip_service_brackets(&lower);
    let stripped_dash = strip_trailing_dash_suffix(&stripped_parens);
    let stripped_feat = strip_inline_feat(&stripped_dash);

    let cleaned: String = stripped_feat
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch.is_whitespace() {
                ch
            } else {
                ' '
            }
        })
        .collect();

    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Transliterates Cyrillic text into Latin characters for cross-script matching.
#[must_use]
pub fn transliterate_cyrillic(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            'а' => out.push('a'),
            'б' => out.push('b'),
            'в' => out.push('v'),
            'г' => out.push('g'),
            'д' => out.push('d'),
            'е' => out.push('e'),
            'ё' => out.push_str("yo"),
            'ж' => out.push_str("zh"),
            'з' => out.push('z'),
            'и' => out.push('i'),
            'й' => out.push('y'),
            'к' => out.push('k'),
            'л' => out.push('l'),
            'м' => out.push('m'),
            'н' => out.push('n'),
            'о' => out.push('o'),
            'п' => out.push('p'),
            'р' => out.push('r'),
            'с' => out.push('s'),
            'т' => out.push('t'),
            'у' => out.push('u'),
            'ф' => out.push('f'),
            'х' => out.push_str("kh"),
            'ц' => out.push_str("ts"),
            'ч' => out.push_str("ch"),
            'ш' => out.push_str("sh"),
            'щ' => out.push_str("shch"),
            'ъ' | 'ь' => {}
            'ы' => out.push('y'),
            'э' => out.push('e'),
            'ю' => out.push_str("yu"),
            'я' => out.push_str("ya"),
            other => out.push(other),
        }
    }
    out
}

/// Computes Jaro-Winkler similarity (`0.0..=1.0`) over Unicode scalar values.
#[must_use]
pub fn jaro_winkler(a: &str, b: &str) -> f64 {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();

    if a_chars.is_empty() && b_chars.is_empty() {
        return 1.0;
    }
    if a_chars.is_empty() || b_chars.is_empty() {
        return 0.0;
    }
    if a_chars == b_chars {
        return 1.0;
    }

    let max_len = a_chars.len().max(b_chars.len());
    let match_distance = (max_len / 2).saturating_sub(1);

    let mut a_matched = vec![false; a_chars.len()];
    let mut b_matched = vec![false; b_chars.len()];
    let mut matches = 0usize;

    for (i, &ac) in a_chars.iter().enumerate() {
        let start = i.saturating_sub(match_distance);
        let end = (i + match_distance + 1).min(b_chars.len());
        for j in start..end {
            if !b_matched[j] && ac == b_chars[j] {
                a_matched[i] = true;
                b_matched[j] = true;
                matches += 1;
                break;
            }
        }
    }

    if matches == 0 {
        return 0.0;
    }

    let mut transpositions = 0usize;
    let mut b_idx = 0usize;
    for (i, &matched) in a_matched.iter().enumerate() {
        if !matched {
            continue;
        }
        while !b_matched[b_idx] {
            b_idx += 1;
        }
        if a_chars[i] != b_chars[b_idx] {
            transpositions += 1;
        }
        b_idx += 1;
    }

    let m = matches as f64;
    let t = (transpositions as f64) / 2.0;
    let jaro = (m / (a_chars.len() as f64) + m / (b_chars.len() as f64) + (m - t) / m) / 3.0;

    let prefix_len = a_chars
        .iter()
        .zip(b_chars.iter())
        .take(4)
        .take_while(|(ca, cb)| ca == cb)
        .count();

    jaro + (prefix_len as f64) * 0.1 * (1.0 - jaro)
}

/// Validates and normalizes an ISRC code (12 alphanumeric characters).
#[must_use]
pub fn normalize_isrc(raw: Option<&str>) -> Option<String> {
    let cleaned: String = raw?
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.len() == 12 {
        Some(cleaned)
    } else {
        None
    }
}

/// Checks if two external tracks represent the same canonical recording.
#[must_use]
pub fn tracks_match(a: &ExternalTrack, b: &ExternalTrack) -> bool {
    if let (Some(isrc_a), Some(isrc_b)) = (
        normalize_isrc(a.isrc.as_deref()),
        normalize_isrc(b.isrc.as_deref()),
    ) {
        return isrc_a == isrc_b;
    }

    if a.duration_ms > 0
        && b.duration_ms > 0
        && a.duration_ms.abs_diff(b.duration_ms) > MAX_DURATION_DIFF_MS
    {
        return false;
    }

    let title_a = normalize_label(&a.title);
    let title_b = normalize_label(&b.title);
    if title_a.is_empty() || title_b.is_empty() {
        return false;
    }

    let title_sim = jaro_winkler(&title_a, &title_b).max(jaro_winkler(
        &transliterate_cyrillic(&title_a),
        &transliterate_cyrillic(&title_b),
    ));
    if title_sim < MIN_TITLE_SIMILARITY {
        return false;
    }

    primary_artists_match(&a.artist_names, &b.artist_names)
}

/// Checks if two artist names match (including Cyrillic <-> Latin transliteration).
#[must_use]
pub fn primary_artists_match(a: &str, b: &str) -> bool {
    let first_a = primary_artist_segment(a);
    let first_b = primary_artist_segment(b);
    let norm_a = normalize_label(first_a);
    let norm_b = normalize_label(first_b);
    if norm_a.is_empty() || norm_b.is_empty() {
        return false;
    }

    let direct = jaro_winkler(&norm_a, &norm_b);
    let translit = jaro_winkler(
        &transliterate_cyrillic(&norm_a),
        &transliterate_cyrillic(&norm_b),
    );
    direct.max(translit) >= MIN_ARTIST_SIMILARITY
}

/// Checks if two external artist records refer to the same artist, using catalog
/// confirmation when sample titles are available on both sides.
#[must_use]
pub fn artists_match(a: &ExternalArtist, b: &ExternalArtist) -> bool {
    let norm_a = normalize_label(&a.name);
    let norm_b = normalize_label(&b.name);
    if norm_a.is_empty() || norm_b.is_empty() {
        return false;
    }

    let sim = jaro_winkler(&norm_a, &norm_b).max(jaro_winkler(
        &transliterate_cyrillic(&norm_a),
        &transliterate_cyrillic(&norm_b),
    ));
    if sim < MIN_ARTIST_EXACT_SIMILARITY {
        return false;
    }

    if a.sample_titles.is_empty() || b.sample_titles.is_empty() {
        return true;
    }

    let b_norm: Vec<(String, String)> = b
        .sample_titles
        .iter()
        .map(|t| {
            let n = normalize_label(t);
            let tr = transliterate_cyrillic(&n);
            (n, tr)
        })
        .collect();
    a.sample_titles.iter().any(|title_a| {
        let na = normalize_label(title_a);
        if na.is_empty() {
            return false;
        }
        let tra = transliterate_cyrillic(&na);
        b_norm.iter().any(|(nb, trb)| {
            !nb.is_empty()
                && jaro_winkler(&na, nb).max(jaro_winkler(&tra, trb)) >= MIN_TITLE_SIMILARITY
        })
    })
}

/// Deduplicates raw provider tracks into canonical tracks with aggregated sources.
#[must_use]
pub fn deduplicate_tracks(external_tracks: Vec<ExternalTrack>) -> Vec<CanonicalTrack> {
    let mut groups: Vec<(ExternalTrack, CanonicalTrack)> = Vec::new();

    for ext in external_tracks {
        let source = TrackSourceInfo {
            provider: ext.provider,
            external_id: ext.external_id.clone(),
            stream_quality: ext.stream_quality.clone(),
            is_available: true,
        };

        if let Some((rep, canonical)) = groups.iter_mut().find(|(rep, _)| tracks_match(rep, &ext)) {
            if canonical.isrc.is_none() {
                let norm = normalize_isrc(ext.isrc.as_deref());
                if norm.is_some() {
                    rep.isrc = norm.clone();
                    canonical.isrc = norm;
                }
            }
            if canonical.duration_ms == 0 && ext.duration_ms > 0 {
                rep.duration_ms = ext.duration_ms;
                canonical.duration_ms = ext.duration_ms;
            }
            if canonical.cover_url.is_none() {
                canonical.cover_url = ext.cover_url;
            }
            canonical.is_liked = canonical.is_liked || ext.is_liked;

            let already_has_provider = canonical
                .sources
                .iter()
                .any(|s| s.provider == source.provider);
            if !already_has_provider {
                canonical.sources.push(source);
            }
        } else {
            let canonical = CanonicalTrack {
                id: Uuid::new_v4().to_string(),
                isrc: normalize_isrc(ext.isrc.as_deref()),
                title: ext.title.clone(),
                artist_names: ext.artist_names.clone(),
                duration_ms: ext.duration_ms,
                cover_url: ext.cover_url.clone(),
                is_liked: ext.is_liked,
                sources: vec![source],
            };
            groups.push((ext, canonical));
        }
    }

    groups.into_iter().map(|(_, c)| c).collect()
}

/// Deduplicates raw provider artists into canonical artists with aggregated sources.
#[must_use]
pub fn deduplicate_artists(external_artists: Vec<ExternalArtist>) -> Vec<CanonicalArtist> {
    let mut groups: Vec<(ExternalArtist, CanonicalArtist)> = Vec::new();

    for ext in external_artists {
        let source = ArtistSourceInfo {
            provider: ext.provider,
            external_id: ext.external_id.clone(),
            is_liked_remote: false,
            sync_status: ArtistSyncStatus::Synced,
        };

        if let Some((rep, canonical)) = groups.iter_mut().find(|(rep, _)| artists_match(rep, &ext))
        {
            if canonical.avatar_url.is_none() {
                canonical.avatar_url = ext.avatar_url;
            }
            for title in ext.sample_titles {
                if !rep.sample_titles.contains(&title) {
                    rep.sample_titles.push(title);
                }
            }
            let already_has = canonical
                .sources
                .iter()
                .any(|s| s.provider == source.provider);
            if !already_has {
                canonical.sources.push(source);
            }
        } else {
            let canonical = CanonicalArtist {
                id: Uuid::new_v4().to_string(),
                name: ext.name.clone(),
                avatar_url: ext.avatar_url.clone(),
                is_liked: false,
                sources: vec![source],
            };
            groups.push((ext, canonical));
        }
    }

    let mut seen_ids = HashSet::new();
    groups
        .into_iter()
        .map(|(_, c)| c)
        .filter(|c| seen_ids.insert(c.id.clone()))
        .collect()
}

fn primary_artist_segment(artist_names: &str) -> &str {
    artist_names
        .split([',', '&'])
        .next()
        .map(str::trim)
        .unwrap_or(artist_names)
}

fn contains_whole_phrase(haystack: &str, phrase: &str) -> bool {
    let normalized_haystack: String = haystack
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect();
    let padded_h = format!(
        " {} ",
        normalized_haystack
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    );
    let normalized_phrase: String = phrase
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect();
    let padded_p = format!(
        " {} ",
        normalized_phrase
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    );
    padded_h.contains(&padded_p)
}

fn strip_service_brackets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let open = chars[i];
        if open == '(' || open == '[' {
            let close = if open == '(' { ')' } else { ']' };
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == close) {
                let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                let is_noise = PAREN_NOISE_KEYWORDS
                    .iter()
                    .any(|kw| contains_whole_phrase(&inner, kw));
                if is_noise {
                    i = i + 1 + rel_end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    out
}

fn strip_trailing_dash_suffix(input: &str) -> String {
    for sep in [" - ", " — ", " – "] {
        if let Some((head, tail)) = input.rsplit_once(sep) {
            if DASH_NOISE_KEYWORDS.iter().any(|kw| tail.contains(kw)) {
                return head.to_owned();
            }
        }
    }
    input.to_owned()
}

fn strip_inline_feat(input: &str) -> String {
    for marker in [" feat. ", " feat ", " ft. ", " ft "] {
        if let Some((head, _)) = input.split_once(marker) {
            return head.to_owned();
        }
    }
    input.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ProviderId;

    fn make_track(
        provider: ProviderId,
        id: &str,
        isrc: Option<&str>,
        title: &str,
        artist: &str,
        duration_ms: u64,
    ) -> ExternalTrack {
        ExternalTrack {
            provider,
            external_id: id.to_owned(),
            isrc: isrc.map(str::to_owned),
            title: title.to_owned(),
            artist_names: artist.to_owned(),
            duration_ms,
            cover_url: None,
            stream_quality: None,
            is_liked: false,
        }
    }

    #[test]
    fn normalizes_service_suffixes_and_punctuation() {
        assert_eq!(
            normalize_label("Starlight (Remastered 2021) [Explicit]"),
            "starlight"
        );
        assert_eq!(
            normalize_label("Cosmic Song (feat. DJ Nova) - Radio Edit"),
            "cosmic song"
        );
        assert_eq!(
            normalize_label("Трава у дома (Original Mix)"),
            "трава у дома"
        );
    }

    #[test]
    fn merges_tracks_by_exact_isrc_even_with_different_durations() {
        let sp = make_track(
            ProviderId::Spotify,
            "sp-1",
            Some("gb-aht-06-00084"),
            "Starlight (Remastered)",
            "Muse",
            240_000,
        );
        let am = make_track(
            ProviderId::Apple,
            "am-1",
            Some("GBAHT0600084"),
            "Starlight",
            "MUSE",
            247_000,
        );

        let merged = deduplicate_tracks(vec![sp, am]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].sources.len(), 2);
        assert_eq!(merged[0].isrc.as_deref(), Some("GBAHT0600084"));
    }

    #[test]
    fn merges_tracks_without_isrc_using_fuzzy_title_translit_and_duration_tolerance() {
        let ym = make_track(
            ProviderId::Yandex,
            "ym-1",
            None,
            "Трава у дома (Remastered)",
            "Земляне",
            238_000,
        );
        let sc = make_track(
            ProviderId::Soundcloud,
            "sc-1",
            None,
            "Трава у дома",
            "Zemlyane",
            240_900,
        );
        let too_long = make_track(
            ProviderId::Vk,
            "vk-1",
            None,
            "Трава у дома",
            "Земляне",
            241_001,
        );

        assert!(tracks_match(&ym, &sc));
        assert!(!tracks_match(&ym, &too_long));

        let merged = deduplicate_tracks(vec![ym, sc, too_long]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].sources.len(), 2);
        assert_eq!(merged[1].sources.len(), 1);
    }

    #[test]
    fn deduplicate_tracks_keeps_single_badge_per_provider() {
        let vk_a = make_track(
            ProviderId::Vk,
            "vk-1",
            None,
            "Black Dog",
            "SAMURAI",
            264_000,
        );
        let vk_b = make_track(
            ProviderId::Vk,
            "vk-2",
            None,
            "Black Dog",
            "SAMURAI",
            264_000,
        );
        let yt = make_track(
            ProviderId::Ytmusic,
            "yt-1",
            None,
            "Black Dog",
            "SAMURAI",
            264_000,
        );
        let merged = deduplicate_tracks(vec![vk_a, vk_b, yt]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].sources.len(), 2);
    }

    #[test]
    fn artist_matching_checks_transliteration_and_catalog_overlap() {
        let a = ExternalArtist {
            provider: ProviderId::Yandex,
            external_id: "y-1".to_owned(),
            name: "Кино".to_owned(),
            avatar_url: None,
            sample_titles: vec!["Группа крови".to_owned()],
        };
        let b = ExternalArtist {
            provider: ProviderId::Spotify,
            external_id: "s-1".to_owned(),
            name: "Kino".to_owned(),
            avatar_url: None,
            sample_titles: vec!["Группа крови (Remastered)".to_owned()],
        };
        let imposter = ExternalArtist {
            provider: ProviderId::Soundcloud,
            external_id: "sc-9".to_owned(),
            name: "Kino".to_owned(),
            avatar_url: None,
            sample_titles: vec!["Totally Different Album".to_owned()],
        };

        assert!(artists_match(&a, &b));
        assert!(!artists_match(&a, &imposter));
    }
}
