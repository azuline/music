//! The common module is our ugly grab bag of common toys. Though a fully generalized common module is
//! _typically_ a bad idea, we have few enough things in it that it's OK for now.

use std::borrow::Cow;

use unicode_normalization::{UnicodeNormalization, is_nfc};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Normalize to NFC. Unicode can encode the same text in multiple ways: "é" is one codepoint in NFC
/// and an "e" plus a combining accent in NFD. They look identical but compare unequal, so normalize
/// all text that is compared against metadata.
///
/// Text that is already normalized is returned without a copy.
pub fn normalize_unicode(x: &str) -> Cow<'_, str> {
    if is_nfc(x) {
        Cow::Borrowed(x)
    } else {
        Cow::Owned(x.nfc().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_matches_python_package() {
        assert_eq!(VERSION, include_str!("../../music-py/music/.version").trim());
    }

    #[test]
    fn test_normalize_unicode_composes() {
        // Latin: e + combining acute.
        assert_eq!(normalize_unicode("Pre\u{301}ludes"), "Préludes");
        // Several combining marks on one base are reordered canonically and then composed.
        assert_eq!(normalize_unicode("a\u{323}\u{302}"), "\u{1ead}");
        assert_eq!(normalize_unicode("a\u{302}\u{323}"), "\u{1ead}");
        // Hangul: conjoining jamo compose algorithmically into a syllable.
        assert_eq!(normalize_unicode("\u{1112}\u{1161}\u{11ab}"), "한");
        // Kana: base + combining voiced sound mark.
        assert_eq!(normalize_unicode("\u{30ab}\u{3099}"), "ガ");
        // Singletons decompose and do not recompose: the Angstrom sign becomes A with ring.
        assert_eq!(normalize_unicode("\u{212b}"), "\u{c5}");
        // Composition exclusions stay decomposed.
        assert_eq!(normalize_unicode("\u{958}"), "\u{915}\u{93c}");
    }

    #[test]
    fn test_normalize_unicode_is_canonical_not_compatibility() {
        // NFC must not fold compatibility characters, unlike NFKC.
        for x in ["ﬁ", "①", "Ｆｕｌｌｗｉｄｔｈ", "™", "x²"] {
            assert_eq!(normalize_unicode(x), x);
        }
    }

    #[test]
    fn test_normalize_unicode_borrows_normalized_text() {
        for x in ["", "ascii", "Préludes", "한국어", "ガ", "🎵", "a\u{0}b"] {
            assert!(matches!(normalize_unicode(x), Cow::Borrowed(_)), "{x:?} was copied");
            assert_eq!(normalize_unicode(x), x);
        }
        assert!(matches!(normalize_unicode("e\u{301}"), Cow::Owned(_)));
    }

    #[test]
    fn test_normalize_unicode_is_idempotent() {
        for x in [
            "e\u{301}",
            "a\u{302}\u{323}",
            "\u{1112}\u{1161}\u{11ab}",
            "\u{212b}",
            "\u{958}",
            "\u{301}",
        ] {
            let once = normalize_unicode(x).into_owned();
            assert_eq!(normalize_unicode(&once), once);
        }
    }
}
