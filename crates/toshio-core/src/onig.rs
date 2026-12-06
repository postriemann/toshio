//! Oniguruma bindings with the scanning semantics of `vscode-oniguruma`.
//!
//! Patterns are compiled the way `vscode-oniguruma@1.7.0` compiles them (UTF-8,
//! `ONIG_OPTION_CAPTURE_GROUP`, `ONIG_SYNTAX_DEFAULT`), against the same Oniguruma
//! revision, so matches are identical to Shiki's WASM engine.

use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_uint, c_void};
use std::fmt;
use std::rc::Rc;
use std::sync::{Mutex, Once};

use rustc_hash::FxHashMap;

use crate::dfa::Dfa;
use crate::prefilter::{required_bytes, ByteIndex, Required};
use crate::superset::superset;

mod ffi {
  use std::ffi::{c_int, c_uchar, c_uint, c_void};

  #[repr(C)]
  pub struct OnigRegion {
    pub allocated: c_int,
    pub num_regs: c_int,
    pub beg: *mut c_int,
    pub end: *mut c_int,
    pub history_root: *mut c_void,
  }

  #[repr(C)]
  pub struct OnigErrorInfo {
    pub enc: *const c_void,
    pub par: *mut c_uchar,
    pub par_end: *mut c_uchar,
  }

  #[repr(C)]
  pub struct Opaque {
    _private: [u8; 0],
  }

  extern "C" {
    pub static OnigEncodingUTF8: Opaque;
    pub static OnigDefaultSyntax: *const Opaque;

    pub fn onig_initialize(encodings: *const *const Opaque, n: c_int) -> c_int;
    pub fn onig_new(
      reg: *mut *mut Opaque,
      pattern: *const c_uchar,
      pattern_end: *const c_uchar,
      option: c_uint,
      enc: *const Opaque,
      syntax: *const Opaque,
      einfo: *mut OnigErrorInfo,
    ) -> c_int;
    pub fn onig_free(reg: *mut Opaque);
    pub fn onig_search(
      reg: *mut Opaque,
      str: *const c_uchar,
      end: *const c_uchar,
      start: *const c_uchar,
      range: *const c_uchar,
      region: *mut OnigRegion,
      option: c_uint,
    ) -> c_int;
    pub fn onig_match(
      reg: *mut Opaque,
      str: *const c_uchar,
      end: *const c_uchar,
      at: *const c_uchar,
      region: *mut OnigRegion,
      option: c_uint,
    ) -> c_int;
    pub fn onig_region_new() -> *mut OnigRegion;
    pub fn onig_region_free(region: *mut OnigRegion, free_self: c_int);
    pub fn onig_error_code_to_str(s: *mut c_uchar, err_code: c_int, ...) -> c_int;
  }
}

const ONIG_OPTION_CAPTURE_GROUP: c_uint = 1 << 8;
pub const ONIG_OPTION_NOT_BEGIN_STRING: c_uint = 1 << 22;
pub const ONIG_OPTION_NOT_END_STRING: c_uint = 1 << 23;
pub const ONIG_OPTION_NOT_BEGIN_POSITION: c_uint = 1 << 24;
const ONIG_MAX_ERROR_MESSAGE_LEN: usize = 90;
/// `vscode-oniguruma` reports no match when a region has more groups than this
const MAX_REGIONS: c_int = 1000;
/// Capture position of a group that did not participate in the match
pub const UNMATCHED: u32 = u32::MAX;

#[derive(Debug, Clone)]
pub struct OnigError(pub String);

impl fmt::Display for OnigError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.0)
  }
}

impl std::error::Error for OnigError {}

/// Oniguruma's global state is process-wide; Node worker threads may compile concurrently
static COMPILE_LOCK: Mutex<()> = Mutex::new(());

fn initialize() {
  static INIT: Once = Once::new();
  INIT.call_once(|| unsafe {
    let encodings = [std::ptr::addr_of!(ffi::OnigEncodingUTF8)];
    ffi::onig_initialize(encodings.as_ptr(), 1);
  });
}

/// A line of text in the byte encoding Oniguruma searches, with a cache id.
///
/// Searches of the same regex on the same string are cached by `id`, so each
/// distinct string content must get a fresh id.
#[derive(Clone, Copy)]
pub struct OnigStr<'a> {
  pub id: u64,
  pub bytes: &'a [u8],
  /// All bytes are ASCII; lets case-insensitive rewritten patterns be used
  pub ascii: bool,
  /// Where bytes occur, to skip searches that can't match (see `prefilter`)
  pub index: Option<&'a ByteIndex>,
}

thread_local! {
  static NEXT_STRING_ID: Cell<u64> = const { Cell::new(1) };
}

impl<'a> OnigStr<'a> {
  pub fn new(bytes: &'a [u8]) -> Self {
    let id = NEXT_STRING_ID.with(|n| {
      let id = n.get();
      n.set(id + 1);
      id
    });
    OnigStr {
      id,
      bytes,
      ascii: bytes.is_ascii(),
      index: None,
    }
  }

  pub fn with_index(bytes: &'a [u8], index: &'a ByteIndex) -> Self {
    OnigStr {
      index: Some(index),
      ..OnigStr::new(bytes)
    }
  }
}

enum Superset {
  /// Built once the regex has been searched this many more times
  Unbuilt(u32),
  /// The automaton, and how far before the position to search from
  Built(Box<Dfa>, usize),
  Unavailable,
}

/// Regexes searched only a few times aren't worth building an automaton for
const SUPERSET_AFTER_SEARCHES: u32 = 2;
/// Automata bigger than this aren't worth their cost
const SUPERSET_NFA_LIMIT: usize = 4 << 20;
const SUPERSET_CACHE_CAPACITY: usize = 2 << 20;

impl Superset {
  fn build(pattern: &[u8]) -> Superset {
    let Some(translated) = superset(pattern, true) else {
      return Superset::Unavailable;
    };
    match Dfa::new(&[translated.pattern], SUPERSET_NFA_LIMIT, SUPERSET_CACHE_CAPACITY) {
      Some(dfa) => Superset::Built(Box::new(dfa), translated.look_behind),
      None => Superset::Unavailable,
    }
  }
}

struct LastSearch {
  str_id: u64,
  position: usize,
  options: c_uint,
  matched: bool,
}

pub struct Regex {
  pattern: Rc<[u8]>,
  raw: *mut ffi::Opaque,
  /// The pattern with its literal alternations factored (see `optimize`), if any
  factored: *mut ffi::Opaque,
  /// `factored` only matches like `raw` on ASCII text
  factored_ascii_only: bool,
  region: *mut ffi::OnigRegion,
  /// For anchored attempts, which mustn't overwrite the cached search in `region`
  match_region: *mut ffi::OnigRegion,
  /// Searches of a `\G` pattern depend on the start position and can't be reused
  has_g_anchor: bool,
  /// Bytes a match needs at or after the search position
  required: Option<Required>,
  /// A DFA for a superset of the pattern on ASCII text, built on first use
  superset: RefCell<Superset>,
  last: RefCell<LastSearch>,
}

impl Drop for Regex {
  fn drop(&mut self) {
    unsafe {
      ffi::onig_region_free(self.region, 1);
      ffi::onig_region_free(self.match_region, 1);
      ffi::onig_free(self.raw);
      if !self.factored.is_null() {
        ffi::onig_free(self.factored);
      }
    }
  }
}

/// Compile with the options `vscode-oniguruma` uses
fn compile(pattern: &[u8]) -> Result<*mut ffi::Opaque, OnigError> {
  initialize();
  let _guard = COMPILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  unsafe {
    let mut raw = std::ptr::null_mut();
    let mut einfo = ffi::OnigErrorInfo {
      enc: std::ptr::null(),
      par: std::ptr::null_mut(),
      par_end: std::ptr::null_mut(),
    };
    let start = pattern.as_ptr();
    let status = ffi::onig_new(
      &mut raw,
      start,
      start.add(pattern.len()),
      ONIG_OPTION_CAPTURE_GROUP,
      std::ptr::addr_of!(ffi::OnigEncodingUTF8),
      ffi::OnigDefaultSyntax,
      &mut einfo,
    );
    if status != 0 {
      let mut buf = [0u8; ONIG_MAX_ERROR_MESSAGE_LEN];
      let len = ffi::onig_error_code_to_str(buf.as_mut_ptr(), status, &mut einfo as *mut _ as *mut c_void);
      return Err(OnigError(
        String::from_utf8_lossy(&buf[..len.max(0) as usize]).into_owned(),
      ));
    }
    Ok(raw)
  }
}

fn has_g_anchor(pattern: &[u8]) -> bool {
  pattern.windows(2).any(|w| w == b"\\G")
}

impl Regex {
  pub fn new(pattern: &[u8]) -> Result<Regex, OnigError> {
    let raw = compile(pattern)?;
    let (factored, factored_ascii_only) = match crate::optimize::factor_alternations(pattern) {
      Some(f) => (compile(&f.pattern).unwrap_or(std::ptr::null_mut()), f.ascii_only),
      None => (std::ptr::null_mut(), false),
    };
    Ok(Regex {
      pattern: Rc::from(pattern),
      raw,
      factored,
      factored_ascii_only,
      region: unsafe { ffi::onig_region_new() },
      match_region: unsafe { ffi::onig_region_new() },
      has_g_anchor: has_g_anchor(pattern),
      required: required_bytes(pattern),
      superset: RefCell::new(Superset::Unbuilt(SUPERSET_AFTER_SEARCHES)),
      last: RefCell::new(LastSearch {
        str_id: 0,
        position: 0,
        options: 0,
        matched: false,
      }),
    })
  }

  /// Plain Oniguruma search, without caches, rewrites or prefilters; for checking those
  pub fn search_raw(&self, bytes: &[u8], position: usize) -> Option<usize> {
    unsafe {
      let start = bytes.as_ptr();
      let end = start.add(bytes.len());
      if ffi::onig_search(self.raw, start, end, start.add(position), end, self.region, 0) >= 0 {
        Some(*self.region().beg as usize)
      } else {
        None
      }
    }
  }

  /// Captures of a match starting exactly at `at`, if any
  fn match_at(&self, s: OnigStr, at: usize, options: c_uint) -> Option<Vec<(u32, u32)>> {
    let reg = if !self.factored.is_null() && (s.ascii || !self.factored_ascii_only) {
      self.factored
    } else {
      self.raw
    };
    let matched = unsafe {
      let start = s.bytes.as_ptr();
      ffi::onig_match(
        reg,
        start,
        start.add(s.bytes.len()),
        start.add(at),
        self.match_region,
        options,
      ) >= 0
    };
    if !matched {
      return None;
    }
    let region = unsafe { &*self.match_region };
    if region.num_regs > MAX_REGIONS {
      return Some(Vec::new());
    }
    Some(region_captures(region))
  }

  fn region(&self) -> &ffi::OnigRegion {
    unsafe { &*self.region }
  }

  /// Leftmost start of the superset at or after `position` on ASCII text; `None` when
  /// there's no superset, `Some(None)` when it doesn't match
  fn superset_start(&self, bytes: &[u8], position: usize) -> Option<Option<usize>> {
    let mut superset = self.superset.borrow_mut();
    if let Superset::Unbuilt(n) = &mut *superset {
      if *n > 0 {
        *n -= 1;
        return None;
      }
      *superset = build_timed(|| Superset::build(&self.pattern));
    }
    match &mut *superset {
      Superset::Built(dfa, look_behind) => {
        let found = dfa.find(bytes, position.saturating_sub(*look_behind))?;
        Some(found.map(|(start, _)| start.max(position)))
      }
      _ => None,
    }
  }

  fn search_uncached(&self, s: OnigStr, mut position: usize, options: c_uint) -> bool {
    if let (Some(required), Some(index)) = (&self.required, s.index) {
      if (s.ascii || !required.ascii_only) && !required.may_match(index, position) {
        self.last.borrow_mut().matched = false;
        return false;
      }
    }
    if s.ascii {
      match self.superset_start(s.bytes, position) {
        Some(None) => {
          self.last.borrow_mut().matched = false;
          return false;
        }
        // Nothing can match before the superset does; `\G` depends on where the search starts
        Some(Some(start)) if !self.has_g_anchor => position = start,
        _ => {}
      }
    }
    #[cfg(feature = "profile")]
    let started = std::time::Instant::now();
    let reg = if !self.factored.is_null() && (s.ascii || !self.factored_ascii_only) {
      self.factored
    } else {
      self.raw
    };
    let matched = unsafe {
      let start = s.bytes.as_ptr();
      let end = start.add(s.bytes.len());
      ffi::onig_search(reg, start, end, start.add(position), end, self.region, options) >= 0
    };
    self.last.borrow_mut().matched = matched;
    #[cfg(feature = "profile")]
    profile::record(&self.pattern, started.elapsed());
    matched
  }

  /// Search from `position`, returning whether the region holds a match.
  /// Same caching rules as `searchOnigRegExp` in `vscode-oniguruma`.
  fn search(&self, s: OnigStr, position: usize, options: c_uint) -> bool {
    if self.has_g_anchor {
      return self.search_uncached(s, position, options);
    }
    {
      let mut last = self.last.borrow_mut();
      if last.str_id == s.id && last.options == options && last.position <= position {
        if !last.matched {
          return false;
        }
        if self.region().num_regs > 0 && unsafe { *self.region().beg } as usize >= position {
          return true;
        }
      }
      last.str_id = s.id;
      last.position = position;
      last.options = options;
    }
    self.search_uncached(s, position, options)
  }

  /// Captures of the last successful search, as byte offsets
  fn captures(&self) -> Vec<(u32, u32)> {
    region_captures(self.region())
  }
}

fn region_captures(region: &ffi::OnigRegion) -> Vec<(u32, u32)> {
  let n = region.num_regs.max(0) as usize;
  let mut out = Vec::with_capacity(n);
  for i in 0..n {
    let (b, e) = unsafe { (*region.beg.add(i), *region.end.add(i)) };
    if b < 0 {
      out.push((UNMATCHED, UNMATCHED));
    } else {
      out.push((b as u32, e as u32));
    }
  }
  out
}

thread_local! {
  static BUILD_TIME: Cell<std::time::Duration> = const { Cell::new(std::time::Duration::ZERO) };
}

fn build_timed<T>(f: impl FnOnce() -> T) -> T {
  let started = std::time::Instant::now();
  let built = f();
  BUILD_TIME.with(|t| t.set(t.get() + started.elapsed()));
  built
}

/// Time spent building automata on this thread so far. Tokenization time limits leave it
/// out: it's a one-off cost the WebAssembly engine doesn't have.
pub fn build_time() -> std::time::Duration {
  BUILD_TIME.with(|t| t.get())
}

/// Compiled regexes deduplicated by pattern source.
#[derive(Default)]
pub struct RegexCache {
  map: FxHashMap<Rc<[u8]>, Rc<Regex>>,
}

impl RegexCache {
  pub fn get(&mut self, pattern: &Rc<[u8]>) -> Result<Rc<Regex>, OnigError> {
    if let Some(r) = self.map.get(pattern) {
      return Ok(r.clone());
    }
    let r = Rc::new(Regex::new(pattern)?);
    self.map.insert(pattern.clone(), r.clone());
    Ok(r)
  }
}

type Captures = Vec<(u32, u32)>;

pub struct ScannerMatch {
  pub index: usize,
  pub captures: Vec<(u32, u32)>,
}

/// One automaton for the supersets of all regexes of a scanner (see `superset`)
enum Combined {
  /// Not built yet; built once the scanner has been used this many more times
  Unbuilt(u32),
  Built(Box<CombinedAutomaton>),
  Unavailable,
}

/// Scanners that are only used a few times (like those rebuilt for each distinct end of
/// a here-document) aren't worth building a combined automaton for
const COMBINED_AFTER_SCANS: u32 = 8;
const COMBINED_NFA_LIMIT: usize = 32 << 20;
/// Patterns (huge keyword lists) whose superset is longer than this make a combined automaton
/// slow to build and to run; they are searched on their own
const COMBINED_MAX_PATTERN_BYTES: usize = 8 << 10;
const COMBINED_CACHE_CAPACITY: usize = 2 << 20;

struct CombinedAutomaton {
  dfa: Dfa,
  /// Regex index of each pattern of the automaton
  members: Vec<usize>,
  /// Regexes left out (too large), searched on their own
  outside: Vec<usize>,
}

impl Combined {
  fn build(regexes: &[Rc<Regex>]) -> Combined {
    #[cfg(feature = "profile")]
    profile::count("combined built");
    let (mut members, mut outside, mut patterns) = (Vec::new(), Vec::new(), Vec::new());
    for (i, r) in regexes.iter().enumerate() {
      match superset(&r.pattern, false) {
        Some(s) if s.pattern.len() <= COMBINED_MAX_PATTERN_BYTES => {
          members.push(i);
          patterns.push(s.pattern);
        }
        _ => outside.push(i),
      }
    }
    if patterns.is_empty() {
      return Combined::Unavailable;
    }
    match Dfa::new(&patterns, COMBINED_NFA_LIMIT, COMBINED_CACHE_CAPACITY) {
      Some(dfa) => Combined::Built(Box::new(CombinedAutomaton { dfa, members, outside })),
      None => Combined::Unavailable,
    }
  }
}

/// A list of regexes searched together for the leftmost match.
pub struct Scanner {
  regexes: Vec<Rc<Regex>>,
  combined: RefCell<Combined>,
}

impl Scanner {
  pub fn new(cache: &mut RegexCache, patterns: &[Rc<[u8]>]) -> Result<Scanner, OnigError> {
    let regexes = patterns.iter().map(|p| cache.get(p)).collect::<Result<Vec<_>, _>>()?;
    Ok(Scanner {
      regexes,
      combined: RefCell::new(Combined::Unbuilt(COMBINED_AFTER_SCANS)),
    })
  }

  /// The leftmost match through the combined automaton, on ASCII text. Its leftmost
  /// superset match (start `c`, regex `k`) is the leftmost match of its member regexes
  /// when regex `k` matches at `c`: no member matches before `c`, and none before `k`
  /// matches at `c`, or its superset would have. Regexes left out of the automaton are
  /// searched on their own. `None` when undecided.
  fn find_combined(&self, s: OnigStr, position: usize) -> Option<Option<ScannerMatch>> {
    let mut combined = self.combined.borrow_mut();
    if let Combined::Unbuilt(n) = &mut *combined {
      if *n > 0 {
        *n -= 1;
        return None;
      }
      *combined = build_timed(|| Combined::build(&self.regexes));
    }
    let Combined::Built(automaton) = &mut *combined else {
      return None;
    };
    let CombinedAutomaton { dfa, members, outside } = &mut **automaton;
    // (position, regex index, captures)
    let mut best: Option<(usize, usize, Captures)> = None;
    if let Some((at, member)) = dfa.find(s.bytes, position)? {
      let index = members[member];
      let candidate = &self.regexes[index];
      // `\G` means the search position, not where an anchored attempt starts
      if candidate.has_g_anchor && at != position {
        return None;
      }
      let Some(captures) = candidate.match_at(s, at, 0) else {
        #[cfg(feature = "profile")]
        profile::count("combined: false positive");
        return None;
      };
      #[cfg(feature = "profile")]
      profile::count("combined: match");
      best = Some((at, index, captures));
    }
    for &index in outside.iter() {
      let regex = &self.regexes[index];
      if !regex.search(s, position, 0) || regex.region().num_regs <= 0 {
        continue;
      }
      let at = unsafe { *regex.region().beg } as usize;
      if best.as_ref().is_none_or(|(b, i, _)| (at, index) < (*b, *i)) {
        let captures = if regex.region().num_regs > MAX_REGIONS {
          Vec::new()
        } else {
          regex.captures()
        };
        best = Some((at, index, captures));
      }
    }
    match best {
      // More groups than `vscode-oniguruma` reports: no match
      Some((_, _, captures)) if captures.is_empty() => Some(None),
      Some((_, index, captures)) => Some(Some(ScannerMatch { index, captures })),
      None => Some(None),
    }
  }

  /// Leftmost match of any regex at or after `position`; ties go to the earlier regex.
  pub fn find_next_match(&self, s: OnigStr, position: usize, options: c_uint) -> Option<ScannerMatch> {
    if s.ascii && options == 0 {
      if let Some(result) = self.find_combined(s, position) {
        #[cfg(feature = "verify")]
        {
          let plain = self.find_plain(s, position, options);
          let key = |m: &Option<ScannerMatch>| m.as_ref().map(|m| (m.index, m.captures.clone()));
          if key(&plain) != key(&result) {
            panic!(
              "combined {:?} != plain {:?} at {position} of {:?}\n{}",
              key(&result),
              key(&plain),
              String::from_utf8_lossy(s.bytes),
              self
                .regexes
                .iter()
                .map(|r| String::from_utf8_lossy(&r.pattern).into_owned())
                .collect::<Vec<_>>()
                .join("\n")
            );
          }
        }
        return result;
      }
    }
    self.find_plain(s, position, options)
  }

  fn find_plain(&self, s: OnigStr, position: usize, options: c_uint) -> Option<ScannerMatch> {
    #[cfg(feature = "profile")]
    profile::count("per-regex scan");
    let mut best: Option<(usize, u32)> = None;
    for (i, regex) in self.regexes.iter().enumerate() {
      if !regex.search(s, position, options) {
        continue;
      }
      let region = regex.region();
      if region.num_regs <= 0 {
        continue;
      }
      let location = unsafe { *region.beg } as u32;
      if best.is_none_or(|(_, l)| location < l) {
        best = Some((i, location));
      }
      if location as usize == position {
        break;
      }
    }
    let (index, _) = best?;
    let regex = &self.regexes[index];
    if regex.region().num_regs > MAX_REGIONS {
      return None;
    }
    Some(ScannerMatch {
      index,
      captures: regex.captures(),
    })
  }
}

/// Time spent searching each pattern
#[cfg(feature = "profile")]
pub mod profile {
  use std::cell::RefCell;
  use std::rc::Rc;
  use std::time::Duration;

  use rustc_hash::FxHashMap;

  type Times = FxHashMap<Rc<[u8]>, (u64, Duration)>;

  thread_local! {
    static TIMES: RefCell<Times> = RefCell::default();
  }

  pub(super) fn record(pattern: &Rc<[u8]>, elapsed: Duration) {
    TIMES.with(|t| {
      let mut t = t.borrow_mut();
      let e = t.entry(pattern.clone()).or_default();
      e.0 += 1;
      e.1 += elapsed;
    });
  }

  thread_local! {
    static COUNTS: RefCell<FxHashMap<&'static str, u64>> = RefCell::default();
  }

  pub fn count(what: &'static str) {
    COUNTS.with(|c| *c.borrow_mut().entry(what).or_default() += 1);
  }

  /// Event counts, see `count`
  pub fn take_counts() -> Vec<(&'static str, u64)> {
    COUNTS.with(|c| {
      let mut v: Vec<_> = c.borrow_mut().drain().collect();
      v.sort();
      v
    })
  }

  /// `(pattern, searches, total time)`, slowest first
  pub fn take() -> Vec<(String, u64, Duration)> {
    TIMES.with(|t| {
      let mut v: Vec<_> = t
        .borrow_mut()
        .drain()
        .map(|(p, (n, d))| (String::from_utf8_lossy(&p).into_owned(), n, d))
        .collect();
      v.sort_by_key(|t| std::cmp::Reverse(t.2));
      v
    })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn finds_leftmost_match() {
    let mut cache = RegexCache::default();
    let patterns: Vec<Rc<[u8]>> = vec![Rc::from(&b"b+"[..]), Rc::from(&b"a(b)?"[..])];
    let scanner = Scanner::new(&mut cache, &patterns).unwrap();
    let text = b"xxabbb";
    let s = OnigStr::new(text);
    let m = scanner.find_next_match(s, 0, 0).unwrap();
    assert_eq!(m.index, 1);
    assert_eq!(m.captures, vec![(2, 4), (3, 4)]);
    let m = scanner.find_next_match(s, 3, 0).unwrap();
    assert_eq!(m.index, 0);
    assert_eq!(m.captures, vec![(3, 6)]);
  }

  #[test]
  fn reports_syntax_errors() {
    let err = Regex::new(b"(abc").err().unwrap();
    assert_eq!(err.0, "end pattern with unmatched parenthesis");
  }

  #[test]
  fn unmatched_groups() {
    let mut cache = RegexCache::default();
    let patterns: Vec<Rc<[u8]>> = vec![Rc::from(&b"(x)|(y)"[..])];
    let scanner = Scanner::new(&mut cache, &patterns).unwrap();
    let m = scanner.find_next_match(OnigStr::new(b"y"), 0, 0).unwrap();
    assert_eq!(m.captures, vec![(0, 1), (UNMATCHED, UNMATCHED), (0, 1)]);
  }
}
