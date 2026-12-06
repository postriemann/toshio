//! TextMate themes (`theme.ts` in vscode-textmate).

use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

use rustc_hash::FxHashMap;
use serde_json::Value;

use crate::metadata::FONT_STYLE_NOT_SET;
use crate::scope::{PathId, ScopeId, Scopes, NO_PATH};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StyleAttributes {
  pub font_style: i32,
  pub foreground: u32,
  pub background: u32,
}

struct ParsedThemeRule {
  scope: String,
  parent_scopes: Option<Vec<String>>,
  index: usize,
  font_style: i32,
  foreground: Option<String>,
  background: Option<String>,
}

fn is_valid_hex_color(hex: &str) -> bool {
  let b = hex.as_bytes();
  b.first() == Some(&b'#') && matches!(b.len() - 1, 3 | 4 | 6 | 8) && b[1..].iter().all(|c| c.is_ascii_hexdigit())
}

fn parse_theme(source: &Value) -> Vec<ParsedThemeRule> {
  let Some(Value::Array(settings)) = source.get("settings") else {
    return Vec::new();
  };
  let mut result = Vec::new();
  for (i, entry) in settings.iter().enumerate() {
    let Some(entry_settings) = entry
      .get("settings")
      .filter(|s| !matches!(s, Value::Null | Value::Bool(false)))
    else {
      continue;
    };
    let scopes: Vec<String> = match entry.get("scope") {
      Some(Value::String(s)) => s
        .trim_start_matches(',')
        .trim_end_matches(',')
        .split(',')
        .map(String::from)
        .collect(),
      Some(Value::Array(a)) => a.iter().map(|v| v.as_str().unwrap_or("").to_string()).collect(),
      _ => vec![String::new()],
    };
    let mut font_style = FONT_STYLE_NOT_SET;
    if let Some(Value::String(fs)) = entry_settings.get("fontStyle") {
      font_style = 0;
      for segment in fs.split(' ') {
        match segment {
          "italic" => font_style |= 1,
          "bold" => font_style |= 2,
          "underline" => font_style |= 4,
          "strikethrough" => font_style |= 8,
          _ => {}
        }
      }
    }
    let color = |key: &str| match entry_settings.get(key) {
      Some(Value::String(c)) if is_valid_hex_color(c) => Some(c.clone()),
      _ => None,
    };
    let foreground = color("foreground");
    let background = color("background");
    for scope in scopes {
      let segments: Vec<&str> = scope.trim().split(' ').collect();
      let last = segments[segments.len() - 1].to_string();
      let parent_scopes = if segments.len() > 1 {
        Some(
          segments[..segments.len() - 1]
            .iter()
            .rev()
            .map(|s| s.to_string())
            .collect(),
        )
      } else {
        None
      };
      result.push(ParsedThemeRule {
        scope: last,
        parent_scopes,
        index: i,
        font_style,
        foreground: foreground.clone(),
        background: background.clone(),
      });
    }
  }
  result
}

fn str_arr_cmp(a: &Option<Vec<String>>, b: &Option<Vec<String>>) -> Ordering {
  match (a, b) {
    (None, None) => Ordering::Equal,
    (None, Some(_)) => Ordering::Less,
    (Some(_), None) => Ordering::Greater,
    (Some(a), Some(b)) => {
      if a.len() == b.len() {
        for (x, y) in a.iter().zip(b) {
          let r = x.cmp(y);
          if r != Ordering::Equal {
            return r;
          }
        }
        Ordering::Equal
      } else {
        a.len().cmp(&b.len())
      }
    }
  }
}

struct ColorMap {
  id2color: Vec<String>,
  color2id: FxHashMap<String, u32>,
}

impl ColorMap {
  fn get_id(&mut self, color: Option<&str>) -> u32 {
    let Some(color) = color else { return 0 };
    let color = color.to_uppercase();
    if let Some(&id) = self.color2id.get(&color) {
      return id;
    }
    let id = self.id2color.len() as u32;
    self.color2id.insert(color.clone(), id);
    self.id2color.push(color);
    id
  }
}

#[derive(Clone)]
struct TrieRule {
  scope_depth: u32,
  parent_scopes: Rc<[String]>,
  font_style: i32,
  foreground: u32,
  background: u32,
}

impl TrieRule {
  fn accept_overwrite(&mut self, scope_depth: u32, font_style: i32, foreground: u32, background: u32) {
    if self.scope_depth <= scope_depth {
      self.scope_depth = scope_depth;
    }
    if font_style != FONT_STYLE_NOT_SET {
      self.font_style = font_style;
    }
    if foreground != 0 {
      self.foreground = foreground;
    }
    if background != 0 {
      self.background = background;
    }
  }
}

fn cmp_by_specificity(a: &TrieRule, b: &TrieRule) -> Ordering {
  if a.scope_depth != b.scope_depth {
    return b.scope_depth.cmp(&a.scope_depth);
  }
  let (mut ai, mut bi) = (0, 0);
  loop {
    if a.parent_scopes.get(ai).map(|s| s.as_str()) == Some(">") {
      ai += 1;
    }
    if b.parent_scopes.get(bi).map(|s| s.as_str()) == Some(">") {
      bi += 1;
    }
    if ai >= a.parent_scopes.len() || bi >= b.parent_scopes.len() {
      break;
    }
    let diff = b.parent_scopes[bi].len() as i64 - a.parent_scopes[ai].len() as i64;
    if diff != 0 {
      return diff.cmp(&0);
    }
    ai += 1;
    bi += 1;
  }
  (b.parent_scopes.len() as i64 - a.parent_scopes.len() as i64).cmp(&0)
}

struct TrieElement {
  main_rule: TrieRule,
  rules_with_parent_scopes: Vec<TrieRule>,
  children: FxHashMap<String, TrieElement>,
}

impl TrieElement {
  fn match_scope(&self, scope: &str) -> Vec<TrieRule> {
    if !scope.is_empty() {
      let (head, tail) = match scope.find('.') {
        None => (scope, ""),
        Some(i) => (&scope[..i], &scope[i + 1..]),
      };
      if let Some(child) = self.children.get(head) {
        return child.match_scope(tail);
      }
    }
    let mut rules: Vec<TrieRule> = self.rules_with_parent_scopes.clone();
    rules.push(self.main_rule.clone());
    rules.sort_by(cmp_by_specificity);
    rules
  }

  fn insert(
    &mut self,
    scope_depth: u32,
    scope: &str,
    parent_scopes: &Option<Rc<[String]>>,
    font_style: i32,
    fg: u32,
    bg: u32,
  ) {
    if scope.is_empty() {
      self.do_insert_here(scope_depth, parent_scopes, font_style, fg, bg);
      return;
    }
    let (head, tail) = match scope.find('.') {
      None => (scope, ""),
      Some(i) => (&scope[..i], &scope[i + 1..]),
    };
    if !self.children.contains_key(head) {
      let child = TrieElement {
        main_rule: self.main_rule.clone(),
        rules_with_parent_scopes: self.rules_with_parent_scopes.clone(),
        children: FxHashMap::default(),
      };
      self.children.insert(head.to_string(), child);
    }
    self
      .children
      .get_mut(head)
      .unwrap()
      .insert(scope_depth + 1, tail, parent_scopes, font_style, fg, bg);
  }

  fn do_insert_here(
    &mut self,
    scope_depth: u32,
    parent_scopes: &Option<Rc<[String]>>,
    mut font_style: i32,
    mut fg: u32,
    mut bg: u32,
  ) {
    let Some(parent_scopes) = parent_scopes else {
      self.main_rule.accept_overwrite(scope_depth, font_style, fg, bg);
      return;
    };
    for rule in self.rules_with_parent_scopes.iter_mut() {
      if rule.parent_scopes[..] == parent_scopes[..] {
        rule.accept_overwrite(scope_depth, font_style, fg, bg);
        return;
      }
    }
    if font_style == FONT_STYLE_NOT_SET {
      font_style = self.main_rule.font_style;
    }
    if fg == 0 {
      fg = self.main_rule.foreground;
    }
    if bg == 0 {
      bg = self.main_rule.background;
    }
    self.rules_with_parent_scopes.push(TrieRule {
      scope_depth,
      parent_scopes: parent_scopes.clone(),
      font_style,
      foreground: fg,
      background: bg,
    });
  }
}

pub struct Theme {
  /// Index 0 is unused, as in vscode-textmate (a hole in its array)
  color_map: Vec<String>,
  defaults: StyleAttributes,
  root: TrieElement,
  match_cache: RefCell<FxHashMap<ScopeId, Rc<[TrieRule]>>>,
}

fn matches_scope(scope_name: &str, pattern: &str) -> bool {
  pattern == scope_name || (scope_name.starts_with(pattern) && scope_name.as_bytes().get(pattern.len()) == Some(&b'.'))
}

fn path_matches_parent_scopes(scopes: &Scopes, mut path: PathId, parent_scopes: &[String]) -> bool {
  if parent_scopes.is_empty() {
    return true;
  }
  let mut index = 0;
  while index < parent_scopes.len() {
    let mut pattern = parent_scopes[index].as_str();
    let mut must_match = false;
    if pattern == ">" {
      if index == parent_scopes.len() - 1 {
        return false;
      }
      index += 1;
      pattern = parent_scopes[index].as_str();
      must_match = true;
    }
    while path != NO_PATH {
      if matches_scope(scopes.name(scopes.node(path).scope), pattern) {
        break;
      }
      if must_match {
        return false;
      }
      path = scopes.node(path).parent;
    }
    if path == NO_PATH {
      return false;
    }
    path = scopes.node(path).parent;
    index += 1;
  }
  true
}

impl Theme {
  pub fn from_json(json: &str) -> Result<Theme, String> {
    let value: Value = serde_json::from_str(json).map_err(|e| format!("Invalid theme JSON: {e}"))?;
    Ok(Theme::from_value(&value))
  }

  pub fn from_value(value: &Value) -> Theme {
    let mut rules = parse_theme(value);
    rules.sort_by(|a, b| {
      a.scope
        .cmp(&b.scope)
        .then_with(|| str_arr_cmp(&a.parent_scopes, &b.parent_scopes))
        .then_with(|| a.index.cmp(&b.index))
    });

    let mut default_font_style = 0;
    let mut default_fg = "#000000".to_string();
    let mut default_bg = "#ffffff".to_string();
    let mut start = 0;
    while start < rules.len() && rules[start].scope.is_empty() {
      let r = &rules[start];
      if r.font_style != FONT_STYLE_NOT_SET {
        default_font_style = r.font_style;
      }
      if let Some(fg) = &r.foreground {
        default_fg = fg.clone();
      }
      if let Some(bg) = &r.background {
        default_bg = bg.clone();
      }
      start += 1;
    }

    let mut color_map = ColorMap {
      id2color: vec![String::new()],
      color2id: FxHashMap::default(),
    };
    let defaults = StyleAttributes {
      font_style: default_font_style,
      foreground: color_map.get_id(Some(&default_fg)),
      background: color_map.get_id(Some(&default_bg)),
    };

    let empty: Rc<[String]> = Rc::from(Vec::new());
    let mut root = TrieElement {
      main_rule: TrieRule {
        scope_depth: 0,
        parent_scopes: empty,
        font_style: FONT_STYLE_NOT_SET,
        foreground: 0,
        background: 0,
      },
      rules_with_parent_scopes: Vec::new(),
      children: FxHashMap::default(),
    };
    for r in &rules[start..] {
      let fg = color_map.get_id(r.foreground.as_deref());
      let bg = color_map.get_id(r.background.as_deref());
      let parents: Option<Rc<[String]>> = r.parent_scopes.as_ref().map(|p| Rc::from(p.clone()));
      root.insert(0, &r.scope, &parents, r.font_style, fg, bg);
    }

    Theme {
      color_map: color_map.id2color,
      defaults,
      root,
      match_cache: RefCell::default(),
    }
  }

  pub fn color_map(&self) -> &[String] {
    &self.color_map
  }

  pub fn defaults(&self) -> StyleAttributes {
    self.defaults
  }

  /// `Theme.match()` for the scope path ending at `path`
  pub fn match_path(&self, scopes: &Scopes, path: PathId) -> Option<StyleAttributes> {
    let node = scopes.node(path);
    let rules = {
      let mut cache = self.match_cache.borrow_mut();
      cache
        .entry(node.scope)
        .or_insert_with(|| Rc::from(self.root.match_scope(scopes.name(node.scope))))
        .clone()
    };
    rules
      .iter()
      .find(|r| path_matches_parent_scopes(scopes, node.parent, &r.parent_scopes))
      .map(|r| StyleAttributes {
        font_style: r.font_style,
        foreground: r.foreground,
        background: r.background,
      })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn matches_rules() {
    let theme = Theme::from_json(
      r##"{"settings":[
        {"settings":{"foreground":"#aaaaaa","background":"#000000"}},
        {"scope":"keyword","settings":{"foreground":"#ff0000","fontStyle":"bold"}},
        {"scope":"keyword.control","settings":{"foreground":"#00ff00"}},
        {"scope":"string keyword","settings":{"fontStyle":"italic"}}
      ]}"##,
    )
    .unwrap();
    assert_eq!(theme.color_map(), &["", "#AAAAAA", "#000000", "#FF0000", "#00FF00"]);
    let mut scopes = Scopes::default();
    let src = scopes.intern("source");
    let kw = scopes.intern("keyword.control.ts");
    let st = scopes.intern("string");
    let root = scopes.root(src, true);
    let k = scopes.push(root, kw);
    let m = theme.match_path(&scopes, k).unwrap();
    assert_eq!(
      m,
      StyleAttributes {
        font_style: 2,
        foreground: 4,
        background: 0
      }
    );
    // A deeper scope match beats a parent scope match
    let s = scopes.push(root, st);
    let sk = scopes.push(s, kw);
    assert_eq!(theme.match_path(&scopes, sk).unwrap().font_style, 2);
    let other = scopes.intern("keyword.other");
    let so = scopes.push(s, other);
    assert_eq!(
      theme.match_path(&scopes, so).unwrap(),
      StyleAttributes {
        font_style: 1,
        foreground: 3,
        background: 0
      }
    );
    assert_eq!(
      theme.match_path(&scopes, root),
      Some(StyleAttributes {
        font_style: FONT_STYLE_NOT_SET,
        foreground: 0,
        background: 0
      })
    );
  }
}
