//! Bytes a regex can't match without, to skip searches that can't succeed.
//!
//! Most patterns of a grammar don't match on most lines, and each Oniguruma search
//! costs a call and a scan of the rest of the line. A pattern like `\s*(/)` can only
//! match if the line has a `/` at or after the search position; finding out is a
//! table lookup.
//!
//! The analysis is conservative: anything it doesn't understand counts as requiring
//! nothing. It only looks at what a match consumes or what a positive look-ahead
//! requires, both of which lie at or after the position the search starts from.

use std::fmt;

/// A set of bytes, at least one of which must occur at or after the search position
#[derive(Clone, PartialEq, Eq)]
pub struct Required {
  bytes: Vec<u8>,
  /// Derived from case-insensitive letters: Unicode case folding lets non-ASCII
  /// characters match them, so only valid on ASCII text
  pub ascii_only: bool,
}

impl fmt::Debug for Required {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(
      f,
      "{:?}{}",
      String::from_utf8_lossy(&self.bytes),
      if self.ascii_only { " (ascii)" } else { "" }
    )
  }
}

/// Where each byte last occurs in a line
pub struct ByteIndex {
  last: [i32; 256],
}

impl ByteIndex {
  pub fn new(bytes: &[u8]) -> ByteIndex {
    let mut last = [-1; 256];
    for (i, &b) in bytes.iter().enumerate() {
      last[b as usize] = i as i32;
    }
    ByteIndex { last }
  }
}

impl Required {
  /// Whether some required byte occurs at or after `position`
  #[inline]
  pub fn may_match(&self, index: &ByteIndex, position: usize) -> bool {
    self.bytes.iter().any(|&b| index.last[b as usize] >= position as i32)
  }
}

/// Requirement of a part of a pattern
#[derive(Clone)]
#[allow(clippy::large_enum_variant)] // Short-lived, while analyzing a pattern
enum Req {
  /// Nothing known (or nothing required)
  Any,
  /// Some byte of the set; `ascii_only` as in `Required`
  Set([bool; 256], bool),
}

/// Sets larger than this aren't worth checking
const MAX_SET: usize = 16;

impl Req {
  fn byte(b: u8, ignore_case: bool) -> Req {
    let mut set = [false; 256];
    if ignore_case && b.is_ascii_alphabetic() {
      set[b.to_ascii_lowercase() as usize] = true;
      set[b.to_ascii_uppercase() as usize] = true;
      Req::Set(set, true)
    } else {
      set[b as usize] = true;
      Req::Set(set, false)
    }
  }

  fn size(&self) -> usize {
    match self {
      Req::Any => usize::MAX,
      Req::Set(s, _) => s.iter().filter(|&&b| b).count(),
    }
  }

  /// Every alternative requires its own set: a match requires their union
  fn union(self, other: Req) -> Req {
    match (self, other) {
      (Req::Set(mut a, x), Req::Set(b, y)) => {
        for i in 0..256 {
          a[i] |= b[i];
        }
        let r = Req::Set(a, x || y);
        if r.size() > MAX_SET {
          Req::Any
        } else {
          r
        }
      }
      _ => Req::Any,
    }
  }

  /// Both are required: keep the more selective
  fn best(self, other: Req) -> Req {
    let score = |r: &Req| match r {
      Req::Any => usize::MAX,
      Req::Set(s, ascii_only) => {
        // Prefer few bytes, then bytes that are rare in code: not letters, digits or spaces
        let common = s
          .iter()
          .enumerate()
          .filter(|(i, &b)| b && ((*i as u8).is_ascii_alphanumeric() || *i as u8 == b' '))
          .count();
        r.size() * 4 + common * 2 + *ascii_only as usize
      }
    };
    if score(&other) < score(&self) {
      other
    } else {
      self
    }
  }
}

struct Parser<'a> {
  p: &'a [u8],
  i: usize,
}

/// The pattern is something this analysis doesn't handle
struct Unsupported;

type R<T> = Result<T, Unsupported>;

impl Parser<'_> {
  fn peek(&self) -> Option<u8> {
    self.p.get(self.i).copied()
  }

  fn peek_at(&self, offset: usize) -> Option<u8> {
    self.p.get(self.i + offset).copied()
  }

  /// Alternatives up to the closing `)` of the current group (not consumed) or the end
  fn alternation(&mut self, mut ignore_case: bool) -> R<Req> {
    let mut req = self.sequence(&mut ignore_case)?;
    while self.peek() == Some(b'|') {
      self.i += 1;
      let next = self.sequence(&mut ignore_case)?;
      req = req.union(next);
    }
    Ok(req)
  }

  fn sequence(&mut self, ignore_case: &mut bool) -> R<Req> {
    let mut req = Req::Any;
    let mut first = true;
    while let Some(c) = self.peek() {
      if c == b'|' || c == b')' {
        break;
      }
      // Inline options: Oniguruma nests the rest of the group under them, alternatives
      // included; only handle them at the start of a group
      if c == b'(' && self.peek_at(1) == Some(b'?') && matches!(self.peek_at(2), Some(b'i' | b'm' | b'-')) {
        let (options, end) = self.options(self.i + 2, *ignore_case)?;
        if self.p[end] == b')' {
          if !first {
            return Err(Unsupported);
          }
          *ignore_case = options;
          self.i = end + 1;
          continue;
        }
      }
      first = false;
      let atom = self.atom(*ignore_case)?;
      let atom = self.quantifier(atom)?;
      req = req.best(atom);
    }
    Ok(req)
  }

  /// Parse `imx-imx` letters from `at`; returns ignore-case and the index of `:` or `)`
  fn options(&self, mut at: usize, mut ignore_case: bool) -> R<(bool, usize)> {
    let mut on = true;
    while let Some(&c) = self.p.get(at) {
      match c {
        b'i' => ignore_case = on,
        b'm' => {}
        b'-' => on = false,
        b':' | b')' => return Ok((ignore_case, at)),
        _ => return Err(Unsupported),
      }
      at += 1;
    }
    Err(Unsupported)
  }

  /// Apply a following quantifier: a minimum of zero requires nothing
  fn quantifier(&mut self, atom: Req) -> R<Req> {
    let min = match self.peek() {
      Some(b'*') | Some(b'?') => {
        self.i += 1;
        0
      }
      Some(b'+') => {
        self.i += 1;
        1
      }
      Some(b'{') => match self.interval() {
        Some((min, end)) => {
          self.i = end;
          min
        }
        // Not an interval: a literal `{`, handled as the next atom
        None => return Ok(atom),
      },
      _ => return Ok(atom),
    };
    // Lazy and possessive suffixes
    if matches!(self.peek(), Some(b'?') | Some(b'+')) {
      self.i += 1;
    }
    if matches!(self.peek(), Some(b'*' | b'+' | b'?' | b'{')) {
      // Stacked quantifiers
      return self.quantifier(if min == 0 { Req::Any } else { atom });
    }
    Ok(if min == 0 { Req::Any } else { atom })
  }

  /// `{n}`, `{n,}`, `{,m}` or `{n,m}` at the current position: (minimum, index after)
  fn interval(&self) -> Option<(u32, usize)> {
    let mut j = self.i + 1;
    let digits = |j: &mut usize| {
      let start = *j;
      while self.p.get(*j).is_some_and(|b| b.is_ascii_digit()) {
        *j += 1;
      }
      std::str::from_utf8(&self.p[start..*j])
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
    };
    let low = digits(&mut j);
    let mut high = low;
    if self.p.get(j) == Some(&b',') {
      j += 1;
      high = digits(&mut j);
    }
    if self.p.get(j) != Some(&b'}') || (low.is_none() && high.is_none()) {
      return None;
    }
    Some((low.unwrap_or(0), j + 1))
  }

  fn atom(&mut self, ignore_case: bool) -> R<Req> {
    let c = self.peek().ok_or(Unsupported)?;
    match c {
      b'\\' => {
        let next = self.peek_at(1).ok_or(Unsupported)?;
        self.i += 2;
        Ok(match next {
          b'n' => Req::byte(b'\n', false),
          b't' => Req::byte(b'\t', false),
          b'r' => Req::byte(b'\r', false),
          // Escapes with arguments: skip the argument, require nothing
          b'x' | b'o' | b'p' | b'P' | b'k' | b'g' if matches!(self.peek(), Some(b'{' | b'<' | b'\'')) => {
            let close = match self.peek() {
              Some(b'{') => b'}',
              Some(b'<') => b'>',
              _ => b'\'',
            };
            self.i += 1;
            self.skip_to(close)?;
            Req::Any
          }
          b'x' => {
            self.skip_while(2, |b| b.is_ascii_hexdigit());
            Req::Any
          }
          b'u' => {
            self.skip_while(4, |b| b.is_ascii_hexdigit());
            Req::Any
          }
          // Back references and octal codes
          b'0'..=b'9' => {
            self.skip_while(usize::MAX, |b| b.is_ascii_digit());
            Req::Any
          }
          // `\cX`, `\C-X`, `\M-X`
          b'c' => {
            self.i += 1;
            Req::Any
          }
          b'C' | b'M' => {
            if self.peek() == Some(b'-') {
              self.i += 2;
            }
            Req::Any
          }
          _ if next.is_ascii_punctuation() => Req::byte(next, ignore_case),
          _ if next.is_ascii() => Req::Any,
          // An escaped non-ASCII character is that character
          _ => {
            self.i -= 1;
            self.non_ascii(ignore_case)
          }
        })
      }
      b'[' => self.class(ignore_case),
      b'(' => self.group(ignore_case),
      b'.' | b'^' | b'$' => {
        self.i += 1;
        Ok(Req::Any)
      }
      b'*' | b'+' | b'?' => Err(Unsupported),
      _ if c.is_ascii() => {
        self.i += 1;
        Ok(Req::byte(c, ignore_case))
      }
      _ => Ok(self.non_ascii(ignore_case)),
    }
  }

  /// A non-ASCII literal character: its first byte, unless case folding could change it
  fn non_ascii(&mut self, ignore_case: bool) -> Req {
    let c = self.peek().unwrap_or(0);
    let len = match c {
      0xC0..=0xDF => 2,
      0xE0..=0xEF => 3,
      0xF0..=0xF7 => 4,
      _ => 1,
    };
    self.i += len;
    if ignore_case || len == 1 {
      Req::Any
    } else {
      let mut set = [false; 256];
      set[c as usize] = true;
      Req::Set(set, false)
    }
  }

  fn skip_while(&mut self, max: usize, f: impl Fn(u8) -> bool) {
    let mut n = 0;
    while n < max && self.peek().is_some_and(&f) {
      self.i += 1;
      n += 1;
    }
  }

  fn skip_to(&mut self, close: u8) -> R<()> {
    let end = self.p[self.i..].iter().position(|&b| b == close).ok_or(Unsupported)?;
    self.i += end + 1;
    Ok(())
  }

  fn group(&mut self, ignore_case: bool) -> R<Req> {
    self.i += 1;
    let (req, consumes) = if self.peek() == Some(b'?') {
      let kind = self.peek_at(1).ok_or(Unsupported)?;
      match kind {
        b':' | b'>' => {
          self.i += 2;
          (self.alternation(ignore_case)?, true)
        }
        // Positive look-ahead: its content follows the current position
        b'=' => {
          self.i += 2;
          (self.alternation(ignore_case)?, true)
        }
        b'!' => {
          self.i += 2;
          self.alternation(ignore_case)?;
          (Req::Any, false)
        }
        b'<' if matches!(self.peek_at(2), Some(b'=' | b'!')) => {
          // Look-behind content lies before the position
          self.i += 3;
          self.alternation(ignore_case)?;
          (Req::Any, false)
        }
        b'<' | b'\'' => {
          let close = if kind == b'<' { b'>' } else { b'\'' };
          self.i += 2;
          self.skip_to(close)?;
          (self.alternation(ignore_case)?, true)
        }
        b'i' | b'm' | b'-' => {
          let (options, end) = self.options(self.i + 1, ignore_case)?;
          if self.p[end] != b':' {
            return Err(Unsupported);
          }
          self.i = end + 1;
          (self.alternation(options)?, true)
        }
        b'#' => {
          self.skip_to(b')')?;
          return Ok(Req::Any);
        }
        _ => return Err(Unsupported),
      }
    } else {
      (self.alternation(ignore_case)?, true)
    };
    if self.peek() != Some(b')') {
      return Err(Unsupported);
    }
    self.i += 1;
    Ok(if consumes { req } else { Req::Any })
  }

  /// A character class of a few ASCII characters, otherwise nothing required
  fn class(&mut self, ignore_case: bool) -> R<Req> {
    self.i += 1;
    let mut set = [false; 256];
    let mut ascii_only = false;
    let mut simple = true;
    if self.peek() == Some(b'^') {
      simple = false;
      self.i += 1;
    }
    let mut first = true;
    let mut depth = 1;
    let mut prev: Option<u8> = None;
    while let Some(c) = self.peek() {
      match c {
        b']' if !first => {
          depth -= 1;
          self.i += 1;
          if depth == 0 {
            break;
          }
          continue;
        }
        b'[' => {
          // Nested class, POSIX bracket or set operation
          simple = false;
          depth += 1;
          self.i += 1;
          if self.peek() == Some(b'^') {
            self.i += 1;
          }
          if self.peek() == Some(b']') {
            self.i += 1;
          }
          first = false;
          continue;
        }
        b'\\' => {
          let next = self.peek_at(1).ok_or(Unsupported)?;
          self.i += 2;
          if next.is_ascii_punctuation() {
            set[next as usize] = true;
            prev = Some(next);
          } else {
            match next {
              b'n' => set[b'\n' as usize] = true,
              b't' => set[b'\t' as usize] = true,
              _ => simple = false,
            }
            prev = None;
            if matches!(next, b'p' | b'P' | b'x' | b'u' | b'o') && self.peek() == Some(b'{') {
              self.skip_to(b'}')?;
            }
          }
        }
        b'&' if self.peek_at(1) == Some(b'&') => {
          simple = false;
          self.i += 2;
        }
        b'-' if prev.is_some() && self.peek_at(1).is_some_and(|b| b != b']') => {
          let low = prev.unwrap();
          let high = self.peek_at(1).unwrap();
          if high == b'\\' || high == b'[' || !high.is_ascii() || high < low {
            simple = false;
            self.i += 1;
          } else {
            for b in low..=high {
              set[b as usize] = true;
            }
            self.i += 2;
          }
          prev = None;
        }
        _ if c.is_ascii() => {
          set[c as usize] = true;
          prev = Some(c);
          self.i += 1;
        }
        _ => {
          simple = false;
          prev = None;
          self.i += 1;
        }
      }
      first = false;
    }
    if depth != 0 {
      return Err(Unsupported);
    }
    if !simple {
      return Ok(Req::Any);
    }
    if ignore_case {
      for b in b'A'..=b'Z' {
        let l = b.to_ascii_lowercase();
        if set[b as usize] || set[l as usize] {
          set[b as usize] = true;
          set[l as usize] = true;
          ascii_only = true;
        }
      }
    }
    let req = Req::Set(set, ascii_only);
    Ok(if req.size() == 0 || req.size() > MAX_SET {
      Req::Any
    } else {
      req
    })
  }
}

/// Bytes every match of `pattern` needs at or after the search position, if any
pub fn required_bytes(pattern: &[u8]) -> Option<Required> {
  // Extended mode, conditionals, absent groups, callouts and calls aren't analyzed
  if pattern.windows(2).any(|w| w == b"(*")
    || pattern
      .windows(3)
      .any(|w| matches!(w, b"(?x" | b"(?(" | b"(?~" | b"(?{"))
  {
    return None;
  }
  let mut parser = Parser { p: pattern, i: 0 };
  let req = parser.alternation(false).ok()?;
  if parser.i != pattern.len() {
    return None;
  }
  match req {
    Req::Any => None,
    Req::Set(set, ascii_only) => Some(Required {
      bytes: (0..=255u8).filter(|&b| set[b as usize]).collect(),
      ascii_only,
    }),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn req(p: &str) -> Option<String> {
    required_bytes(p.as_bytes()).map(|r| format!("{r:?}"))
  }

  #[test]
  fn requirements() {
    assert_eq!(req(r"\s*(/)"), Some(r#""/""#.into()));
    assert_eq!(
      req(r"(?<!\+\+|--|})(?<=[!(+,:=?\[]|^return)\s*(/)(?![*/])"),
      Some(r#""/""#.into())
    );
    assert_eq!(
      req(r"([$_[:alpha:]][$_[:alnum:]]*)(!)?(?=\s*(=\s*(async)))"),
      Some(r#""=""#.into())
    );
    assert_eq!(req(r"a|b"), Some(r#""ab""#.into()));
    assert_eq!(req(r"a|\s"), None);
    assert_eq!(req(r"x?y"), Some(r#""y""#.into()));
    assert_eq!(req(r"x{0,2}"), None);
    assert_eq!(req(r"x{2}"), Some(r#""x""#.into()));
    assert_eq!(req(r"x{,2}"), None);
    assert_eq!(req(r"(?i)if"), Some(r#""Ii" (ascii)"#.into()));
    assert_eq!(req(r"(?i:\{)"), Some(r#""{""#.into()));
    assert_eq!(req(r"[<>]"), Some(r#""<>""#.into()));
    assert_eq!(req(r"[^<>]"), None);
    assert_eq!(req(r"[a-z]"), None);
    assert_eq!(req(r"(?!x)y"), Some(r#""y""#.into()));
    assert_eq!(req(r"(?<=x)"), None);
    assert_eq!(req(r"\d+\.\d+"), Some(r#"".""#.into()));
    assert_eq!(req(r"\p{L}+|x"), None);
    assert_eq!(req(r"(?x) a # b"), None);
    assert_eq!(req(r"a(?i)b|c"), None);
    assert_eq!(req(r"\k<name>x"), Some(r#""x""#.into()));
    assert_eq!(req(r"\x{41}"), None);
    assert_eq!(req(r"\x41"), None);
    assert_eq!(req(r"\x41b"), Some(r#""b""#.into()));
    assert_eq!(req(r"\101"), None);
    assert_eq!(req(r"\1x"), Some(r#""x""#.into()));
    assert_eq!(req(r"\u0041"), None);
    assert_eq!(req(r"\cA"), None);
    assert_eq!(req(r"\C-A"), None);
    // `\G` where it isn't allowed, as vscode-textmate rewrites it
    assert_eq!(
      required_bytes("\\\u{FFFF}x".as_bytes()).map(|r| r.bytes),
      Some(vec![0xEF])
    );
    assert_eq!(req(r"\w+(?=\()"), Some(r#""(""#.into()));
  }

  #[test]
  fn byte_index() {
    let r = required_bytes(b"/").unwrap();
    let index = ByteIndex::new(b"a / b");
    assert!(r.may_match(&index, 0));
    assert!(r.may_match(&index, 2));
    assert!(!r.may_match(&index, 3));
  }
}
