//! Rewrite long alternations of literals into a trie of alternatives.
//!
//! Grammars list keywords as `(?:abstract|accept|accepting|access|...)`, sometimes with
//! hundreds of branches. Oniguruma tries every branch at every position; once factored
//! (`a(?:bstract|cce(?:pt(?:|ing)|ss))`) it tries one branch per distinct character.
//!
//! The rewrite keeps the order in which a backtracking matcher tries alternatives, so it
//! matches exactly like the original: branches starting with different characters can't
//! both match at one position, branches sharing a prefix keep their order, and an empty
//! branch (which matches anywhere) is never moved past another branch.
//!
//! Under case-insensitive matching that only holds for ASCII text: Unicode folding lets
//! `ß` match `ss`, which a split `s(?:s…)` would not. Such rewrites are flagged, and only
//! used on ASCII lines.

/// Alternations with fewer branches are left alone
const MIN_BRANCHES: usize = 6;

pub struct Factored {
  pub pattern: Vec<u8>,
  /// Some rewritten alternation is case-insensitive: only use the pattern on ASCII text
  pub ascii_only: bool,
}

#[derive(Clone, Copy, Default)]
struct Options {
  ignore_case: bool,
  extended: bool,
}

/// One literal character: the key it is grouped by, and its source text
#[derive(Clone)]
struct Unit {
  key: u8,
  /// Where its source starts in the pattern
  at: usize,
  source: Vec<u8>,
}

/// A branch of an alternation: a literal prefix, then whatever else (kept verbatim)
#[derive(Clone, Default)]
struct Branch {
  units: Vec<Unit>,
  /// Source of the rest of the branch, once it stops being a plain literal
  tail: Option<Vec<u8>>,
  tail_start: Option<usize>,
}

impl Branch {
  fn is_untouched(&self) -> bool {
    self.units.is_empty() && self.tail_start.is_none()
  }
}

struct Group {
  /// Index of the first byte of the group's content
  content_start: usize,
  /// Whether the content may be rewritten (not a look-behind, conditional, ...)
  rewritable: bool,
  options_at_start: Options,
  options: Options,
  branches: Vec<Branch>,
  /// Case-insensitivity was on for some literal character
  ignore_case_seen: bool,
}

impl Group {
  fn new(content_start: usize, rewritable: bool, options: Options) -> Group {
    Group {
      content_start,
      rewritable,
      options_at_start: options,
      options,
      branches: vec![Branch::default()],
      ignore_case_seen: false,
    }
  }

  fn branch(&mut self) -> &mut Branch {
    self.branches.last_mut().unwrap()
  }

  fn push_unit(&mut self, unit: Unit) {
    let ignore_case = self.options.ignore_case;
    let branch = self.branch();
    if branch.tail_start.is_none() {
      branch.units.push(unit);
      self.ignore_case_seen |= ignore_case;
    }
  }

  /// The literal prefix of the current branch ends at `at`
  fn end_literal(&mut self, at: usize) {
    let branch = self.branch();
    if branch.tail_start.is_none() {
      branch.tail_start = Some(at);
    }
  }

  /// A quantifier at `at` applies to the last literal character, which then joins the tail
  fn quantify(&mut self, at: usize) {
    let branch = self.branch();
    if branch.tail_start.is_none() {
      branch.tail_start = Some(branch.units.pop().map_or(at, |u| u.at));
    }
  }

  fn finish_branch(&mut self, p: &[u8], end: usize) {
    let branch = self.branch();
    if let Some(start) = branch.tail_start {
      branch.tail = Some(p[start..end].to_vec());
    }
  }
}

struct Rewrite {
  start: usize,
  end: usize,
  replacement: Vec<u8>,
  ascii_only: bool,
}

/// Parse `(?imx-imx` option letters at `i` (after `(?`); returns the new options, the
/// index after the letters, or `None` for letters this module doesn't know
fn parse_options(p: &[u8], mut i: usize, mut options: Options) -> Option<(Options, usize)> {
  let mut on = true;
  while i < p.len() {
    match p[i] {
      b'i' => options.ignore_case = on,
      // Comments in extended mode could hide group syntax; don't rewrite those patterns
      b'x' if on => return None,
      b'x' => options.extended = false,
      b'm' => {}
      b'-' => on = false,
      b':' | b')' => return Some((options, i)),
      _ => return None,
    }
    i += 1;
  }
  None
}

/// Skip a character class starting at `i` (`[`); returns the index after its `]`
fn skip_class(p: &[u8], mut i: usize) -> Option<usize> {
  let mut depth = 0;
  let mut first = true;
  while i < p.len() {
    match p[i] {
      b'\\' => i += 1,
      b'[' => {
        depth += 1;
        first = true;
        i += 1;
        if p.get(i) == Some(&b'^') {
          i += 1;
        }
        // A `]` right after `[` or `[^` is a literal
        if p.get(i) == Some(&b']') {
          i += 1;
        }
        continue;
      }
      b']' if !first => {
        depth -= 1;
        if depth == 0 {
          return Some(i + 1);
        }
      }
      _ => {}
    }
    first = false;
    i += 1;
  }
  None
}

fn lower(b: u8) -> u8 {
  b.to_ascii_lowercase()
}

/// Rewrite the long literal alternations in `pattern`, or `None` if there are none
pub fn factor_alternations(pattern: &[u8]) -> Option<Factored> {
  let p = pattern;
  let mut stack = vec![Group::new(0, false, Options::default())];
  let mut rewrites: Vec<Rewrite> = Vec::new();
  let mut i = 0;

  while i < p.len() {
    let c = p[i];
    let top = stack.last_mut().unwrap();
    match c {
      b'\\' => {
        let next = *p.get(i + 1)?;
        if next.is_ascii_punctuation() {
          let key = if top.options.ignore_case { lower(next) } else { next };
          top.push_unit(Unit {
            key,
            at: i,
            source: vec![b'\\', next],
          });
        } else {
          // `\d`, `\b`, `\1`, `\x41`, `\p{..}`, ...: not a plain literal
          top.end_literal(i);
        }
        i += 2;
      }
      b'[' => {
        top.end_literal(i);
        i = skip_class(p, i)?;
      }
      b'(' => {
        top.end_literal(i);
        let options = top.options;
        if p.get(i + 1) != Some(&b'?') {
          stack.push(Group::new(i + 1, true, options));
          i += 1;
          continue;
        }
        let kind = *p.get(i + 2)?;
        match kind {
          b':' | b'>' | b'=' | b'!' => {
            stack.push(Group::new(i + 3, true, options));
            i += 3;
          }
          b'<' if matches!(p.get(i + 3), Some(b'=') | Some(b'!')) => {
            // Look-behinds only allow some shapes of alternation; leave them alone
            stack.push(Group::new(i + 4, false, options));
            i += 4;
          }
          b'<' | b'\'' => {
            // Named group
            let close = if kind == b'<' { b'>' } else { b'\'' };
            let end = i + 3 + p[i + 3..].iter().position(|&b| b == close)?;
            stack.push(Group::new(end + 1, true, options));
            i = end + 1;
          }
          // Callout contents could hold anything
          b'{' => return None,
          b'#' => {
            // Comment, up to the first `)`
            i = i + 2 + p[i + 2..].iter().position(|&b| b == b')')? + 1;
          }
          b'i' | b'm' | b'x' | b'-' => {
            let (new_options, j) = parse_options(p, i + 2, options)?;
            if p[j] == b')' {
              // Applies to the rest of the enclosing group. Oniguruma nests everything after it,
              // later branches included, under the option: only the group's start is safe.
              let g = stack.last_mut().unwrap();
              if !(g.branches.len() == 1 && g.branches[0].is_untouched()) {
                g.rewritable = false;
              }
              g.options = new_options;
              i = j + 1;
            } else {
              stack.push(Group::new(j + 1, true, new_options));
              i = j + 1;
            }
          }
          // Conditionals, absent operators, and anything else
          _ => {
            stack.push(Group::new(i + 2, false, options));
            i += 2;
          }
        }
      }
      b'|' => {
        top.finish_branch(p, i);
        top.branches.push(Branch::default());
        i += 1;
      }
      b')' => {
        let mut group = stack.pop()?;
        if stack.is_empty() {
          return None;
        }
        group.finish_branch(p, i);
        if group.rewritable
          && group.branches.len() >= MIN_BRANCHES
          && !group.options_at_start.extended
          && !group.options.extended
        {
          let branches: Vec<&Branch> = group.branches.iter().collect();
          let replacement = emit(&branches, 0);
          if replacement != p[group.content_start..i] {
            rewrites.push(Rewrite {
              start: group.content_start,
              end: i,
              replacement,
              ascii_only: group.ignore_case_seen,
            });
          }
        }
        i += 1;
      }
      b'*' | b'+' | b'?' | b'{' => {
        top.quantify(i);
        i += 1;
      }
      b'.' | b'^' | b'$' | b'}' | b']' => {
        top.end_literal(i);
        i += 1;
      }
      b' ' | b'\t' | b'\n' | b'#' if top.options.extended => {
        top.end_literal(i);
        i += 1;
      }
      _ if c.is_ascii() => {
        let key = if top.options.ignore_case { lower(c) } else { c };
        top.push_unit(Unit {
          key,
          at: i,
          source: vec![c],
        });
        i += 1;
      }
      _ => {
        top.end_literal(i);
        i += 1;
      }
    }
  }
  if stack.len() != 1 || rewrites.is_empty() {
    return None;
  }

  // A rewritten group can contain rewritten groups (in a branch tail, kept verbatim):
  // keep the outermost rewrite of overlapping ones
  rewrites.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
  let mut outer: Vec<Rewrite> = Vec::new();
  for r in rewrites {
    if outer.last().is_none_or(|o| r.start >= o.end) {
      outer.push(r);
    }
  }
  let rewrites = outer;
  let mut out = Vec::with_capacity(p.len());
  let mut last = 0;
  let mut ascii_only = false;
  for r in &rewrites {
    out.extend_from_slice(&p[last..r.start]);
    out.extend_from_slice(&r.replacement);
    last = r.end;
    ascii_only |= r.ascii_only;
  }
  out.extend_from_slice(&p[last..]);
  Some(Factored {
    pattern: out,
    ascii_only,
  })
}

/// Emit alternatives for `branches`, which share their first `depth` units
fn emit(branches: &[&Branch], depth: usize) -> Vec<u8> {
  emit_parts(branches, depth).join(&b'|')
}

fn rest(branch: &Branch, from: usize) -> Vec<u8> {
  let mut out = Vec::new();
  for u in &branch.units[from..] {
    out.extend_from_slice(&u.source);
  }
  if let Some(tail) = &branch.tail {
    out.extend_from_slice(tail);
  }
  out
}

fn emit_parts(branches: &[&Branch], depth: usize) -> Vec<Vec<u8>> {
  let mut parts: Vec<Vec<u8>> = Vec::new();
  let mut i = 0;
  while i < branches.len() {
    if branches[i].units.len() == depth {
      // Nothing literal left: the rest may match anywhere, so keep it between the branches around it
      parts.push(rest(branches[i], depth));
      i += 1;
      continue;
    }
    let mut j = i;
    while j < branches.len() && branches[j].units.len() > depth {
      j += 1;
    }
    let run = &branches[i..j];
    let mut keys: Vec<u8> = Vec::new();
    for b in run {
      if !keys.contains(&b.units[depth].key) {
        keys.push(b.units[depth].key);
      }
    }
    for key in keys {
      let group: Vec<&Branch> = run.iter().copied().filter(|b| b.units[depth].key == key).collect();
      let mut part = group[0].units[depth].source.clone();
      if group.len() == 1 {
        part.extend_from_slice(&rest(group[0], depth + 1));
      } else {
        let inner = emit_parts(&group, depth + 1);
        if inner.len() == 1 {
          part.extend_from_slice(&inner[0]);
        } else {
          part.extend_from_slice(b"(?:");
          part.extend_from_slice(&inner.join(&b'|'));
          part.push(b')');
        }
      }
      parts.push(part);
    }
    i = j;
  }
  parts
}

#[cfg(test)]
mod tests {
  use super::*;

  fn factor(p: &str) -> Option<(String, bool)> {
    factor_alternations(p.as_bytes()).map(|f| (String::from_utf8(f.pattern).unwrap(), f.ascii_only))
  }

  #[test]
  fn factors_keywords() {
    assert_eq!(
      factor(r"\b(abstract|accept|accepting|access|as|async|break)\b"),
      Some((r"\b(a(?:bstract|cce(?:pt(?:|ing)|ss)|s(?:|ync))|break)\b".into(), false))
    );
  }

  #[test]
  fn keeps_empty_branches_in_place() {
    assert_eq!(factor("(?:b|x|y|z|w||bc)"), None);
    assert_eq!(
      factor("(?:ab|ac||ad|ae|af)"),
      Some(("(?:a(?:b|c)||a(?:d|e|f))".into(), false))
    );
  }

  #[test]
  fn case_insensitive_is_ascii_only() {
    assert_eq!(
      factor("(?i)(?<![-\\w])(?:Add|abc|all|b|c|d)"),
      Some(("(?i)(?<![-\\w])(?:A(?:dd|bc|ll)|b|c|d)".into(), true))
    );
    assert_eq!(
      factor("(?i:aa|ab|ac|ad|ae|af)x"),
      Some(("(?i:a(?:a|b|c|d|e|f))x".into(), true))
    );
  }

  #[test]
  fn case_sensitive_keys() {
    assert_eq!(
      factor("(Ab|ab|ac|ad|ae|af)"),
      Some(("(Ab|a(?:b|c|d|e|f))".into(), false))
    );
  }

  #[test]
  fn escaped_literals() {
    assert_eq!(
      factor(r"(a\.b|a\.c|x|y|z|w)"),
      Some((r"(a\.(?:b|c)|x|y|z|w)".into(), false))
    );
  }

  #[test]
  fn keeps_tails_verbatim() {
    assert_eq!(
      factor(r"(ab|ac|rx??|[xy]|xa|xb|o-[xy])"),
      Some((r"(a(?:b|c)|rx??|[xy]|x(?:a|b)|o-[xy])".into(), false))
    );
    assert_eq!(
      factor(r"(ab+|ac|ad|ae|af|ag)"),
      Some((r"(a(?:b+|c|d|e|f|g))".into(), false))
    );
    assert_eq!(
      factor(r"(a(?:x|y)|ac|ad|ae|af|ag)"),
      Some((r"(a(?:(?:x|y)|c|d|e|f|g))".into(), false))
    );
  }

  #[test]
  fn leaves_other_patterns() {
    assert_eq!(factor(r"(a|b|c|d|e|f+)"), None);
    assert_eq!(factor(r"(?<=a|b|c|d|e|f)x"), None);
    assert_eq!(factor(r"(?x)(a|b|c|d|e|f)"), None);

    // `(?i)` after the start of a group takes the rest of it, later branches included
    assert_eq!(factor(r"(x(?i)a|b|c|d|e|f)"), None);
    assert_eq!(factor(r"(\s|\d|[a]|\w|.|x)"), None);
    assert_eq!(factor(r"(a|b|c|d|e|é)"), None);
    assert_eq!(factor(r"(a|b)"), None);
  }

  #[test]
  fn nested_groups() {
    assert_eq!(
      factor(r"((?:aa|ab|ac|ad|ae|af)|z)"),
      Some((r"((?:a(?:a|b|c|d|e|f))|z)".into(), false))
    );
  }
}
