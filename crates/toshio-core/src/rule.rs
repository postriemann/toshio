//! Compiled grammar rules (`rule.ts` in vscode-textmate).

use std::rc::Rc;

use rustc_hash::FxHashMap;

use crate::onig::{OnigError, RegexCache, Scanner, UNMATCHED};
use crate::scope::{ScopeId, Scopes};

pub type RuleId = i32;
/// The `end` regex of the rule on top of the stack matched
pub const END_RULE_ID: RuleId = -1;
/// The `while` regex matched
pub const WHILE_RULE_ID: RuleId = -2;

const U_FFFF: &[u8] = "\u{FFFF}".as_bytes();

#[derive(Clone)]
pub struct RegExpSource {
  pub source: Rc<[u8]>,
  pub rule_id: RuleId,
  pub has_anchor: bool,
  pub has_back_references: bool,
  /// `A0_G0`, `A0_G1`, `A1_G0`, `A1_G1`
  anchor_cache: Option<Rc<[Rc<[u8]>; 4]>>,
}

fn has_back_references(source: &[u8]) -> bool {
  source.windows(2).any(|w| w[0] == b'\\' && w[1].is_ascii_digit())
}

impl RegExpSource {
  pub fn new(src: &[u8], rule_id: RuleId) -> RegExpSource {
    let mut out: Option<Vec<u8>> = None;
    let mut last = 0;
    let mut has_anchor = false;
    let mut pos = 0;
    while pos < src.len() {
      if src[pos] == b'\\' && pos + 1 < src.len() {
        let next = src[pos + 1];
        if next == b'z' {
          let o = out.get_or_insert_with(Vec::new);
          o.extend_from_slice(&src[last..pos]);
          o.extend_from_slice(b"$(?!\\n)(?<!\\n)");
          last = pos + 2;
        } else if next == b'A' || next == b'G' {
          has_anchor = true;
        }
        pos += 1;
      }
      pos += 1;
    }
    let source: Rc<[u8]> = match out {
      None => Rc::from(src),
      Some(mut o) => {
        o.extend_from_slice(&src[last..]);
        Rc::from(o)
      }
    };
    let has_back_references = has_back_references(&source);
    let mut r = RegExpSource {
      source,
      rule_id,
      has_anchor,
      has_back_references,
      anchor_cache: None,
    };
    if has_anchor {
      r.anchor_cache = Some(r.build_anchor_cache());
    }
    r
  }

  pub fn set_source(&mut self, source: Rc<[u8]>) {
    if self.source == source {
      return;
    }
    self.source = source;
    if self.has_anchor {
      self.anchor_cache = Some(self.build_anchor_cache());
    }
  }

  fn build_anchor_cache(&self) -> Rc<[Rc<[u8]>; 4]> {
    let src = &self.source;
    let mut r: [Vec<u8>; 4] = Default::default();
    let mut pos = 0;
    while pos < src.len() {
      let ch = src[pos];
      for v in r.iter_mut() {
        v.push(ch);
      }
      if ch == b'\\' && pos + 1 < src.len() {
        let next = src[pos + 1];
        let choose = |allowed: bool, v: &mut Vec<u8>| {
          if allowed {
            v.push(next);
          } else {
            v.extend_from_slice(U_FFFF);
          }
        };
        match next {
          b'A' => {
            choose(false, &mut r[0]);
            choose(false, &mut r[1]);
            choose(true, &mut r[2]);
            choose(true, &mut r[3]);
          }
          b'G' => {
            choose(false, &mut r[0]);
            choose(true, &mut r[1]);
            choose(false, &mut r[2]);
            choose(true, &mut r[3]);
          }
          _ => {
            for v in r.iter_mut() {
              v.push(next);
            }
          }
        }
        pos += 1;
      }
      pos += 1;
    }
    let [a, b, c, d] = r;
    Rc::new([Rc::from(a), Rc::from(b), Rc::from(c), Rc::from(d)])
  }

  pub fn resolve_anchors(&self, allow_a: bool, allow_g: bool) -> Rc<[u8]> {
    match &self.anchor_cache {
      Some(cache) if self.has_anchor => cache[(allow_a as usize) * 2 + allow_g as usize].clone(),
      _ => self.source.clone(),
    }
  }

  /// Replace `\N` back references with the escaped text of capture `N`
  pub fn resolve_back_references(&self, line: &[u8], captures: &[(u32, u32)]) -> Rc<[u8]> {
    let src = &self.source;
    let mut out = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
      if src[i] == b'\\' && i + 1 < src.len() && src[i + 1].is_ascii_digit() {
        let mut j = i + 1;
        while j < src.len() && src[j].is_ascii_digit() {
          j += 1;
        }
        let index: Option<usize> = std::str::from_utf8(&src[i + 1..j]).ok().and_then(|s| s.parse().ok());
        if let Some(&(start, end)) = index.and_then(|n| captures.get(n)) {
          escape_regexp_characters(capture_text(line, start, end), &mut out);
        }
        i = j;
      } else {
        out.push(src[i]);
        i += 1;
      }
    }
    Rc::from(out)
  }
}

pub fn capture_text(line: &[u8], start: u32, end: u32) -> &[u8] {
  if start == UNMATCHED || start >= end {
    return &[];
  }
  &line[start as usize..(end as usize).min(line.len())]
}

/// JavaScript's `\s`
fn is_js_space(c: char) -> bool {
  matches!(
    c,
    '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
      ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
  )
}

/// `escapeRegExpCharacters`: `/[\-\\\{\}\*\+\?\|\^\$\.\,\[\]\(\)\#\s]/g` gets a `\` prefix
pub fn escape_regexp_characters(text: &[u8], out: &mut Vec<u8>) {
  let mut i = 0;
  while i < text.len() {
    let b = text[i];
    if b < 0x80 {
      if b"-\\{}*+?|^$.,[]()#".contains(&b) || is_js_space(b as char) {
        out.push(b'\\');
      }
      out.push(b);
      i += 1;
      continue;
    }
    let len = match b {
      0xC0..=0xDF => 2,
      0xE0..=0xEF => 3,
      0xF0..=0xF7 => 4,
      _ => 1,
    };
    let end = (i + len).min(text.len());
    let ch = std::str::from_utf8(&text[i..end]).ok().and_then(|s| s.chars().next());
    if ch.is_some_and(is_js_space) {
      out.push(b'\\');
    }
    out.extend_from_slice(&text[i..end]);
    i = end;
  }
}

/// A `name` or `contentName`, possibly referencing captures like `$1` or `${1:/downcase}`
pub struct RuleName {
  pub raw: Rc<str>,
  pub capturing: bool,
  /// The space-separated scopes, when not capturing
  pub scopes: Rc<[ScopeId]>,
}

enum CaptureRef {
  Plain(usize),
  Command(usize, bool),
}

/// Find the next `$N` or `${N:/downcase|upcase}` at or after `from`: (start, end, reference)
fn next_capture_ref(s: &[u8], from: usize) -> Option<(usize, usize, Option<CaptureRef>)> {
  let mut i = from;
  while i < s.len() {
    if s[i] == b'$' {
      let digits = s[i + 1..].iter().take_while(|b| b.is_ascii_digit()).count();
      if digits > 0 {
        let n = std::str::from_utf8(&s[i + 1..i + 1 + digits]).unwrap().parse().ok();
        return Some((i, i + 1 + digits, n.map(CaptureRef::Plain)));
      }
      if s.get(i + 1) == Some(&b'{') {
        let d = s[i + 2..].iter().take_while(|b| b.is_ascii_digit()).count();
        if d > 0 {
          let rest = &s[i + 2 + d..];
          for (cmd, upper) in [(&b":/downcase}"[..], false), (&b":/upcase}"[..], true)] {
            if rest.starts_with(cmd) {
              let n = std::str::from_utf8(&s[i + 2..i + 2 + d]).unwrap().parse().ok();
              return Some((i, i + 2 + d + cmd.len(), n.map(|n| CaptureRef::Command(n, upper))));
            }
          }
        }
      }
    }
    i += 1;
  }
  None
}

impl RuleName {
  pub fn new(raw: &str, scopes: &mut Scopes) -> RuleName {
    let capturing = next_capture_ref(raw.as_bytes(), 0).is_some();
    let ids: Rc<[ScopeId]> = if capturing {
      Rc::from(Vec::new())
    } else {
      Rc::from(scopes.intern_path(raw))
    };
    RuleName {
      raw: Rc::from(raw),
      capturing,
      scopes: ids,
    }
  }

  /// `RegexSource.replaceCaptures`
  pub fn resolve(&self, line: &[u8], captures: &[(u32, u32)]) -> String {
    let s = self.raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(s.len());
    let mut pos = 0;
    while let Some((start, end, reference)) = next_capture_ref(s, pos) {
      out.extend_from_slice(&s[pos..start]);
      let (index, command) = match reference {
        Some(CaptureRef::Plain(n)) => (Some(n), None),
        Some(CaptureRef::Command(n, upper)) => (Some(n), Some(upper)),
        None => (None, None),
      };
      match index.and_then(|n| captures.get(n)) {
        Some(&(cs, ce)) => {
          let mut text = capture_text(line, cs, ce);
          while text.first() == Some(&b'.') {
            text = &text[1..];
          }
          let text = String::from_utf8_lossy(text);
          match command {
            Some(false) => out.extend_from_slice(text.to_lowercase().as_bytes()),
            Some(true) => out.extend_from_slice(text.to_uppercase().as_bytes()),
            None => out.extend_from_slice(text.as_bytes()),
          }
        }
        None => out.extend_from_slice(&s[start..end]),
      }
      pos = end;
    }
    out.extend_from_slice(&s[pos..]);
    String::from_utf8_lossy(&out).into_owned()
  }
}

pub struct CompiledRule {
  pub scanner: Scanner,
  pub rules: Vec<RuleId>,
}

#[derive(Default)]
pub struct RegExpSourceList {
  items: Vec<RegExpSource>,
  has_anchors: bool,
  cached: Option<Rc<CompiledRule>>,
  anchor_cache: [Option<Rc<CompiledRule>>; 4],
  /// Compiled rules of earlier sources of a back-referencing `end`/`while`, by source.
  /// vscode-textmate recompiles whenever the source changes; keeping them is only caching.
  previous: FxHashMap<Rc<[u8]>, Compiled>,
}

type Compiled = (Option<Rc<CompiledRule>>, [Option<Rc<CompiledRule>>; 4]);

/// Sources of a back-referencing pattern kept compiled per list
const MAX_PREVIOUS_SOURCES: usize = 32;

impl RegExpSourceList {
  pub fn push(&mut self, item: RegExpSource) {
    self.has_anchors |= item.has_anchor;
    self.items.push(item);
  }

  pub fn unshift(&mut self, item: RegExpSource) {
    self.has_anchors |= item.has_anchor;
    self.items.insert(0, item);
  }

  pub fn len(&self) -> usize {
    self.items.len()
  }

  pub fn is_empty(&self) -> bool {
    self.items.is_empty()
  }

  pub fn set_source(&mut self, index: usize, source: &Rc<[u8]>) {
    if self.items[index].source != *source {
      if self.previous.len() >= MAX_PREVIOUS_SOURCES {
        self.previous.clear();
      }
      let compiled = (self.cached.take(), std::mem::take(&mut self.anchor_cache));
      self.previous.insert(self.items[index].source.clone(), compiled);
      if let Some((cached, anchor_cache)) = self.previous.remove(source) {
        self.cached = cached;
        self.anchor_cache = anchor_cache;
      }
      self.items[index].set_source(source.clone());
    }
  }

  fn build(&self, cache: &mut RegexCache, sources: Vec<Rc<[u8]>>) -> Result<Rc<CompiledRule>, OnigError> {
    Ok(Rc::new(CompiledRule {
      scanner: Scanner::new(cache, &sources)?,
      rules: self.items.iter().map(|i| i.rule_id).collect(),
    }))
  }

  pub fn compile(&mut self, cache: &mut RegexCache) -> Result<Rc<CompiledRule>, OnigError> {
    if self.cached.is_none() {
      let sources = self.items.iter().map(|i| i.source.clone()).collect();
      self.cached = Some(self.build(cache, sources)?);
    }
    Ok(self.cached.clone().unwrap())
  }

  pub fn compile_ag(
    &mut self,
    cache: &mut RegexCache,
    allow_a: bool,
    allow_g: bool,
  ) -> Result<Rc<CompiledRule>, OnigError> {
    if !self.has_anchors {
      return self.compile(cache);
    }
    let slot = (allow_a as usize) * 2 + allow_g as usize;
    if self.anchor_cache[slot].is_none() {
      let sources = self.items.iter().map(|i| i.resolve_anchors(allow_a, allow_g)).collect();
      self.anchor_cache[slot] = Some(self.build(cache, sources)?);
    }
    Ok(self.anchor_cache[slot].clone().unwrap())
  }
}

pub enum RuleKind {
  /// Registered but still being built (a rule referencing itself sees this)
  Pending,
  Capture {
    retokenize: RuleId,
  },
  Match {
    regex: RegExpSource,
    captures: Rc<[RuleId]>,
    list: Option<RegExpSourceList>,
  },
  IncludeOnly {
    patterns: Rc<[RuleId]>,
    has_missing_patterns: bool,
    list: Option<RegExpSourceList>,
  },
  BeginEnd {
    begin: RegExpSource,
    begin_captures: Rc<[RuleId]>,
    end: RegExpSource,
    end_captures: Rc<[RuleId]>,
    apply_end_pattern_last: bool,
    patterns: Rc<[RuleId]>,
    has_missing_patterns: bool,
    list: Option<RegExpSourceList>,
  },
  BeginWhile {
    begin: RegExpSource,
    begin_captures: Rc<[RuleId]>,
    while_: RegExpSource,
    while_captures: Rc<[RuleId]>,
    patterns: Rc<[RuleId]>,
    has_missing_patterns: bool,
    list: Option<RegExpSourceList>,
    while_list: Option<RegExpSourceList>,
  },
}

pub struct Rule {
  pub name: Option<RuleName>,
  pub content_name: Option<RuleName>,
  pub kind: RuleKind,
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn rewrites_z_and_anchors() {
    let r = RegExpSource::new(b"a\\z", 1);
    assert_eq!(&*r.source, b"a$(?!\\n)(?<!\\n)");
    let r = RegExpSource::new(b"\\G\\Ax", 1);
    assert!(r.has_anchor);
    assert_eq!(&*r.resolve_anchors(false, true), "\\G\\\u{FFFF}x".as_bytes());
    assert_eq!(&*r.resolve_anchors(true, false), "\\\u{FFFF}\\Ax".as_bytes());
  }

  #[test]
  fn back_references() {
    let r = RegExpSource::new(b"^\\1\\2$", -1);
    assert!(r.has_back_references);
    let line = b"<<EOF.x";
    let out = r.resolve_back_references(line, &[(0, 7), (2, 5), (5, 7)]);
    assert_eq!(&*out, b"^EOF\\.x$");
  }

  #[test]
  fn capture_names() {
    let mut scopes = Scopes::default();
    let n = RuleName::new("entity.$1.${2:/upcase}.$9", &mut scopes);
    assert!(n.capturing);
    let line = b"..foo bar";
    assert_eq!(n.resolve(line, &[(0, 9), (0, 5), (6, 9)]), "entity.foo.BAR.$9");
  }
}
