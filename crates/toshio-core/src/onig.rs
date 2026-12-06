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
    OnigStr { id, bytes }
  }
}

struct LastSearch {
  str_id: u64,
  position: usize,
  options: c_uint,
  matched: bool,
}

pub struct Regex {
  raw: *mut ffi::Opaque,
  region: *mut ffi::OnigRegion,
  /// Searches of a `\G` pattern depend on the start position and can't be reused
  has_g_anchor: bool,
  last: RefCell<LastSearch>,
}

impl Drop for Regex {
  fn drop(&mut self) {
    unsafe {
      ffi::onig_region_free(self.region, 1);
      ffi::onig_free(self.raw);
    }
  }
}

fn has_g_anchor(pattern: &[u8]) -> bool {
  pattern.windows(2).any(|w| w == b"\\G")
}

impl Regex {
  pub fn new(pattern: &[u8]) -> Result<Regex, OnigError> {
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
      Ok(Regex {
        raw,
        region: ffi::onig_region_new(),
        has_g_anchor: has_g_anchor(pattern),
        last: RefCell::new(LastSearch {
          str_id: 0,
          position: 0,
          options: 0,
          matched: false,
        }),
      })
    }
  }

  fn region(&self) -> &ffi::OnigRegion {
    unsafe { &*self.region }
  }

  fn search_uncached(&self, s: OnigStr, position: usize, options: c_uint) -> bool {
    let matched = unsafe {
      let start = s.bytes.as_ptr();
      let end = start.add(s.bytes.len());
      ffi::onig_search(self.raw, start, end, start.add(position), end, self.region, options) >= 0
    };
    self.last.borrow_mut().matched = matched;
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
    let region = self.region();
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

pub struct ScannerMatch {
  pub index: usize,
  pub captures: Vec<(u32, u32)>,
}

/// A list of regexes searched together for the leftmost match.
pub struct Scanner {
  regexes: Vec<Rc<Regex>>,
}

impl Scanner {
  pub fn new(cache: &mut RegexCache, patterns: &[Rc<[u8]>]) -> Result<Scanner, OnigError> {
    let regexes = patterns.iter().map(|p| cache.get(p)).collect::<Result<Vec<_>, _>>()?;
    Ok(Scanner { regexes })
  }

  /// Leftmost match of any regex at or after `position`; ties go to the earlier regex.
  pub fn find_next_match(&self, s: OnigStr, position: usize, options: c_uint) -> Option<ScannerMatch> {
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
