//! Conversion between JavaScript strings (UTF-16) and the UTF-8 bytes Oniguruma searches.

/// A line encoded the way `vscode-oniguruma`'s `UtfString` encodes it: UTF-8, with lone
/// surrogates written as their 3-byte sequence. Keeps the offset mapping back to UTF-16.
pub struct Utf8Line {
  pub bytes: Vec<u8>,
  /// UTF-8 offset to UTF-16 offset, only when the two differ
  map: Option<Vec<u32>>,
  utf16_len: u32,
}

#[inline]
fn push_code_point(out: &mut Vec<u8>, cp: u32) {
  if cp <= 0x7F {
    out.push(cp as u8);
  } else if cp <= 0x7FF {
    out.push(0xC0 | (cp >> 6) as u8);
    out.push(0x80 | (cp & 0x3F) as u8);
  } else if cp <= 0xFFFF {
    out.push(0xE0 | (cp >> 12) as u8);
    out.push(0x80 | ((cp >> 6) & 0x3F) as u8);
    out.push(0x80 | (cp & 0x3F) as u8);
  } else {
    out.push(0xF0 | (cp >> 18) as u8);
    out.push(0x80 | ((cp >> 12) & 0x3F) as u8);
    out.push(0x80 | ((cp >> 6) & 0x3F) as u8);
    out.push(0x80 | (cp & 0x3F) as u8);
  }
}

impl Utf8Line {
  /// Encode `src`, followed by `\n` when `newline` is set (as vscode-textmate appends to each line).
  pub fn from_utf16(src: &[u16], newline: bool) -> Utf8Line {
    let mut bytes = Vec::with_capacity(src.len() + 1);
    let ascii_len = src.iter().position(|&c| c >= 0x80).unwrap_or(src.len());
    bytes.extend(src[..ascii_len].iter().map(|&c| c as u8));
    let mut map = None;
    if ascii_len < src.len() {
      let mut m: Vec<u32> = (0..ascii_len as u32).collect();
      let mut i = ascii_len;
      while i < src.len() {
        let c = src[i] as u32;
        let mut cp = c;
        let mut pair = false;
        if (0xD800..=0xDBFF).contains(&c) && i + 1 < src.len() {
          let n = src[i + 1] as u32;
          if (0xDC00..=0xDFFF).contains(&n) {
            cp = (((c - 0xD800) << 10) + 0x10000) | (n - 0xDC00);
            pair = true;
          }
        }
        let before = bytes.len();
        push_code_point(&mut bytes, cp);
        for _ in before..bytes.len() {
          m.push(i as u32);
        }
        i += if pair { 2 } else { 1 };
      }
      map = Some(m);
    }
    let mut utf16_len = src.len() as u32;
    if newline {
      bytes.push(b'\n');
      if let Some(m) = map.as_mut() {
        m.push(utf16_len);
      }
      utf16_len += 1;
    }
    if let Some(m) = map.as_mut() {
      m.push(utf16_len);
    }
    Utf8Line { bytes, map, utf16_len }
  }

  pub fn from_str(s: &str, newline: bool) -> Utf8Line {
    let utf16: Vec<u16> = s.encode_utf16().collect();
    Utf8Line::from_utf16(&utf16, newline)
  }

  /// Same as `OnigString.convertUtf8OffsetToUtf16`
  #[inline]
  pub fn to_utf16(&self, offset: u32) -> u32 {
    match &self.map {
      None => offset,
      Some(m) => {
        if offset as usize >= m.len() {
          self.utf16_len
        } else {
          m[offset as usize]
        }
      }
    }
  }

  /// Same as `OnigString.convertUtf16OffsetToUtf8`
  pub fn to_utf8(&self, offset: u32) -> u32 {
    let Some(m) = &self.map else { return offset };
    if offset >= self.utf16_len {
      return (m.len() - 1) as u32;
    }
    // The first byte of the code point holding UTF-16 offset `offset`
    let i = m.partition_point(|&u| u < offset);
    if i < m.len() && m[i] == offset {
      i as u32
    } else {
      // A low surrogate: its pair starts at the last byte mapped below it
      let mut j = i.saturating_sub(1);
      while j > 0 && m[j - 1] == m[j] {
        j -= 1;
      }
      j as u32
    }
  }

  pub fn utf16_len(&self) -> u32 {
    self.utf16_len
  }

  pub fn is_ascii(&self) -> bool {
    self.map.is_none()
  }
}

/// UTF-16 to a Rust string, replacing lone surrogates
pub fn utf16_to_string(src: &[u16]) -> String {
  String::from_utf16_lossy(src)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn maps_offsets() {
    let line = Utf8Line::from_str("aé😀b", true);
    assert_eq!(line.bytes, "aé😀b\n".as_bytes());
    // a(0) é(1,2) 😀(3..7) b(7) \n(8) end(9)
    assert_eq!(line.to_utf16(0), 0);
    assert_eq!(line.to_utf16(1), 1);
    assert_eq!(line.to_utf16(3), 2);
    assert_eq!(line.to_utf16(7), 4);
    assert_eq!(line.to_utf16(8), 5);
    assert_eq!(line.to_utf16(9), 6);
  }

  #[test]
  fn lone_surrogates() {
    let line = Utf8Line::from_utf16(&[0xD800, 0x61], false);
    assert_eq!(line.bytes, vec![0xED, 0xA0, 0x80, 0x61]);
    assert_eq!(line.to_utf16(3), 1);
  }
}
