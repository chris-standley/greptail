//! The text encoding assumed for files without a byte-order mark. UTF-8 is
//! the default; older Windows logs are often in a Windows code page.

use encoding_rs::Encoding;

/// (label, name shown) for the encodings offered in Settings.
pub const CHOICES: &[(&str, &str)] = &[
    ("utf-8", "UTF-8 (default)"),
    ("windows-1252", "Western European (Windows-1252)"),
    ("windows-1250", "Central European (Windows-1250)"),
    ("windows-1251", "Cyrillic (Windows-1251)"),
    ("windows-1253", "Greek (Windows-1253)"),
    ("windows-1254", "Turkish (Windows-1254)"),
    ("shift_jis", "Japanese (Shift_JIS)"),
    ("gbk", "Chinese Simplified (GBK)"),
    ("big5", "Chinese Traditional (Big5)"),
    ("euc-kr", "Korean (EUC-KR)"),
];

pub fn display_name(label: &str) -> &'static str {
    CHOICES
        .iter()
        .find(|(l, _)| *l == label)
        .map_or(CHOICES[0].1, |(_, n)| n)
}

/// The encoding for `label`, or UTF-8 if it is empty or unknown.
pub fn for_label(label: &str) -> &'static Encoding {
    Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_choice_is_a_known_encoding() {
        for (label, _) in CHOICES {
            assert!(Encoding::for_label(label.as_bytes()).is_some(), "{label}");
        }
        assert_eq!(for_label(""), encoding_rs::UTF_8);
        assert_eq!(for_label("windows-1252"), encoding_rs::WINDOWS_1252);
    }
}
