//! A superset of an Oniguruma pattern for regex-automata, valid on ASCII text.
//!
//! A DFA finds in one linear pass the leftmost position where the superset can match.
//! The pattern itself can't match before it, so Oniguruma, a backtracking matcher, only
//! has to search from there, or not at all when the superset doesn't match.
//!
//! The superset drops what it can't express (look-behinds, negative look-arounds,
//! anchors) and widens what it can't express exactly (back references match any text).
//! A positive look-ahead that ends the pattern becomes part of the match, which keeps
//! patterns like `\w+(?=\s*=)` selective. Character classes are computed exactly over
//! ASCII, which is why the superset only holds on ASCII text.

use std::fmt::Write;

#[derive(Debug)]
pub struct Unsupported;

type R<T> = Result<T, Unsupported>;

type Set = [bool; 128];

#[derive(Clone, Debug)]
enum Node {
  /// Matches nothing (on ASCII text)
  Never,
  /// Matches the empty string
  Empty,
  Byte(u8),
  Class(Set),
  /// Any single character
  Any,
  /// Any text, including none
  AnyString,
  Concat(Vec<Node>),
  Alt(Vec<Node>),
  Repeat(Box<Node>, u32, Option<u32>),
  LookAhead(Box<Node>),
  /// A positive look-behind; dropped unless it leads the pattern
  LookBehind(Box<Node>),
  /// An assertion with the same meaning on ASCII text, in regex-syntax
  Assert(&'static str),
}

/// Counted repetitions larger than this are widened, to keep automata small
const MAX_COUNT: u32 = 16;

fn set_of(f: impl Fn(u8) -> bool) -> Set {
  let mut s = [false; 128];
  for (b, v) in s.iter_mut().enumerate() {
    *v = f(b as u8);
  }
  s
}

fn word(b: u8) -> bool {
  b.is_ascii_alphanumeric() || b == b'_'
}

fn space(b: u8) -> bool {
  matches!(b, b'\t'..=b'\r' | b' ')
}

/// Close a set under ASCII case
fn fold(mut s: Set) -> Set {
  for b in b'A'..=b'Z' {
    let l = b.to_ascii_lowercase();
    let either = s[b as usize] || s[l as usize];
    s[b as usize] = either;
    s[l as usize] = either;
  }
  s
}

fn literal(b: u8, ignore_case: bool) -> Node {
  if ignore_case && b.is_ascii_alphabetic() {
    let mut s = [false; 128];
    s[b.to_ascii_lowercase() as usize] = true;
    s[b.to_ascii_uppercase() as usize] = true;
    Node::Class(s)
  } else {
    Node::Byte(b)
  }
}

/// A literal character that isn't ASCII
fn non_ascii(ignore_case: bool) -> Node {
  // Case folding can map it to ASCII characters (`K` to `k`, `ﬀ` to `ff`)
  if ignore_case {
    Node::AnyString
  } else {
    Node::Never
  }
}

fn char_node(cp: u32, ignore_case: bool) -> Node {
  if cp < 128 {
    literal(cp as u8, ignore_case)
  } else {
    non_ascii(ignore_case)
  }
}

struct Parser<'a> {
  p: &'a [u8],
  i: usize,
}

impl Parser<'_> {
  fn peek(&self) -> Option<u8> {
    self.p.get(self.i).copied()
  }

  fn peek_at(&self, offset: usize) -> Option<u8> {
    self.p.get(self.i + offset).copied()
  }

  fn eat(&mut self, b: u8) -> bool {
    if self.peek() == Some(b) {
      self.i += 1;
      true
    } else {
      false
    }
  }

  fn skip_to(&mut self, close: u8) -> R<()> {
    let end = self.p[self.i..].iter().position(|&b| b == close).ok_or(Unsupported)?;
    self.i += end + 1;
    Ok(())
  }

  fn digits(&mut self, radix: u32, max: usize) -> Option<u32> {
    let start = self.i;
    while self.i - start < max && self.peek().is_some_and(|b| (b as char).is_digit(radix)) {
      self.i += 1;
    }
    std::str::from_utf8(&self.p[start..self.i])
      .ok()
      .and_then(|s| u32::from_str_radix(s, radix).ok())
  }

  /// Skip one UTF-8 encoded character
  fn skip_char(&mut self) {
    let len = match self.peek().unwrap_or(0) {
      0xC0..=0xDF => 2,
      0xE0..=0xEF => 3,
      0xF0..=0xF7 => 4,
      _ => 1,
    };
    self.i = (self.i + len).min(self.p.len());
  }

  /// Parse `imx-imx` option letters from `at`: ignore-case and the index of `:` or `)`
  fn options(&self, mut at: usize, mut ignore_case: bool) -> R<(bool, usize)> {
    let mut on = true;
    while let Some(&c) = self.p.get(at) {
      match c {
        b'i' => ignore_case = on,
        b'm' => {}
        b'x' if !on => {}
        b'-' => on = false,
        b':' | b')' => return Ok((ignore_case, at)),
        _ => return Err(Unsupported),
      }
      at += 1;
    }
    Err(Unsupported)
  }

  fn alternation(&mut self, ignore_case: bool) -> R<Node> {
    let mut branches = vec![self.sequence(ignore_case)?];
    while self.eat(b'|') {
      branches.push(self.sequence(ignore_case)?);
    }
    Ok(if branches.len() == 1 {
      branches.pop().unwrap()
    } else {
      Node::Alt(branches)
    })
  }

  fn sequence(&mut self, ignore_case: bool) -> R<Node> {
    let mut items = Vec::new();
    while let Some(c) = self.peek() {
      if c == b'|' || c == b')' {
        break;
      }
      if c == b'(' && self.peek_at(1) == Some(b'?') && matches!(self.peek_at(2), Some(b'i' | b'm' | b'x' | b'-')) {
        let (options, end) = self.options(self.i + 2, ignore_case)?;
        if self.p[end] == b')' {
          // Oniguruma nests the rest of the group, alternatives included, under the options
          self.i = end + 1;
          items.push(self.alternation(options)?);
          break;
        }
      }
      let atom = self.atom(ignore_case)?;
      let atom = self.quantifiers(atom)?;
      items.push(atom);
    }
    Ok(match items.len() {
      0 => Node::Empty,
      1 => items.pop().unwrap(),
      _ => Node::Concat(items),
    })
  }

  fn quantifiers(&mut self, mut atom: Node) -> R<Node> {
    loop {
      let (min, max) = match self.peek() {
        Some(b'*') => {
          self.i += 1;
          (0, None)
        }
        Some(b'+') => {
          self.i += 1;
          (1, None)
        }
        Some(b'?') => {
          self.i += 1;
          (0, Some(1))
        }
        Some(b'{') => match self.interval() {
          Some((min, max, end)) => {
            self.i = end;
            (min, max)
          }
          None => return Ok(atom),
        },
        _ => return Ok(atom),
      };
      // Lazy and possessive forms match the same strings
      if matches!(self.peek(), Some(b'?' | b'+')) {
        self.i += 1;
      }
      let min = min.min(MAX_COUNT);
      let max = max.filter(|&m| m <= MAX_COUNT);
      atom = Node::Repeat(Box::new(atom), min, max);
    }
  }

  /// `{n}`, `{n,}`, `{,m}` or `{n,m}`: (min, max, index after)
  fn interval(&self) -> Option<(u32, Option<u32>, usize)> {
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
    let (high, comma) = if self.p.get(j) == Some(&b',') {
      j += 1;
      (digits(&mut j), true)
    } else {
      (low, false)
    };
    if self.p.get(j) != Some(&b'}') || (low.is_none() && high.is_none()) {
      return None;
    }
    let (mut low, mut max) = (low.unwrap_or(0), if comma { high } else { low });
    // Oniguruma reads `{n,m}` with n > m as a possessive `{m,n}`
    if let Some(m) = max.filter(|&m| m < low) {
      (low, max) = (m, Some(low));
    }
    Some((low, max, j + 1))
  }

  fn atom(&mut self, ignore_case: bool) -> R<Node> {
    let c = self.peek().ok_or(Unsupported)?;
    match c {
      b'\\' => self.escape(ignore_case),
      b'[' => {
        let (set, _) = self.class(ignore_case)?;
        Ok(Node::Class(set))
      }
      b'(' => self.group(ignore_case),
      b'.' => {
        self.i += 1;
        Ok(Node::Any)
      }
      b'^' => {
        self.i += 1;
        Ok(Node::Assert(r"(?m:^)"))
      }
      b'$' => {
        self.i += 1;
        Ok(Node::Assert(r"(?m:$)"))
      }
      b'*' | b'+' | b'?' => Err(Unsupported),
      _ if c.is_ascii() => {
        self.i += 1;
        Ok(literal(c, ignore_case))
      }
      _ => {
        self.skip_char();
        Ok(non_ascii(ignore_case))
      }
    }
  }

  /// An escape outside a class (`\` at the current position)
  fn escape(&mut self, ignore_case: bool) -> R<Node> {
    let next = self.peek_at(1).ok_or(Unsupported)?;
    self.i += 2;
    Ok(match next {
      b'w' => Node::Class(set_of(word)),
      b'W' => Node::Class(set_of(|b| !word(b))),
      b'd' => Node::Class(set_of(|b| b.is_ascii_digit())),
      b'D' => Node::Class(set_of(|b| !b.is_ascii_digit())),
      b's' => Node::Class(set_of(space)),
      b'S' => Node::Class(set_of(|b| !space(b))),
      b'h' => Node::Class(set_of(|b| b.is_ascii_hexdigit())),
      b'H' => Node::Class(set_of(|b| !b.is_ascii_hexdigit())),
      // Word boundaries agree with Oniguruma's Unicode ones between ASCII characters
      b'b' => Node::Assert(r"\b"),
      b'B' => Node::Assert(r"\B"),
      b'A' => Node::Assert(r"\A"),
      b'z' => Node::Assert(r"\z"),
      b'Z' => Node::Assert(r"(?m:$)"),
      b'G' | b'K' | b'y' | b'Y' => Node::Empty,
      b'n' => Node::Byte(b'\n'),
      b't' => Node::Byte(b'\t'),
      b'r' => Node::Byte(b'\r'),
      b'f' => Node::Byte(0x0C),
      b'v' => Node::Byte(0x0B),
      b'a' => Node::Byte(0x07),
      b'e' => Node::Byte(0x1B),
      b'x' => {
        let cp = if self.eat(b'{') {
          let cp = self.digits(16, 8).ok_or(Unsupported)?;
          if !self.eat(b'}') {
            return Err(Unsupported);
          }
          cp
        } else {
          self.digits(16, 2).ok_or(Unsupported)?
        };
        char_node(cp, ignore_case)
      }
      b'u' => char_node(self.digits(16, 4).ok_or(Unsupported)?, ignore_case),
      b'o' if self.peek() == Some(b'{') => {
        self.i += 1;
        let cp = self.digits(8, 11).ok_or(Unsupported)?;
        if !self.eat(b'}') {
          return Err(Unsupported);
        }
        char_node(cp, ignore_case)
      }
      b'0' => char_node(self.digits(8, 2).unwrap_or(0), ignore_case),
      // Back references (or octal codes): any text
      b'1'..=b'9' => {
        self.digits(10, usize::MAX);
        Node::AnyString
      }
      b'k' | b'g' => {
        match self.peek() {
          Some(b'<') => self.skip_to(b'>')?,
          Some(b'\'') => {
            self.i += 1;
            self.skip_to(b'\'')?
          }
          _ => return Err(Unsupported),
        }
        Node::AnyString
      }
      b'p' | b'P' => {
        if !self.eat(b'{') {
          return Err(Unsupported);
        }
        self.skip_to(b'}')?;
        Node::Any
      }
      b'c' => {
        self.skip_char();
        Node::Any
      }
      b'C' | b'M' => {
        if !self.eat(b'-') {
          return Err(Unsupported);
        }
        self.skip_char();
        Node::Any
      }
      b'N' => Node::Class(set_of(|b| b != b'\n')),
      b'O' => Node::Any,
      _ if next.is_ascii_punctuation() => literal(next, ignore_case),
      _ if !next.is_ascii() => {
        self.i -= 1;
        self.skip_char();
        non_ascii(ignore_case)
      }
      // `\R`, `\X` and escapes this module doesn't know: anything, zero-width included
      _ => Node::AnyString,
    })
  }

  fn group(&mut self, ignore_case: bool) -> R<Node> {
    self.i += 1;
    let node = if self.eat(b'?') {
      let kind = self.peek().ok_or(Unsupported)?;
      match kind {
        b':' | b'>' => {
          self.i += 1;
          self.alternation(ignore_case)?
        }
        b'=' => {
          self.i += 1;
          Node::LookAhead(Box::new(self.alternation(ignore_case)?))
        }
        b'!' => {
          self.i += 1;
          self.alternation(ignore_case)?;
          Node::Empty
        }
        b'<' if self.peek_at(1) == Some(b'=') => {
          self.i += 2;
          Node::LookBehind(Box::new(self.alternation(ignore_case)?))
        }
        b'<' if self.peek_at(1) == Some(b'!') => {
          self.i += 2;
          self.alternation(ignore_case)?;
          Node::Empty
        }
        b'<' | b'\'' => {
          self.i += 1;
          self.skip_to(if kind == b'<' { b'>' } else { b'\'' })?;
          self.alternation(ignore_case)?
        }
        b'#' => {
          self.skip_to(b')')?;
          return Ok(Node::Empty);
        }
        b'(' => {
          // Conditional: the condition, then yes|no branches
          self.skip_to(b')')?;
          self.alternation(ignore_case)?;
          Node::AnyString
        }
        b'~' => {
          self.i += 1;
          self.alternation(ignore_case)?;
          Node::AnyString
        }
        b'i' | b'm' | b'x' | b'-' => {
          let (options, end) = self.options(self.i, ignore_case)?;
          if self.p[end] != b':' {
            return Err(Unsupported);
          }
          self.i = end + 1;
          self.alternation(options)?
        }
        _ => return Err(Unsupported),
      }
    } else {
      if self.peek() == Some(b'*') {
        // Callouts
        return Err(Unsupported);
      }
      self.alternation(ignore_case)?
    };
    if !self.eat(b')') {
      return Err(Unsupported);
    }
    Ok(node)
  }

  /// A character class at the current position: its ASCII members, and whether that's exact
  fn class(&mut self, ignore_case: bool) -> R<(Set, bool)> {
    self.i += 1;
    let negated = self.eat(b'^');
    let mut set = [false; 128];
    let mut exact = true;
    let mut first = true;
    // Members on the left of `&&`, intersected with what follows
    let mut intersect: Option<(Set, bool)> = None;
    let mut prev: Option<u32> = None;
    loop {
      let c = self.peek().ok_or(Unsupported)?;
      match c {
        b']' if !first => {
          self.i += 1;
          break;
        }
        b'&' if self.peek_at(1) == Some(b'&') => {
          self.i += 2;
          let left = (set, exact);
          intersect = Some(match intersect {
            None => left,
            Some((s, e)) => (and(s, left.0), e && left.1),
          });
          set = [false; 128];
          exact = true;
          prev = None;
        }
        b'[' if self.peek_at(1) == Some(b':') => {
          let (s, e) = self.posix()?;
          union(&mut set, &s);
          exact &= e;
          prev = None;
        }
        b'[' => {
          let (s, e) = self.class(ignore_case)?;
          union(&mut set, &s);
          exact &= e;
          prev = None;
        }
        b'-' if prev.is_some() && self.peek_at(1).is_some_and(|b| b != b']') => {
          self.i += 1;
          let low = prev.unwrap();
          let high = match self.class_char()? {
            ClassItem::Char(h) => h,
            _ => return Err(Unsupported),
          };
          if high < low {
            return Err(Unsupported);
          }
          for cp in low..=high.min(127) {
            set[cp as usize] = true;
          }
          if high >= 128 && ignore_case {
            exact = false;
          }
          prev = None;
        }
        _ => match self.class_char()? {
          ClassItem::Char(cp) => {
            if cp < 128 {
              set[cp as usize] = true;
            } else if ignore_case {
              exact = false;
            }
            prev = Some(cp);
          }
          ClassItem::Set(s, e) => {
            union(&mut set, &s);
            exact &= e;
            prev = None;
          }
        },
      }
      first = false;
    }
    if let Some((s, e)) = intersect {
      set = and(s, set);
      exact &= e;
    }
    if !exact {
      // Unknown members (properties, folded non-ASCII characters): any ASCII character may match
      return Ok((set_of(|_| true), false));
    }
    if ignore_case {
      set = fold(set);
    }
    if negated {
      for v in set.iter_mut() {
        *v = !*v;
      }
    }
    Ok((set, true))
  }

  /// `[:name:]` or `[:^name:]`
  fn posix(&mut self) -> R<(Set, bool)> {
    self.i += 2;
    let negated = self.eat(b'^');
    let start = self.i;
    while self.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
      self.i += 1;
    }
    let name = std::str::from_utf8(&self.p[start..self.i])
      .map_err(|_| Unsupported)?
      .to_string();
    if !(self.eat(b':') && self.eat(b']')) {
      return Err(Unsupported);
    }
    let (set, exact) = match name.as_str() {
      "alpha" => (set_of(|b| b.is_ascii_alphabetic()), true),
      "alnum" => (set_of(|b| b.is_ascii_alphanumeric()), true),
      "digit" => (set_of(|b| b.is_ascii_digit()), true),
      "xdigit" => (set_of(|b| b.is_ascii_hexdigit()), true),
      "upper" => (set_of(|b| b.is_ascii_uppercase()), true),
      "lower" => (set_of(|b| b.is_ascii_lowercase()), true),
      "space" => (set_of(space), true),
      "blank" => (set_of(|b| b == b' ' || b == b'\t'), true),
      "cntrl" => (set_of(|b| b < 0x20 || b == 0x7F), true),
      "graph" => (set_of(|b| (0x21..0x7F).contains(&b)), true),
      "print" => (set_of(|b| (0x20..0x7F).contains(&b)), true),
      "word" => (set_of(word), true),
      "ascii" => (set_of(|_| true), true),
      // Which ASCII symbols count as punctuation varies between versions
      "punct" => (set_of(|b| b.is_ascii_punctuation()), false),
      _ => return Err(Unsupported),
    };
    if !exact {
      return Ok((set_of(|_| true), false));
    }
    Ok((if negated { set_of(|b| !set[b as usize]) } else { set }, true))
  }

  /// One member of a class: a character or an escape for a set
  fn class_char(&mut self) -> R<ClassItem> {
    let c = self.peek().ok_or(Unsupported)?;
    if c != b'\\' {
      if c.is_ascii() {
        self.i += 1;
        return Ok(ClassItem::Char(c as u32));
      }
      let start = self.i;
      self.skip_char();
      let ch = std::str::from_utf8(&self.p[start..self.i])
        .ok()
        .and_then(|s| s.chars().next())
        .ok_or(Unsupported)?;
      return Ok(ClassItem::Char(ch as u32));
    }
    let next = self.peek_at(1).ok_or(Unsupported)?;
    self.i += 2;
    let set = |f: fn(u8) -> bool| Ok(ClassItem::Set(set_of(f), true));
    match next {
      b'w' => set(word),
      b'W' => set(|b| !word(b)),
      b'd' => set(|b| b.is_ascii_digit()),
      b'D' => set(|b| !b.is_ascii_digit()),
      b's' => set(space),
      b'S' => set(|b| !space(b)),
      b'h' => set(|b| b.is_ascii_hexdigit()),
      b'H' => set(|b| !b.is_ascii_hexdigit()),
      b'p' | b'P' => {
        if !self.eat(b'{') {
          return Err(Unsupported);
        }
        self.skip_to(b'}')?;
        Ok(ClassItem::Set(set_of(|_| true), false))
      }
      b'n' => Ok(ClassItem::Char(b'\n' as u32)),
      b't' => Ok(ClassItem::Char(b'\t' as u32)),
      b'r' => Ok(ClassItem::Char(b'\r' as u32)),
      b'f' => Ok(ClassItem::Char(0x0C)),
      b'v' => Ok(ClassItem::Char(0x0B)),
      b'a' => Ok(ClassItem::Char(0x07)),
      b'e' => Ok(ClassItem::Char(0x1B)),
      b'b' => Ok(ClassItem::Char(0x08)),
      b'x' => {
        let cp = if self.eat(b'{') {
          let cp = self.digits(16, 8).ok_or(Unsupported)?;
          if !self.eat(b'}') {
            return Err(Unsupported);
          }
          cp
        } else {
          self.digits(16, 2).ok_or(Unsupported)?
        };
        Ok(ClassItem::Char(cp))
      }
      b'u' => Ok(ClassItem::Char(self.digits(16, 4).ok_or(Unsupported)?)),
      b'0'..=b'7' => {
        self.i -= 1;
        Ok(ClassItem::Char(self.digits(8, 3).ok_or(Unsupported)?))
      }
      _ if next.is_ascii_punctuation() => Ok(ClassItem::Char(next as u32)),
      _ if !next.is_ascii() => {
        self.i -= 1;
        let start = self.i;
        self.skip_char();
        let ch = std::str::from_utf8(&self.p[start..self.i])
          .ok()
          .and_then(|s| s.chars().next())
          .ok_or(Unsupported)?;
        Ok(ClassItem::Char(ch as u32))
      }
      _ => Err(Unsupported),
    }
  }
}

enum ClassItem {
  Char(u32),
  Set(Set, bool),
}

fn union(a: &mut Set, b: &Set) {
  for i in 0..128 {
    a[i] |= b[i];
  }
}

fn and(mut a: Set, b: Set) -> Set {
  for i in 0..128 {
    a[i] &= b[i];
  }
  a
}

/// Write `node` as regex-syntax (byte-oriented). At the end of the pattern, a
/// look-ahead can become part of the match: nothing has to match after it.
fn emit(node: &Node, at_end: bool, out: &mut String) {
  match node {
    Node::Never => out.push_str(r"[^\x00-\xFF]"),
    Node::Empty => {}
    Node::Byte(b) if b.is_ascii_alphanumeric() => out.push(*b as char),
    Node::Byte(b) => {
      let _ = write!(out, r"\x{b:02X}");
    }
    Node::Class(set) => {
      if !set.iter().any(|&b| b) {
        out.push_str(r"[^\x00-\xFF]");
        return;
      }
      let byte = |b: usize, out: &mut String| {
        if (b as u8).is_ascii_alphanumeric() {
          out.push(b as u8 as char);
        } else {
          let _ = write!(out, r"\x{b:02X}");
        }
      };
      out.push('[');
      let mut b = 0;
      while b < 128 {
        if set[b] {
          let start = b;
          while b + 1 < 128 && set[b + 1] {
            b += 1;
          }
          byte(start, out);
          if b > start {
            out.push('-');
            byte(b, out);
          }
        }
        b += 1;
      }
      out.push(']');
    }
    Node::Any => out.push_str(r"(?s:.)"),
    Node::AnyString => out.push_str(r"(?s:.*)"),
    Node::Assert(a) => out.push_str(a),
    Node::LookBehind(_) => {}
    Node::Concat(items) => {
      // Only the last item (ignoring dropped look-behinds) can extend into a look-ahead
      let designated = if at_end {
        items
          .iter()
          .rposition(|n| !matches!(n, Node::Empty | Node::LookBehind(_)))
      } else {
        None
      };
      for (i, item) in items.iter().enumerate() {
        emit(item, designated == Some(i), out);
      }
    }
    Node::Alt(branches) => {
      out.push_str("(?:");
      for (i, b) in branches.iter().enumerate() {
        if i > 0 {
          out.push('|');
        }
        emit(b, at_end, out);
      }
      out.push(')');
    }
    Node::Repeat(inner, min, max) => {
      out.push_str("(?:");
      emit(inner, at_end && *max == Some(1), out);
      out.push(')');
      match max {
        Some(m) => {
          let _ = write!(out, "{{{min},{m}}}");
        }
        None => {
          let _ = write!(out, "{{{min},}}");
        }
      }
    }
    Node::LookAhead(inner) => {
      if at_end {
        out.push_str("(?:");
        emit(inner, true, out);
        out.push(')');
      }
    }
  }
}

/// Longest text `node` can match, if bounded
fn max_len(node: &Node) -> Option<usize> {
  match node {
    Node::Never | Node::Empty | Node::Assert(_) | Node::LookAhead(_) | Node::LookBehind(_) => Some(0),
    Node::Byte(_) | Node::Class(_) | Node::Any => Some(1),
    Node::AnyString => None,
    Node::Concat(items) => items.iter().try_fold(0, |n, i| Some(n + max_len(i)?)),
    Node::Alt(branches) => branches.iter().try_fold(0, |n, b| Some(n.max(max_len(b)?))),
    Node::Repeat(inner, _, max) => Some(max_len(inner)? * (*max)? as usize),
  }
}

/// Look-behinds longer than this aren't made part of the match
const MAX_LOOK_BEHIND: usize = 64;

/// A superset of a pattern, for regex-automata matching bytes
pub struct Superset {
  pub pattern: String,
  /// The pattern starts with this many bytes of what precedes the original match: search
  /// from that much before the position, and nothing matches before where it matches
  pub look_behind: usize,
}

/// The superset of `pattern`; `None` when the pattern uses something this module doesn't handle.
/// With `consume_look_behind`, a leading look-behind can become part of the match.
pub fn superset(pattern: &[u8], consume_look_behind: bool) -> Option<Superset> {
  let mut parser = Parser { p: pattern, i: 0 };
  let mut node = parser.alternation(false).ok()?;
  if parser.i != pattern.len() {
    return None;
  }
  // A look-behind among the leading assertions becomes the start of the match
  let mut look_behind = 0;
  if let (true, Node::Concat(items)) = (consume_look_behind, &mut node) {
    let leading = items
      .iter()
      .take_while(|n| {
        matches!(
          n,
          Node::Empty | Node::Assert(_) | Node::LookAhead(_) | Node::LookBehind(_)
        )
      })
      .count();
    let found = items[..leading].iter().position(|n| match n {
      Node::LookBehind(inner) => max_len(inner).is_some_and(|l| l <= MAX_LOOK_BEHIND),
      _ => false,
    });
    if let Some(j) = found {
      if let Node::LookBehind(inner) = items.remove(j) {
        look_behind = max_len(&inner).unwrap();
        items.insert(0, *inner);
      }
    }
  }
  let mut out = String::from("(?s-u)");
  emit(&node, true, &mut out);
  Some(Superset {
    pattern: out,
    look_behind,
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  fn s(p: &str) -> String {
    let s = superset(p.as_bytes(), true).unwrap();
    let pattern = s.pattern.trim_start_matches("(?s-u)").to_string();
    if s.look_behind > 0 {
      format!("{pattern} <{}", s.look_behind)
    } else {
      pattern
    }
  }

  #[test]
  fn translates() {
    let cases = [
      (r"ab", r"ab"),
      (r"(?i)a", r"[Aa]"),
      (r"\s*(/)", r"(?:[\x09-\x0D\x20]){0,}\x2F"),
      (r"(?<=x)y(?!z)", r"xy <1"),
      (r"a(?<=x)y", r"ay"),
      (
        r"(?<!a)(?<=^|[;{]\s)\bx$",
        r"(?:(?m:^)|[\x3B\x7B][\x09-\x0D\x20])\bx(?m:$) <2",
      ),
      (r"(?<=a+)x", r"x"),
      (
        r"\w+(?=\s*=)",
        r"(?:[0-9A-Z\x5Fa-z]){1,}(?:(?:[\x09-\x0D\x20]){0,}\x3D)",
      ),
      (r"a(?=b)c", r"ac"),
      (r"(a(?=b))c", r"ac"),
      (r"a(?=b)(?=c)", r"a(?:c)"),
      (r"a(?=b)\b", r"a\b"),
      (r"a(?=b)\G", r"a(?:b)"),
      (r"(\w)\1", r"[0-9A-Z\x5Fa-z](?s:.*)"),
      (r"[^a-z]", r"[\x00-\x60\x7B-\x7F]"),
      (r"(?i)[^a-z]", r"[\x00-\x40\x5B-\x60\x7B-\x7F]"),
      (r"[^\p{L}]", r"[\x00-\x7F]"),
      (r"[a-z&&[^aeiou]]", r"[b-df-hj-np-tv-z]"),
      (r"[[:alpha:]$_]", r"[\x24A-Z\x5Fa-z]"),
      (r"x{2,300}", r"(?:x){2,}"),
      (r"x{1,0}", r"(?:x){0,1}"),
      (r"é", r"[^\x00-\xFF]"),
      (r"(?i)é", r"(?s:.*)"),
      // Oniguruma nests everything after `(?i)` under it, later branches included
      (r"a(?i)b|c", r"a(?:[Bb]|[Cc])"),
      (r"(?:a(?=x)|b)?", r"(?:(?:a(?:x)|b)){0,1}"),
      (r"\x41\u0042\101", r"AB(?s:.*)"),
    ];
    for (pattern, expected) in cases {
      assert_eq!(s(pattern), expected, "{pattern}");
    }
    assert!(superset(br"(?x) a", true).is_none());
    assert!(superset(br"(*FAIL)", true).is_none());
    assert_eq!(superset(br"(?<=x)y", false).unwrap().pattern, r"(?s-u)y");
  }

  #[test]
  fn builds() {
    for p in [
      r"\s*(/)",
      r"(?i)(?<![-\w])(?:accent-color|all)(?![-\w])",
      r"[^\x00-\x{10FFFF}]",
    ] {
      let pattern = superset(p.as_bytes(), true).unwrap().pattern;
      let re = regex_automata::meta::Regex::builder()
        .syntax(regex_automata::util::syntax::Config::new().unicode(false).utf8(false))
        .build(&pattern);
      assert!(re.is_ok(), "{p}: {pattern}: {re:?}");
    }
  }
}
