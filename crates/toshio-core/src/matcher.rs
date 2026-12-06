//! Scope selectors (`createMatchers` in vscode-textmate), used by injections
//! and bracket selectors.

pub enum Matcher {
  /// `-expr`; a dangling `-` matches nothing
  Not(Option<Box<Matcher>>),
  /// A space-separated scope path
  Path(Vec<String>),
  And(Vec<Matcher>),
  Or(Vec<Matcher>),
}

pub struct MatcherWithPriority {
  pub matcher: Matcher,
  /// `-1` for `L:`, `1` for `R:`
  pub priority: i32,
}

impl Matcher {
  pub fn matches(&self, scopes: &[&str]) -> bool {
    match self {
      Matcher::Not(inner) => inner.as_ref().is_some_and(|m| !m.matches(scopes)),
      Matcher::Path(ids) => name_matcher(ids, scopes),
      Matcher::And(ms) => ms.iter().all(|m| m.matches(scopes)),
      Matcher::Or(ms) => ms.iter().any(|m| m.matches(scopes)),
    }
  }
}

fn scopes_are_matching(this_scope_name: &str, scope_name: &str) -> bool {
  if this_scope_name.is_empty() {
    return false;
  }
  if this_scope_name == scope_name {
    return true;
  }
  let len = scope_name.len();
  this_scope_name.len() > len && this_scope_name.starts_with(scope_name) && this_scope_name.as_bytes()[len] == b'.'
}

fn name_matcher(identifiers: &[String], scopes: &[&str]) -> bool {
  if scopes.len() < identifiers.len() {
    return false;
  }
  let mut last_index = 0;
  identifiers.iter().all(|identifier| {
    for (i, scope) in scopes.iter().enumerate().skip(last_index) {
      if scopes_are_matching(scope, identifier) {
        last_index = i + 1;
        return true;
      }
    }
    false
  })
}

fn is_word(b: u8) -> bool {
  b.is_ascii_alphanumeric() || b == b'_'
}

/// Tokens of `/([LR]:|[\w\.:][\w\.:\-]*|[\,\|\-\(\)])/g`
fn tokenize(input: &str) -> Vec<String> {
  let b = input.as_bytes();
  let mut out = Vec::new();
  let mut i = 0;
  while i < b.len() {
    let c = b[i];
    if (c == b'L' || c == b'R') && i + 1 < b.len() && b[i + 1] == b':' {
      out.push(input[i..i + 2].to_string());
      i += 2;
    } else if is_word(c) || c == b'.' || c == b':' {
      let start = i;
      i += 1;
      while i < b.len() && (is_word(b[i]) || b[i] == b'.' || b[i] == b':' || b[i] == b'-') {
        i += 1;
      }
      out.push(input[start..i].to_string());
    } else if matches!(c, b',' | b'|' | b'-' | b'(' | b')') {
      out.push(input[i..i + 1].to_string());
      i += 1;
    } else {
      i += 1;
    }
  }
  out
}

fn is_identifier(token: Option<&str>) -> bool {
  token.is_some_and(|t| t.bytes().any(|b| is_word(b) || b == b'.' || b == b':'))
}

struct Parser {
  tokens: Vec<String>,
  pos: usize,
}

impl Parser {
  fn token(&self) -> Option<&str> {
    self.tokens.get(self.pos).map(|s| s.as_str())
  }

  fn next(&mut self) {
    self.pos += 1;
  }

  fn parse_operand(&mut self) -> Option<Matcher> {
    if self.token() == Some("-") {
      self.next();
      let inner = self.parse_operand();
      return Some(Matcher::Not(inner.map(Box::new)));
    }
    if self.token() == Some("(") {
      self.next();
      let inner = self.parse_inner_expression();
      if self.token() == Some(")") {
        self.next();
      }
      return Some(inner);
    }
    if is_identifier(self.token()) {
      let mut ids = Vec::new();
      while is_identifier(self.token()) {
        ids.push(self.token().unwrap().to_string());
        self.next();
      }
      return Some(Matcher::Path(ids));
    }
    None
  }

  fn parse_conjunction(&mut self) -> Matcher {
    let mut ms = Vec::new();
    while let Some(m) = self.parse_operand() {
      ms.push(m);
    }
    Matcher::And(ms)
  }

  fn parse_inner_expression(&mut self) -> Matcher {
    let mut ms = vec![self.parse_conjunction()];
    while matches!(self.token(), Some("|") | Some(",")) {
      while matches!(self.token(), Some("|") | Some(",")) {
        self.next();
      }
      ms.push(self.parse_conjunction());
    }
    Matcher::Or(ms)
  }
}

pub fn create_matchers(selector: &str) -> Vec<MatcherWithPriority> {
  let mut p = Parser {
    tokens: tokenize(selector),
    pos: 0,
  };
  let mut results = Vec::new();
  while p.token().is_some() {
    let mut priority = 0;
    if let Some(t) = p.token() {
      if t.len() == 2 && t.as_bytes()[1] == b':' {
        match t.as_bytes()[0] {
          b'R' => priority = 1,
          b'L' => priority = -1,
          _ => {}
        }
        p.next();
      }
    }
    let matcher = p.parse_conjunction();
    results.push(MatcherWithPriority { matcher, priority });
    if p.token() != Some(",") {
      break;
    }
    p.next();
  }
  results
}

#[cfg(test)]
mod tests {
  use super::*;

  fn check(selector: &str, scopes: &[&str]) -> bool {
    create_matchers(selector)[0].matcher.matches(scopes)
  }

  #[test]
  fn selectors() {
    assert!(check("foo", &["foo"]));
    assert!(check("foo", &["foo.bar"]));
    assert!(!check("foo", &["foobar"]));
    assert!(check("foo bar", &["foo", "x", "bar.baz"]));
    assert!(!check("foo bar", &["bar", "foo"]));
    assert!(check("foo - bar", &["foo"]));
    assert!(!check("foo - bar", &["foo", "bar"]));
    assert!(check("(foo | bar)", &["bar"]));
    assert!(check("source.ts -comment -string", &["source.ts", "meta"]));
    let ms = create_matchers("L:text.html.markdown - (comment | string), R:source.js");
    assert_eq!(ms.len(), 2);
    assert_eq!(ms[0].priority, -1);
    assert_eq!(ms[1].priority, 1);
    assert!(ms[0].matcher.matches(&["text.html.markdown", "meta"]));
    assert!(!ms[0].matcher.matches(&["text.html.markdown", "comment.line"]));
  }
}
