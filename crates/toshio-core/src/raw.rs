//! TextMate grammars as parsed from JSON, with the JavaScript truthiness rules
//! vscode-textmate applies when reading them.

use std::rc::Rc;

use rustc_hash::FxHashMap;
use serde_json::{Map, Value};

/// Identity of a rule object within one parsed grammar
pub type NodeId = u32;
/// The grammar object itself, used as a rule by injection grammars
pub const GRAMMAR_NODE: NodeId = 0;
/// The `$self` rule vscode-textmate synthesizes for each grammar
pub const SELF_NODE: NodeId = 1;

#[derive(Default)]
pub struct RawRule {
  pub id: NodeId,
  pub include: Option<String>,
  pub name: Option<String>,
  pub content_name: Option<String>,
  pub match_: Option<String>,
  /// Unlike the other regexes, an empty `begin` still makes a begin/end rule
  pub begin: Option<String>,
  pub end: Option<String>,
  pub while_: Option<String>,
  pub captures: Option<Rc<RawCaptures>>,
  pub begin_captures: Option<Rc<RawCaptures>>,
  pub end_captures: Option<Rc<RawCaptures>>,
  pub while_captures: Option<Rc<RawCaptures>>,
  pub patterns: Option<Rc<[Rc<RawRule>]>>,
  pub repository: Option<Rc<RawRepository>>,
  pub apply_end_pattern_last: bool,
}

/// Capture rules in object key order, with the index `parseInt` gives each key
pub struct RawCaptures {
  pub entries: Vec<(Option<u32>, Rc<RawRule>)>,
}

pub type RawRepository = FxHashMap<String, Rc<RawRule>>;

pub struct RawGrammar {
  pub scope_name: String,
  pub grammar_rule: Rc<RawRule>,
  pub self_rule: Rc<RawRule>,
  pub repository: Rc<RawRepository>,
  pub injections: Vec<(String, Rc<RawRule>)>,
  pub injection_selector: Option<String>,
}

fn truthy(v: &Value) -> bool {
  match v {
    Value::Null => false,
    Value::Bool(b) => *b,
    Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
    Value::String(s) => !s.is_empty(),
    Value::Array(_) | Value::Object(_) => true,
  }
}

/// A string field read with `if (field)`
fn truthy_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
  match obj.get(key) {
    Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
    _ => None,
  }
}

/// `parseInt(key, 10)` when it yields a non-negative integer
fn js_parse_int(key: &str) -> Option<u32> {
  let t = key.trim_start();
  let t = t.strip_prefix('+').unwrap_or(t);
  let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
  if digits == 0 {
    return None;
  }
  t[..digits].parse::<u64>().ok().map(|n| n.min(u32::MAX as u64) as u32)
}

struct Builder {
  next_id: NodeId,
}

impl Builder {
  fn id(&mut self) -> NodeId {
    let id = self.next_id;
    self.next_id += 1;
    id
  }

  fn rule(&mut self, v: &Value) -> Rc<RawRule> {
    let id = self.id();
    let Value::Object(obj) = v else {
      return Rc::new(RawRule {
        id,
        ..Default::default()
      });
    };
    Rc::new(RawRule {
      id,
      include: truthy_str(obj, "include"),
      name: truthy_str(obj, "name"),
      content_name: truthy_str(obj, "contentName"),
      match_: truthy_str(obj, "match"),
      begin: match obj.get("begin") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
      },
      end: truthy_str(obj, "end"),
      while_: truthy_str(obj, "while"),
      captures: self.captures(obj.get("captures")),
      begin_captures: self.captures(obj.get("beginCaptures")),
      end_captures: self.captures(obj.get("endCaptures")),
      while_captures: self.captures(obj.get("whileCaptures")),
      patterns: self.patterns(obj.get("patterns")),
      repository: self.repository(obj.get("repository")),
      apply_end_pattern_last: obj.get("applyEndPatternLast").is_some_and(truthy),
    })
  }

  fn patterns(&mut self, v: Option<&Value>) -> Option<Rc<[Rc<RawRule>]>> {
    match v {
      Some(Value::Array(items)) => Some(items.iter().map(|i| self.rule(i)).collect()),
      _ => None,
    }
  }

  fn captures(&mut self, v: Option<&Value>) -> Option<Rc<RawCaptures>> {
    match v {
      Some(Value::Object(obj)) => {
        let entries = obj
          .iter()
          .filter(|(k, _)| k.as_str() != "$vscodeTextmateLocation")
          .map(|(k, v)| (js_parse_int(k), self.rule(v)))
          .collect();
        Some(Rc::new(RawCaptures { entries }))
      }
      // `for...in` over an array visits its indices
      Some(Value::Array(items)) => {
        let entries = items
          .iter()
          .enumerate()
          .map(|(i, v)| (Some(i as u32), self.rule(v)))
          .collect();
        Some(Rc::new(RawCaptures { entries }))
      }
      _ => None,
    }
  }

  fn repository(&mut self, v: Option<&Value>) -> Option<Rc<RawRepository>> {
    match v {
      Some(Value::Object(obj)) => {
        let mut map = FxHashMap::default();
        for (k, v) in obj {
          if k == "$vscodeTextmateLocation" {
            continue;
          }
          let rule = self.rule(v);
          map.insert(k.clone(), rule);
        }
        Some(Rc::new(map))
      }
      _ => None,
    }
  }
}

impl RawGrammar {
  pub fn from_json(json: &str) -> Result<RawGrammar, String> {
    let value: Value = serde_json::from_str(json).map_err(|e| format!("Invalid grammar JSON: {e}"))?;
    RawGrammar::from_value(&value)
  }

  pub fn from_value(value: &Value) -> Result<RawGrammar, String> {
    let Value::Object(obj) = value else {
      return Err("Grammar must be an object".into());
    };
    let scope_name = match obj.get("scopeName") {
      Some(Value::String(s)) => s.clone(),
      _ => String::new(),
    };
    let mut b = Builder { next_id: SELF_NODE + 1 };
    let patterns = b.patterns(obj.get("patterns"));
    let repository = b.repository(obj.get("repository")).unwrap_or_default();
    let injections = match obj.get("injections") {
      Some(Value::Object(inj)) => inj
        .iter()
        .filter(|(k, _)| k.as_str() != "$vscodeTextmateLocation")
        .map(|(k, v)| (k.clone(), b.rule(v)))
        .collect(),
      _ => Vec::new(),
    };
    let grammar_rule = Rc::new(RawRule {
      id: GRAMMAR_NODE,
      include: truthy_str(obj, "include"),
      name: truthy_str(obj, "name"),
      content_name: truthy_str(obj, "contentName"),
      patterns: patterns.clone(),
      repository: Some(repository.clone()),
      ..Default::default()
    });
    let self_rule = Rc::new(RawRule {
      id: SELF_NODE,
      name: if scope_name.is_empty() {
        None
      } else {
        Some(scope_name.clone())
      },
      patterns,
      ..Default::default()
    });
    Ok(RawGrammar {
      scope_name,
      grammar_rule,
      self_rule,
      repository,
      injections,
      injection_selector: truthy_str(obj, "injectionSelector"),
    })
  }
}

pub enum IncludeReference<'a> {
  Base,
  SelfRef,
  Relative(&'a str),
  TopLevel(&'a str),
  TopLevelRepository(&'a str, &'a str),
}

pub fn parse_include(include: &str) -> IncludeReference<'_> {
  if include == "$base" {
    return IncludeReference::Base;
  }
  if include == "$self" {
    return IncludeReference::SelfRef;
  }
  match include.find('#') {
    None => IncludeReference::TopLevel(include),
    Some(0) => IncludeReference::Relative(&include[1..]),
    Some(i) => IncludeReference::TopLevelRepository(&include[..i], &include[i + 1..]),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_int_like_js() {
    assert_eq!(js_parse_int("12"), Some(12));
    assert_eq!(js_parse_int(" 3abc"), Some(3));
    assert_eq!(js_parse_int("abc"), None);
    assert_eq!(js_parse_int("-1"), None);
  }

  #[test]
  fn reads_truthiness() {
    let g = RawGrammar::from_json(
      r#"{"scopeName":"source.x","patterns":[{"match":"","begin":"","end":"","name":"a","applyEndPatternLast":1}]}"#,
    )
    .unwrap();
    let p = &g.self_rule.patterns.as_ref().unwrap()[0];
    assert!(p.match_.is_none());
    assert_eq!(p.begin.as_deref(), Some(""));
    assert!(p.end.is_none());
    assert!(p.apply_end_pattern_last);
  }
}
