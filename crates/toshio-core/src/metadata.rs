//! vscode-textmate's `EncodedTokenMetadata`: token attributes packed in 32 bits.
//!
//! ```text
//! bbbb bbbb ffff ffff fFFF FBTT LLLL LLLL
//! ```
//! L = language id, T = standard token type, B = balanced brackets,
//! F = font style, f = foreground color id, b = background color id

pub const FONT_STYLE_NOT_SET: i32 = -1;
/// `OptionalStandardTokenType.NotSet`
pub const TOKEN_TYPE_NOT_SET: u32 = 8;

const LANGUAGEID_MASK: u32 = 0b0000_0000_0000_0000_0000_0000_1111_1111;
const TOKEN_TYPE_MASK: u32 = 0b0000_0000_0000_0000_0000_0011_0000_0000;
const BALANCED_BRACKETS_MASK: u32 = 0b0000_0000_0000_0000_0000_0100_0000_0000;
const FONT_STYLE_MASK: u32 = 0b0000_0000_0000_0000_0111_1000_0000_0000;
const FOREGROUND_MASK: u32 = 0b0000_0000_1111_1111_1000_0000_0000_0000;
const BACKGROUND_MASK: u32 = 0b1111_1111_0000_0000_0000_0000_0000_0000;

#[inline]
pub fn language_id(m: u32) -> u32 {
  m & LANGUAGEID_MASK
}

#[inline]
pub fn token_type(m: u32) -> u32 {
  (m & TOKEN_TYPE_MASK) >> 8
}

#[inline]
pub fn balanced_brackets(m: u32) -> bool {
  m & BALANCED_BRACKETS_MASK != 0
}

#[inline]
pub fn font_style(m: u32) -> u32 {
  (m & FONT_STYLE_MASK) >> 11
}

#[inline]
pub fn foreground(m: u32) -> u32 {
  (m & FOREGROUND_MASK) >> 15
}

#[inline]
pub fn background(m: u32) -> u32 {
  (m & BACKGROUND_MASK) >> 24
}

/// Update the fields of `m`. `0`, `NOT_SET` and `None` leave a field as is.
#[inline]
pub fn set(m: u32, language: u32, token_type_: u32, brackets: Option<bool>, font_style_: i32, fg: u32, bg: u32) -> u32 {
  let mut l = language_id(m);
  let mut t = token_type(m);
  let mut b = balanced_brackets(m) as u32;
  let mut f = font_style(m);
  let mut fgc = foreground(m);
  let mut bgc = background(m);
  if language != 0 {
    l = language;
  }
  if token_type_ != TOKEN_TYPE_NOT_SET {
    t = token_type_;
  }
  if let Some(v) = brackets {
    b = v as u32;
  }
  if font_style_ != FONT_STYLE_NOT_SET {
    f = font_style_ as u32;
  }
  if fg != 0 {
    fgc = fg;
  }
  if bg != 0 {
    bgc = bg;
  }
  // Same 32-bit wrapping as the JavaScript bitwise operators
  l | t.wrapping_shl(8) | b.wrapping_shl(10) | f.wrapping_shl(11) | fgc.wrapping_shl(15) | bgc.wrapping_shl(24)
}

/// `BasicScopeAttributesProvider._toStandardTokenType`: the first
/// `\b(comment|string|regex|meta\.embedded)\b` match decides the type.
pub fn standard_token_type(scope: &str) -> u32 {
  const WORDS: [(&str, u32); 4] = [("comment", 1), ("string", 2), ("regex", 3), ("meta.embedded", 0)];
  let b = scope.as_bytes();
  let is_word = |i: usize| i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_');
  for i in 0..b.len() {
    // `\b` before: start, or a non-word to word transition (each candidate starts with a word char)
    if i > 0 && is_word(i - 1) {
      continue;
    }
    for (w, t) in WORDS {
      if b[i..].starts_with(w.as_bytes()) {
        let end = i + w.len();
        if !is_word(end) {
          return t;
        }
      }
    }
  }
  TOKEN_TYPE_NOT_SET
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn roundtrip() {
    let m = set(0, 1, TOKEN_TYPE_NOT_SET, None, 0, 3, 4);
    assert_eq!(language_id(m), 1);
    assert_eq!(token_type(m), 0);
    assert_eq!(foreground(m), 3);
    assert_eq!(background(m), 4);
    let m2 = set(m, 0, 2, Some(true), 2, 0, 0);
    assert_eq!(token_type(m2), 2);
    assert!(balanced_brackets(m2));
    assert_eq!(font_style(m2), 2);
    assert_eq!(foreground(m2), 3);
  }

  #[test]
  fn token_types() {
    assert_eq!(standard_token_type("comment.line.ts"), 1);
    assert_eq!(standard_token_type("string.quoted"), 2);
    assert_eq!(standard_token_type("meta.embedded.block"), 0);
    assert_eq!(standard_token_type("strings"), TOKEN_TYPE_NOT_SET);
    assert_eq!(standard_token_type("xcomment"), TOKEN_TYPE_NOT_SET);
    assert_eq!(standard_token_type("punctuation.definition.comment"), 1);
  }
}
