//! Characters that hide or reorder untrusted text on screen.

/// Characters that paint no glyph but change how the text around them reads.
///
/// They are `Cf`, `Zl` or `Zp`, not `Cc`, so `char::is_control` misses them, and a bidi
/// override can reverse part of a line.
pub fn is_invisible_formatting(c: char) -> bool {
    matches!(c,
        '\u{00AD}'                 // soft hyphen
        | '\u{061C}'               // Arabic letter mark
        | '\u{200B}'..='\u{200F}'  // zero-width space/joiners, LRM/RLM
        | '\u{202A}'..='\u{202E}'  // bidi embeddings and overrides
        | '\u{2028}' | '\u{2029}'  // line and paragraph separators
        | '\u{2060}'..='\u{2064}'  // word joiner, invisible operators
        | '\u{2066}'..='\u{2069}'  // bidi isolates
        | '\u{FEFF}'               // BOM / zero-width no-break space
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bidi_and_zero_width_characters_are_invisible_formatting() {
        for c in [
            '\u{202E}', '\u{2067}', '\u{200B}', '\u{FEFF}', '\u{00AD}', '\u{2028}',
        ] {
            assert!(is_invisible_formatting(c), "U+{:04X}", c as u32);
        }
        for c in ['a', ' ', 'é', '日'] {
            assert!(!is_invisible_formatting(c), "{c}");
        }
    }
}
