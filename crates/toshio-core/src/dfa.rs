//! Automata for superset patterns (see `superset`), which give up instead of slowing down.
//!
//! A superset only saves work if checking it is much cheaper than the search it avoids.
//! regex-automata's meta engine is fastest on small patterns (it picks literal strategies),
//! but falls back to an NFA simulation when its lazy DFA thrashes, which on a large pattern
//! is slower than Oniguruma itself. Large patterns get a lazy DFA that reports that it
//! doesn't know instead, and Oniguruma searches as it would without it.

use regex_automata::hybrid::{dfa, regex};
use regex_automata::meta;
use regex_automata::nfa::thompson;
use regex_automata::util::prefilter::Prefilter;
use regex_automata::util::syntax;
use regex_automata::{Input, MatchKind};

/// Give up once the cache has been cleared this many times...
const GIVE_UP_AFTER_CLEARS: usize = 4;
/// ...while each new state covers fewer bytes of text than this
const GIVE_UP_BYTES_PER_STATE: usize = 8;

/// Patterns up to this size (in total) use the meta engine
const META_MAX_PATTERN_BYTES: usize = 64 << 10;

pub enum Dfa {
  Meta(Box<meta::Regex>, Box<meta::Cache>),
  Lazy(Box<regex::Regex>, Box<regex::Cache>),
}

impl Dfa {
  pub fn new(patterns: &[String], nfa_size_limit: usize, cache_capacity: usize) -> Option<Dfa> {
    let syntax = syntax::Config::new().unicode(false).utf8(false);
    if patterns.iter().map(|p| p.len()).sum::<usize>() <= META_MAX_PATTERN_BYTES {
      let regex = meta::Regex::builder()
        .syntax(syntax)
        .configure(
          meta::Regex::config()
            .utf8_empty(false)
            .nfa_size_limit(Some(nfa_size_limit))
            .hybrid_cache_capacity(cache_capacity),
        )
        .build_many(patterns)
        .ok()?;
      let cache = regex.create_cache();
      return Some(Dfa::Meta(Box::new(regex), Box::new(cache)));
    }
    let hirs = syntax::parse_many_with(patterns, &syntax).ok()?;
    let prefilter = Prefilter::from_hirs_prefix(MatchKind::LeftmostFirst, &hirs).filter(|p| p.is_fast());
    let regex = regex::Regex::builder()
      .syntax(syntax)
      .thompson(thompson::Config::new().utf8(false).nfa_size_limit(Some(nfa_size_limit)))
      .dfa(
        dfa::Config::new()
          .prefilter(prefilter)
          .cache_capacity(cache_capacity)
          .minimum_cache_clear_count(Some(GIVE_UP_AFTER_CLEARS))
          .minimum_bytes_per_state(Some(GIVE_UP_BYTES_PER_STATE)),
      )
      .build_many(patterns)
      .ok()?;
    let cache = regex.create_cache();
    Some(Dfa::Lazy(Box::new(regex), Box::new(cache)))
  }

  /// The leftmost-first match in `bytes[from..]`, as (start, pattern index);
  /// `None` when the DFA gave up
  pub fn find(&mut self, bytes: &[u8], from: usize) -> Option<Option<(usize, usize)>> {
    let input = Input::new(bytes).range(from..);
    let found = match self {
      Dfa::Meta(regex, cache) => regex.search_with(cache, &input),
      Dfa::Lazy(regex, cache) => regex.try_search(cache, &input).ok()?,
    };
    Some(found.map(|m| (m.start(), m.pattern().as_usize())))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn finds_leftmost_first() {
    let mut dfa = Dfa::new(&["ab+".into(), "a".into(), "x".into()], 1 << 20, 1 << 20).unwrap();
    assert_eq!(dfa.find(b"zzabbb", 0), Some(Some((2, 0))));
    assert_eq!(dfa.find(b"zza", 0), Some(Some((2, 1))));
    assert_eq!(dfa.find(b"zxab", 0), Some(Some((1, 2))));
    assert_eq!(dfa.find(b"zxab", 2), Some(Some((2, 0))));
    assert_eq!(dfa.find(b"zzz", 0), Some(None));
  }
}
