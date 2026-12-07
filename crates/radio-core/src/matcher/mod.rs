//! Track deduplication and cross-provider artist matching engine.
//!
//! Full ISRC + Jaro-Winkler + transliteration matching is implemented in Stage 3.

/// Normalizes a track or artist name for matching comparisons.
#[must_use]
pub fn normalize_label(input: &str) -> String {
    input
        .trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
