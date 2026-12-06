//! Grammars and line tokenization (`grammar.ts` and `tokenizeString.ts` in vscode-textmate).
//!
//! Tokenization produces, per token, the scope path it is in. Scanning doesn't depend
//! on the theme; token attributes are computed per theme afterwards and cached by path.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use rustc_hash::FxHashMap;

use crate::matcher::{create_matchers, Matcher};
use crate::metadata::{self, TOKEN_TYPE_NOT_SET};
use crate::onig::{OnigError, OnigStr, RegexCache};
use crate::prefilter::ByteIndex;
use crate::raw::{parse_include, IncludeReference, NodeId, RawCaptures, RawGrammar, RawRepository, RawRule};
use crate::rule::{
  CompiledRule, RegExpSource, RegExpSourceList, Rule, RuleId, RuleKind, RuleName, END_RULE_ID, WHILE_RULE_ID,
};
use crate::scope::{PathId, Scopes, NO_PATH};
use crate::theme::Theme;

pub type GrammarMap = FxHashMap<String, Rc<RawGrammar>>;

/// A state of the tokenizer, linked to the state below it (`StateStackImpl`)
pub struct StateStack {
  pub parent: Option<Rc<StateStack>>,
  pub rule_id: RuleId,
  /// Position on the current line where this state was pushed; meaningless across lines
  enter_pos: Cell<i32>,
  /// Anchor position when this state was pushed; meaningless across lines
  anchor_pos: Cell<i32>,
  pub begin_rule_captured_eol: bool,
  pub end_rule: Option<Rc<[u8]>>,
  pub name_scopes: PathId,
  pub content_name_scopes: PathId,
  pub depth: u32,
}

impl StateStack {
  #[allow(clippy::too_many_arguments)]
  fn push(
    self: &Rc<Self>,
    rule_id: RuleId,
    enter_pos: i32,
    anchor_pos: i32,
    begin_rule_captured_eol: bool,
    end_rule: Option<Rc<[u8]>>,
    name_scopes: PathId,
    content_name_scopes: PathId,
  ) -> Rc<StateStack> {
    Rc::new(StateStack {
      parent: Some(self.clone()),
      rule_id,
      enter_pos: Cell::new(enter_pos),
      anchor_pos: Cell::new(anchor_pos),
      begin_rule_captured_eol,
      end_rule,
      name_scopes,
      content_name_scopes,
      depth: self.depth + 1,
    })
  }

  fn with_content_name_scopes(self: &Rc<Self>, content_name_scopes: PathId) -> Rc<StateStack> {
    if self.content_name_scopes == content_name_scopes {
      return self.clone();
    }
    Rc::new(StateStack {
      parent: self.parent.clone(),
      rule_id: self.rule_id,
      enter_pos: self.enter_pos.clone(),
      anchor_pos: self.anchor_pos.clone(),
      begin_rule_captured_eol: self.begin_rule_captured_eol,
      end_rule: self.end_rule.clone(),
      name_scopes: self.name_scopes,
      content_name_scopes,
      depth: self.depth,
    })
  }

  fn with_end_rule(self: &Rc<Self>, end_rule: Rc<[u8]>) -> Rc<StateStack> {
    if self.end_rule.as_ref() == Some(&end_rule) {
      return self.clone();
    }
    Rc::new(StateStack {
      parent: self.parent.clone(),
      rule_id: self.rule_id,
      enter_pos: self.enter_pos.clone(),
      anchor_pos: self.anchor_pos.clone(),
      begin_rule_captured_eol: self.begin_rule_captured_eol,
      end_rule: Some(end_rule),
      name_scopes: self.name_scopes,
      content_name_scopes: self.content_name_scopes,
      depth: self.depth,
    })
  }

  fn reset(&self) {
    let mut el = Some(self);
    while let Some(e) = el {
      e.enter_pos.set(-1);
      e.anchor_pos.set(-1);
      el = e.parent.as_deref();
    }
  }

  fn safe_pop(self: &Rc<Self>) -> Rc<StateStack> {
    self.parent.clone().unwrap_or_else(|| self.clone())
  }

  /// Used to detect endless loops
  fn has_same_rule_as(&self, other: &StateStack) -> bool {
    let mut el = Some(self);
    while let Some(e) = el {
      if e.enter_pos.get() != other.enter_pos.get() {
        break;
      }
      if e.rule_id == other.rule_id {
        return true;
      }
      el = e.parent.as_deref();
    }
    false
  }

  /// `StateStackImpl.equals`. Scope paths are canonical, so comparing the content
  /// path compares every scope name (attributes are a function of the path).
  pub fn equals(a: &Rc<StateStack>, b: &Rc<StateStack>) -> bool {
    if Rc::ptr_eq(a, b) {
      return true;
    }
    let (mut x, mut y) = (Some(a), Some(b));
    loop {
      match (x, y) {
        (None, None) => break,
        (Some(p), Some(q)) => {
          if Rc::ptr_eq(p, q) {
            break;
          }
          if p.depth != q.depth || p.rule_id != q.rule_id || p.end_rule != q.end_rule {
            return false;
          }
          x = p.parent.as_ref();
          y = q.parent.as_ref();
        }
        _ => return false,
      }
    }
    a.content_name_scopes == b.content_name_scopes
  }
}

pub struct BalancedBracketSelectors {
  balanced: Vec<Matcher>,
  unbalanced: Vec<Matcher>,
  allow_any: bool,
}

impl BalancedBracketSelectors {
  pub fn new(balanced: &[String], unbalanced: &[String]) -> Self {
    let mut allow_any = false;
    let mut b = Vec::new();
    for selector in balanced {
      if selector == "*" {
        allow_any = true;
        continue;
      }
      b.extend(create_matchers(selector).into_iter().map(|m| m.matcher));
    }
    let u = unbalanced
      .iter()
      .flat_map(|s| create_matchers(s).into_iter().map(|m| m.matcher))
      .collect();
    BalancedBracketSelectors {
      balanced: b,
      unbalanced: u,
      allow_any,
    }
  }

  pub fn matches_always(&self) -> bool {
    self.allow_any && self.unbalanced.is_empty()
  }

  pub fn matches_never(&self) -> bool {
    self.balanced.is_empty() && !self.allow_any
  }

  fn matches(&self, scopes: &[&str]) -> bool {
    if self.unbalanced.iter().any(|m| m.matches(scopes)) {
      return false;
    }
    if self.balanced.iter().any(|m| m.matches(scopes)) {
      return true;
    }
    self.allow_any
  }
}

struct Injection {
  matcher: Matcher,
  priority: i32,
  rule_id: RuleId,
}

/// A clone of a raw grammar (`initGrammar`). Rule identities are per clone.
struct Instance {
  raw: Rc<RawGrammar>,
  /// The instance whose `$self` is this instance's `$base`
  base: u32,
}

/// A repository in scope while compiling rules; rule-level repositories add layers
#[derive(Clone)]
struct Repo {
  /// The instance whose `$self` and `$base` the repository holds
  self_inst: u32,
  layers: Vec<(u32, Rc<RawRepository>)>,
}

impl Repo {
  fn top(inst: u32, raw: &RawGrammar) -> Repo {
    Repo {
      self_inst: inst,
      layers: vec![(inst, raw.repository.clone())],
    }
  }

  fn with(&self, owner: u32, layer: Rc<RawRepository>) -> Repo {
    let mut r = self.clone();
    r.layers.push((owner, layer));
    r
  }
}

#[derive(Clone, Copy)]
pub struct RawToken {
  pub start: u32,
  pub end: u32,
  pub path: PathId,
}

struct LineTokens {
  tokens: Vec<RawToken>,
  last_end: i64,
}

impl LineTokens {
  #[inline]
  fn produce(&mut self, stack: &StateStack, end: u32) {
    self.produce_from_scopes(stack.content_name_scopes, end);
  }

  #[inline]
  fn produce_from_scopes(&mut self, path: PathId, end: u32) {
    if self.last_end >= end as i64 {
      return;
    }
    self.tokens.push(RawToken {
      start: self.last_end.max(0) as u32,
      end,
      path,
    });
    self.last_end = end as i64;
  }

  /// `getResult` / `getBinaryResult`: drop the token of the appended `\n`
  fn finish(mut self, stack: &StateStack, line_length: u32) -> Vec<RawToken> {
    if self.tokens.last().is_some_and(|t| t.start + 1 == line_length) {
      self.tokens.pop();
    }
    if self.tokens.is_empty() {
      self.last_end = -1;
      self.produce(stack, line_length);
    }
    self.tokens
  }
}

pub struct LineResult {
  pub tokens: Vec<RawToken>,
  pub stack: Rc<StateStack>,
  pub stopped_early: bool,
}

struct MatchResult {
  captures: Vec<(u32, u32)>,
  rule_id: RuleId,
}

pub struct Grammar {
  instances: Vec<Instance>,
  included: FxHashMap<String, u32>,
  memo: FxHashMap<(u32, NodeId), RuleId>,
  rules: Vec<Rule>,
  root_id: RuleId,
  injections: Rc<[Injection]>,
  injection_scopes: Vec<String>,
  brackets: Option<BalancedBracketSelectors>,
  initial_language: u32,
  compiled: bool,
  bracket_cache: FxHashMap<PathId, bool>,
  injection_cache: FxHashMap<PathId, Rc<[bool]>>,
  attribute_caches: FxHashMap<u32, Vec<u64>>,
}

const ATTRIBUTES_SET: u64 = 1 << 32;

impl Grammar {
  pub fn new(
    raw: Rc<RawGrammar>,
    injection_scopes: Vec<String>,
    brackets: Option<BalancedBracketSelectors>,
    initial_language: u32,
  ) -> Grammar {
    Grammar {
      instances: vec![Instance { raw, base: 0 }],
      included: FxHashMap::default(),
      memo: FxHashMap::default(),
      rules: vec![Rule {
        name: None,
        content_name: None,
        kind: RuleKind::Pending,
      }],
      root_id: -1,
      injections: Rc::from(Vec::new()),
      injection_scopes,
      brackets,
      initial_language,
      compiled: false,
      bracket_cache: FxHashMap::default(),
      injection_cache: FxHashMap::default(),
      attribute_caches: FxHashMap::default(),
    }
  }

  pub fn scope_name(&self) -> &str {
    &self.instances[0].raw.scope_name
  }

  /// Compile the rules reachable from the root, as the first `tokenizeLine` does
  fn ensure_compiled(&mut self, scopes: &mut Scopes, raws: &GrammarMap) {
    if self.compiled {
      return;
    }
    self.compiled = true;
    let mut f = Factory { g: self, scopes, raws };
    let raw = f.g.instances[0].raw.clone();
    let repo = Repo::top(0, &raw);
    f.g.root_id = f.rule_id(&raw.self_rule, 0, &repo);
    let injections = f.collect_injections();
    self.injections = Rc::from(injections);
  }

  fn rule(&self, id: RuleId) -> &Rule {
    &self.rules[id as usize]
  }

  fn initial_stack(&self, scopes: &mut Scopes) -> Rc<StateStack> {
    let path = match &self.rule(self.root_id).name {
      Some(name) => {
        let id = scopes.intern(&name.raw);
        scopes.root(id, true)
      }
      None => {
        let id = scopes.intern("unknown");
        scopes.root(id, false)
      }
    };
    Rc::new(StateStack {
      parent: None,
      rule_id: self.root_id,
      enter_pos: Cell::new(-1),
      anchor_pos: Cell::new(-1),
      begin_rule_captured_eol: false,
      end_rule: None,
      name_scopes: path,
      content_name_scopes: path,
      depth: 1,
    })
  }

  /// Tokenize one line (without its line break), continuing from `prev`
  pub fn tokenize_line(
    &mut self,
    scopes: &mut Scopes,
    cache: &mut RegexCache,
    raws: &GrammarMap,
    line: &[u8],
    prev: Option<&Rc<StateStack>>,
    time_limit: u32,
  ) -> Result<LineResult, OnigError> {
    self.ensure_compiled(scopes, raws);
    let (stack, is_first_line) = match prev {
      None => (self.initial_stack(scopes), true),
      Some(s) => {
        s.reset();
        (s.clone(), false)
      }
    };
    let index = ByteIndex::new(line);
    let s = OnigStr::with_index(line, &index);
    let mut tokens = LineTokens {
      tokens: Vec::new(),
      last_end: 0,
    };
    let mut t = Tokenizer { g: self, scopes, cache };
    let (stack, stopped_early) = t.tokenize_string(s, is_first_line, 0, stack, &mut tokens, true, time_limit)?;
    let tokens = tokens.finish(&stack, line.len() as u32);
    Ok(LineResult {
      tokens,
      stack,
      stopped_early,
    })
  }

  /// Token attributes of a scope path under `theme` (`AttributedScopeStack.tokenAttributes`)
  pub fn attributes(&mut self, scopes: &Scopes, theme_id: u32, theme: &Theme, path: PathId) -> u32 {
    let defaults = theme.defaults();
    let default_attributes = metadata::set(
      0,
      self.initial_language,
      TOKEN_TYPE_NOT_SET,
      None,
      defaults.font_style,
      defaults.foreground,
      defaults.background,
    );
    let cache = self.attribute_caches.entry(theme_id).or_default();
    if cache.len() < scopes.node_count() {
      cache.resize(scopes.node_count(), 0);
    }
    let mut pending = Vec::new();
    let mut p = path;
    let mut attributes = default_attributes;
    while p != NO_PATH {
      let c = cache[p as usize];
      if c & ATTRIBUTES_SET != 0 {
        attributes = c as u32;
        break;
      }
      pending.push(p);
      p = scopes.node(p).parent;
    }
    for &p in pending.iter().rev() {
      let node = scopes.node(p);
      attributes = if node.lookup {
        let style = theme.match_path(scopes, p);
        metadata::set(
          attributes,
          0,
          metadata::standard_token_type(scopes.name(node.scope)),
          None,
          style.map_or(metadata::FONT_STYLE_NOT_SET, |s| s.font_style),
          style.map_or(0, |s| s.foreground),
          style.map_or(0, |s| s.background),
        )
      } else {
        default_attributes
      };
      cache[p as usize] = attributes as u64 | ATTRIBUTES_SET;
    }
    attributes
  }

  /// Attributes of a binary token, with the balanced bracket bit (`LineTokens.produceFromScopes`)
  pub fn token_metadata(&mut self, scopes: &Scopes, theme_id: u32, theme: &Theme, path: PathId) -> u32 {
    let attributes = self.attributes(scopes, theme_id, theme, path);
    let brackets = match &self.brackets {
      None => false,
      Some(b) if b.matches_always() => true,
      Some(b) if b.matches_never() => false,
      Some(b) => *self
        .bracket_cache
        .entry(path)
        .or_insert_with(|| b.matches(&scopes.names_of(path))),
    };
    if brackets {
      metadata::set(
        attributes,
        0,
        TOKEN_TYPE_NOT_SET,
        Some(true),
        metadata::FONT_STYLE_NOT_SET,
        0,
        0,
      )
    } else {
      attributes
    }
  }
}

struct Factory<'a> {
  g: &'a mut Grammar,
  scopes: &'a mut Scopes,
  raws: &'a GrammarMap,
}

impl Factory<'_> {
  fn register(&mut self) -> RuleId {
    self.g.rules.push(Rule {
      name: None,
      content_name: None,
      kind: RuleKind::Pending,
    });
    (self.g.rules.len() - 1) as RuleId
  }

  fn name(&mut self, name: &Option<String>) -> Option<RuleName> {
    name.as_ref().map(|n| RuleName::new(n, self.scopes))
  }

  fn lookup(&self, repo: &Repo, name: &str) -> Option<(u32, Rc<RawRule>)> {
    if name == "$self" {
      return Some((
        repo.self_inst,
        self.g.instances[repo.self_inst as usize].raw.self_rule.clone(),
      ));
    }
    if name == "$base" {
      let base = self.g.instances[repo.self_inst as usize].base;
      return Some((base, self.g.instances[base as usize].raw.self_rule.clone()));
    }
    repo
      .layers
      .iter()
      .rev()
      .find_map(|(owner, layer)| layer.get(name).map(|r| (*owner, r.clone())))
  }

  /// `getExternalGrammar`: a clone of another grammar, created on first reference
  fn external(&mut self, scope_name: &str, repo: Option<&Repo>) -> Option<u32> {
    if let Some(&i) = self.g.included.get(scope_name) {
      return Some(i);
    }
    let raw = self.raws.get(scope_name)?.clone();
    let id = self.g.instances.len() as u32;
    let base = match repo {
      Some(r) => self.g.instances[r.self_inst as usize].base,
      None => id,
    };
    self.g.instances.push(Instance { raw, base });
    self.g.included.insert(scope_name.to_string(), id);
    Some(id)
  }

  /// `RuleFactory.getCompiledRuleId`
  fn rule_id(&mut self, desc: &Rc<RawRule>, owner: u32, repo: &Repo) -> RuleId {
    if let Some(&id) = self.g.memo.get(&(owner, desc.id)) {
      return id;
    }
    let id = self.register();
    self.g.memo.insert((owner, desc.id), id);

    let rule = if let Some(m) = &desc.match_ {
      let captures = self.captures(desc.captures.as_ref(), owner, repo);
      Rule {
        name: self.name(&desc.name),
        content_name: None,
        kind: RuleKind::Match {
          regex: RegExpSource::new(m.as_bytes(), id),
          captures,
          list: None,
        },
      }
    } else if let Some(begin) = &desc.begin {
      if let Some(while_) = &desc.while_ {
        let begin_captures = self.captures(desc.begin_captures.as_ref().or(desc.captures.as_ref()), owner, repo);
        let while_captures = self.captures(desc.while_captures.as_ref().or(desc.captures.as_ref()), owner, repo);
        let (patterns, has_missing_patterns) = self.optional_patterns(&desc.patterns, owner, repo);
        Rule {
          name: self.name(&desc.name),
          content_name: self.name(&desc.content_name),
          kind: RuleKind::BeginWhile {
            begin: RegExpSource::new(begin.as_bytes(), id),
            begin_captures,
            while_: RegExpSource::new(while_.as_bytes(), WHILE_RULE_ID),
            while_captures,
            patterns,
            has_missing_patterns,
            list: None,
            while_list: None,
          },
        }
      } else {
        let begin_captures = self.captures(desc.begin_captures.as_ref().or(desc.captures.as_ref()), owner, repo);
        let end_captures = self.captures(desc.end_captures.as_ref().or(desc.captures.as_ref()), owner, repo);
        let (patterns, has_missing_patterns) = self.optional_patterns(&desc.patterns, owner, repo);
        let end = desc.end.as_deref().unwrap_or("\u{FFFF}");
        Rule {
          name: self.name(&desc.name),
          content_name: self.name(&desc.content_name),
          kind: RuleKind::BeginEnd {
            begin: RegExpSource::new(begin.as_bytes(), id),
            begin_captures,
            end: RegExpSource::new(end.as_bytes(), END_RULE_ID),
            end_captures,
            apply_end_pattern_last: desc.apply_end_pattern_last,
            patterns,
            has_missing_patterns,
            list: None,
          },
        }
      }
    } else {
      let repo = match &desc.repository {
        Some(r) => repo.with(owner, r.clone()),
        None => repo.clone(),
      };
      let (patterns, has_missing_patterns) = match (&desc.patterns, &desc.include) {
        (Some(p), _) => self.patterns(p, owner, &repo),
        (None, Some(include)) => {
          let synthetic = Rc::new(RawRule {
            id: NodeId::MAX,
            include: Some(include.clone()),
            ..Default::default()
          });
          self.patterns(&[synthetic], owner, &repo)
        }
        (None, None) => (Rc::from(Vec::new()), false),
      };
      Rule {
        name: self.name(&desc.name),
        content_name: self.name(&desc.content_name),
        kind: RuleKind::IncludeOnly {
          patterns,
          has_missing_patterns,
          list: None,
        },
      }
    };
    self.g.rules[id as usize] = rule;
    id
  }

  /// `RuleFactory._compileCaptures`: capture rule ids by group, `0` for none
  fn captures(&mut self, captures: Option<&Rc<RawCaptures>>, owner: u32, repo: &Repo) -> Rc<[RuleId]> {
    let Some(captures) = captures else {
      return Rc::from(Vec::new());
    };
    let max = captures.entries.iter().filter_map(|(i, _)| *i).max().unwrap_or(0);
    let mut r = vec![0; max as usize + 1];
    for (index, capture) in &captures.entries {
      let retokenize = if capture.patterns.is_some() {
        self.rule_id(capture, owner, repo)
      } else {
        0
      };
      let id = self.register();
      self.g.rules[id as usize] = Rule {
        name: self.name(&capture.name),
        content_name: self.name(&capture.content_name),
        kind: RuleKind::Capture { retokenize },
      };
      if let Some(i) = index {
        r[*i as usize] = id;
      }
    }
    Rc::from(r)
  }

  fn optional_patterns(
    &mut self,
    patterns: &Option<Rc<[Rc<RawRule>]>>,
    owner: u32,
    repo: &Repo,
  ) -> (Rc<[RuleId]>, bool) {
    match patterns {
      Some(p) => self.patterns(p, owner, repo),
      None => (Rc::from(Vec::new()), false),
    }
  }

  /// `RuleFactory._compilePatterns`
  fn patterns(&mut self, patterns: &[Rc<RawRule>], owner: u32, repo: &Repo) -> (Rc<[RuleId]>, bool) {
    let mut r = Vec::new();
    for pattern in patterns {
      let mut rule_id = -1;
      if let Some(include) = &pattern.include {
        match parse_include(include) {
          IncludeReference::Base | IncludeReference::SelfRef => {
            if let Some((o, d)) = self.lookup(repo, include) {
              rule_id = self.rule_id(&d, o, repo);
            }
          }
          IncludeReference::Relative(name) => {
            if let Some((o, d)) = self.lookup(repo, name) {
              rule_id = self.rule_id(&d, o, repo);
            }
          }
          IncludeReference::TopLevel(scope) => {
            if let Some(ext) = self.external(scope, Some(repo)) {
              let raw = self.g.instances[ext as usize].raw.clone();
              let ext_repo = Repo::top(ext, &raw);
              rule_id = self.rule_id(&raw.self_rule, ext, &ext_repo);
            }
          }
          IncludeReference::TopLevelRepository(scope, name) => {
            if let Some(ext) = self.external(scope, Some(repo)) {
              let raw = self.g.instances[ext as usize].raw.clone();
              let ext_repo = Repo::top(ext, &raw);
              if let Some((o, d)) = self.lookup(&ext_repo, name) {
                rule_id = self.rule_id(&d, o, &ext_repo);
              }
            }
          }
        }
      } else {
        rule_id = self.rule_id(pattern, owner, repo);
      }

      if rule_id != -1 {
        // Rules still being built are never skipped, as in vscode-textmate
        let skip = match &self.g.rule(rule_id).kind {
          RuleKind::IncludeOnly {
            patterns,
            has_missing_patterns,
            ..
          }
          | RuleKind::BeginEnd {
            patterns,
            has_missing_patterns,
            ..
          }
          | RuleKind::BeginWhile {
            patterns,
            has_missing_patterns,
            ..
          } => *has_missing_patterns && patterns.is_empty(),
          _ => false,
        };
        if !skip {
          r.push(rule_id);
        }
      }
    }
    let has_missing = patterns.len() != r.len();
    (Rc::from(r), has_missing)
  }

  /// `Grammar._collectInjections`
  fn collect_injections(&mut self) -> Vec<Injection> {
    let mut result = Vec::new();
    let raw = self.g.instances[0].raw.clone();
    let repo = Repo::top(0, &raw);
    for (selector, rule) in &raw.injections {
      self.collect(&mut result, selector, rule, 0, &repo);
    }
    for scope in self.g.injection_scopes.clone() {
      if let Some(inst) = self.external(&scope, None) {
        let raw = self.g.instances[inst as usize].raw.clone();
        if let Some(selector) = &raw.injection_selector {
          let repo = Repo::top(inst, &raw);
          self.collect(&mut result, selector, &raw.grammar_rule, inst, &repo);
        }
      }
    }
    result.sort_by_key(|i| i.priority);
    result
  }

  fn collect(&mut self, result: &mut Vec<Injection>, selector: &str, rule: &Rc<RawRule>, owner: u32, repo: &Repo) {
    let matchers = create_matchers(selector);
    let rule_id = self.rule_id(rule, owner, repo);
    for m in matchers {
      result.push(Injection {
        matcher: m.matcher,
        priority: m.priority,
        rule_id,
      });
    }
  }
}

struct Tokenizer<'a> {
  g: &'a mut Grammar,
  scopes: &'a mut Scopes,
  cache: &'a mut RegexCache,
}

const MAX_COLLECT_DEPTH: u32 = 10_000;

impl Tokenizer<'_> {
  fn collect_patterns(&self, id: RuleId, out: &mut RegExpSourceList, depth: u32) -> Result<(), OnigError> {
    if depth > MAX_COLLECT_DEPTH {
      return Err(OnigError("Maximum call stack size exceeded".into()));
    }
    match &self.g.rule(id).kind {
      RuleKind::Match { regex, .. } => out.push(regex.clone()),
      RuleKind::BeginEnd { begin, .. } | RuleKind::BeginWhile { begin, .. } => out.push(begin.clone()),
      RuleKind::IncludeOnly { patterns, .. } => {
        for &p in patterns.iter() {
          self.collect_patterns(p, out, depth + 1)?;
        }
      }
      RuleKind::Capture { .. } | RuleKind::Pending => return Err(OnigError("Not supported!".into())),
    }
    Ok(())
  }

  fn ensure_list(&mut self, id: RuleId) -> Result<(), OnigError> {
    let missing = match &self.g.rule(id).kind {
      RuleKind::Match { list, .. }
      | RuleKind::IncludeOnly { list, .. }
      | RuleKind::BeginEnd { list, .. }
      | RuleKind::BeginWhile { list, .. } => list.is_none(),
      _ => return Err(OnigError("Not supported!".into())),
    };
    if !missing {
      return Ok(());
    }
    let mut out = RegExpSourceList::default();
    match &self.g.rule(id).kind {
      RuleKind::Match { regex, .. } => out.push(regex.clone()),
      RuleKind::IncludeOnly { patterns, .. } | RuleKind::BeginWhile { patterns, .. } => {
        for &p in patterns.iter() {
          self.collect_patterns(p, &mut out, 0)?;
        }
      }
      RuleKind::BeginEnd {
        patterns,
        end,
        apply_end_pattern_last,
        ..
      } => {
        for &p in patterns.iter() {
          self.collect_patterns(p, &mut out, 0)?;
        }
        if *apply_end_pattern_last {
          out.push(end.clone());
        } else {
          out.unshift(end.clone());
        }
      }
      _ => unreachable!(),
    }
    match &mut self.g.rules[id as usize].kind {
      RuleKind::Match { list, .. }
      | RuleKind::IncludeOnly { list, .. }
      | RuleKind::BeginEnd { list, .. }
      | RuleKind::BeginWhile { list, .. } => *list = Some(out),
      _ => unreachable!(),
    }
    Ok(())
  }

  /// `rule.compileAG(grammar, endRegexSource, allowA, allowG)`
  fn compile_ag(
    &mut self,
    id: RuleId,
    end_source: Option<&Rc<[u8]>>,
    allow_a: bool,
    allow_g: bool,
  ) -> Result<Rc<CompiledRule>, OnigError> {
    self.ensure_list(id)?;
    let cache = &mut *self.cache;
    match &mut self.g.rules[id as usize].kind {
      RuleKind::Match { list, .. } | RuleKind::IncludeOnly { list, .. } | RuleKind::BeginWhile { list, .. } => {
        list.as_mut().unwrap().compile_ag(cache, allow_a, allow_g)
      }
      RuleKind::BeginEnd {
        list,
        end,
        apply_end_pattern_last,
        ..
      } => {
        let list = list.as_mut().unwrap();
        if end.has_back_references {
          if let Some(source) = end_source {
            let index = if *apply_end_pattern_last { list.len() - 1 } else { 0 };
            list.set_source(index, source);
          }
        }
        list.compile_ag(cache, allow_a, allow_g)
      }
      _ => Err(OnigError("Not supported!".into())),
    }
  }

  /// `BeginWhileRule.compileWhileAG`
  fn compile_while_ag(
    &mut self,
    id: RuleId,
    end_source: Option<&Rc<[u8]>>,
    allow_a: bool,
    allow_g: bool,
  ) -> Result<Rc<CompiledRule>, OnigError> {
    let cache = &mut *self.cache;
    let RuleKind::BeginWhile { while_, while_list, .. } = &mut self.g.rules[id as usize].kind else {
      return Err(OnigError("Not supported!".into()));
    };
    let list = while_list.get_or_insert_with(|| {
      let mut l = RegExpSourceList::default();
      l.push(while_.clone());
      l
    });
    if while_.has_back_references {
      let fallback: Rc<[u8]>;
      let source = match end_source {
        Some(s) => s,
        None => {
          fallback = Rc::from("\u{FFFF}".as_bytes());
          &fallback
        }
      };
      list.set_source(0, source);
    }
    list.compile_ag(cache, allow_a, allow_g)
  }

  /// Push a rule's `name` or `contentName` onto `path` (`getName` + `pushAttributed`)
  fn push_name(&mut self, path: PathId, id: RuleId, content: bool, line: &[u8], captures: &[(u32, u32)]) -> PathId {
    let rule = self.g.rule(id);
    let name = if content { &rule.content_name } else { &rule.name };
    match name {
      None => path,
      Some(n) if !n.capturing => {
        let ids = n.scopes.clone();
        self.scopes.push_all(path, &ids)
      }
      Some(n) => {
        let resolved = n.resolve(line, captures);
        let ids = self.scopes.intern_path(&resolved);
        self.scopes.push_all(path, &ids)
      }
    }
  }

  fn captures_of(&self, id: RuleId, which: u8) -> Rc<[RuleId]> {
    match (&self.g.rule(id).kind, which) {
      (RuleKind::Match { captures, .. }, _) => captures.clone(),
      (RuleKind::BeginEnd { begin_captures, .. }, 0) => begin_captures.clone(),
      (RuleKind::BeginEnd { end_captures, .. }, _) => end_captures.clone(),
      (RuleKind::BeginWhile { begin_captures, .. }, 0) => begin_captures.clone(),
      (RuleKind::BeginWhile { while_captures, .. }, _) => while_captures.clone(),
      _ => Rc::from(Vec::new()),
    }
  }

  #[allow(clippy::too_many_arguments)]
  fn tokenize_string(
    &mut self,
    line: OnigStr,
    mut is_first_line: bool,
    mut line_pos: usize,
    mut stack: Rc<StateStack>,
    tokens: &mut LineTokens,
    check_while_conditions: bool,
    time_limit: u32,
  ) -> Result<(Rc<StateStack>, bool), OnigError> {
    let line_length = line.bytes.len();
    let mut anchor_position: i64 = -1;

    if check_while_conditions {
      let r = self.check_while_conditions(line, is_first_line, line_pos, stack, tokens)?;
      stack = r.0;
      line_pos = r.1;
      anchor_position = r.2;
      is_first_line = r.3;
    }

    let start_time = if time_limit != 0 {
      Some((Instant::now(), crate::onig::build_time()))
    } else {
      None
    };
    loop {
      if let Some((t, built)) = start_time {
        let elapsed = t.elapsed().saturating_sub(crate::onig::build_time() - built);
        if elapsed.as_millis() > time_limit as u128 {
          return Ok((stack, true));
        }
      }

      let Some(r) = self.match_rule_or_injections(line, is_first_line, line_pos, &stack, anchor_position)? else {
        tokens.produce(&stack, line_length as u32);
        return Ok((stack, false));
      };
      let captures = r.captures;
      let (start0, end0) = captures[0];
      let has_advanced = end0 as usize > line_pos;

      if r.rule_id == END_RULE_ID {
        let popped_rule = stack.rule_id;
        tokens.produce(&stack, start0);
        stack = stack.with_content_name_scopes(stack.name_scopes);
        let end_captures = self.captures_of(popped_rule, 1);
        self.handle_captures(line, is_first_line, &stack, tokens, &end_captures, &captures)?;
        tokens.produce(&stack, end0);

        let popped = stack;
        stack = popped.parent.clone().expect("popped the root state");
        anchor_position = popped.anchor_pos.get() as i64;

        if !has_advanced && popped.enter_pos.get() as i64 == line_pos as i64 {
          // Pushed and popped a rule without advancing: assume the grammar meant to stay in it
          stack = popped;
          tokens.produce(&stack, line_length as u32);
          return Ok((stack, false));
        }
      } else {
        let rule_id = r.rule_id;
        tokens.produce(&stack, start0);
        let before_push = stack.clone();
        let name_scopes = self.push_name(stack.content_name_scopes, rule_id, false, line.bytes, &captures);
        stack = stack.push(
          rule_id,
          line_pos as i32,
          anchor_position as i32,
          end0 as usize == line_length,
          None,
          name_scopes,
          name_scopes,
        );

        enum Kind {
          BeginEnd(bool, Option<RegExpSource>),
          BeginWhile(bool, Option<RegExpSource>),
          Match,
        }
        let kind = match &self.g.rule(rule_id).kind {
          RuleKind::BeginEnd { end, .. } => {
            Kind::BeginEnd(end.has_back_references, end.has_back_references.then(|| end.clone()))
          }
          RuleKind::BeginWhile { while_, .. } => Kind::BeginWhile(
            while_.has_back_references,
            while_.has_back_references.then(|| while_.clone()),
          ),
          _ => Kind::Match,
        };

        match kind {
          Kind::BeginEnd(has_back_references, end) | Kind::BeginWhile(has_back_references, end) => {
            let begin_captures = self.captures_of(rule_id, 0);
            self.handle_captures(line, is_first_line, &stack, tokens, &begin_captures, &captures)?;
            tokens.produce(&stack, end0);
            anchor_position = end0 as i64;
            let content = self.push_name(name_scopes, rule_id, true, line.bytes, &captures);
            stack = stack.with_content_name_scopes(content);
            if has_back_references {
              let resolved = end.unwrap().resolve_back_references(line.bytes, &captures);
              stack = stack.with_end_rule(resolved);
            }
            if !has_advanced && before_push.has_same_rule_as(&stack) {
              // Pushed the same rule without advancing
              stack = stack.parent.clone().unwrap();
              tokens.produce(&stack, line_length as u32);
              return Ok((stack, false));
            }
          }
          Kind::Match => {
            let match_captures = self.captures_of(rule_id, 0);
            self.handle_captures(line, is_first_line, &stack, tokens, &match_captures, &captures)?;
            tokens.produce(&stack, end0);
            stack = stack.parent.clone().unwrap();
            if !has_advanced {
              // Not advancing, nor pushing or popping
              stack = stack.safe_pop();
              tokens.produce(&stack, line_length as u32);
              return Ok((stack, false));
            }
          }
        }
      }

      if end0 as usize > line_pos {
        line_pos = end0 as usize;
        is_first_line = false;
      }
    }
  }

  /// Check the `while` conditions from the bottom of the stack; cut the stack at the first failure
  fn check_while_conditions(
    &mut self,
    line: OnigStr,
    mut is_first_line: bool,
    mut line_pos: usize,
    mut stack: Rc<StateStack>,
    tokens: &mut LineTokens,
  ) -> Result<(Rc<StateStack>, usize, i64, bool), OnigError> {
    let mut anchor_position: i64 = if stack.begin_rule_captured_eol { 0 } else { -1 };
    let mut while_rules = Vec::new();
    let mut node = Some(stack.clone());
    while let Some(n) = node {
      if matches!(self.g.rule(n.rule_id).kind, RuleKind::BeginWhile { .. }) {
        while_rules.push(n.clone());
      }
      node = n.parent.clone();
    }

    while let Some(w) = while_rules.pop() {
      let compiled = self.compile_while_ag(
        w.rule_id,
        w.end_rule.as_ref(),
        is_first_line,
        line_pos as i64 == anchor_position,
      )?;
      match compiled.scanner.find_next_match(line, line_pos, 0) {
        Some(m) => {
          if compiled.rules[m.index] != WHILE_RULE_ID {
            stack = w.parent.clone().unwrap();
            break;
          }
          if !m.captures.is_empty() {
            let (s0, e0) = m.captures[0];
            tokens.produce(&w, s0);
            let while_captures = self.captures_of(w.rule_id, 1);
            self.handle_captures(line, is_first_line, &w, tokens, &while_captures, &m.captures)?;
            tokens.produce(&w, e0);
            anchor_position = e0 as i64;
            if e0 as usize > line_pos {
              line_pos = e0 as usize;
              is_first_line = false;
            }
          }
        }
        None => {
          stack = w.parent.clone().unwrap();
          break;
        }
      }
    }
    Ok((stack, line_pos, anchor_position, is_first_line))
  }

  fn match_rule_or_injections(
    &mut self,
    line: OnigStr,
    is_first_line: bool,
    line_pos: usize,
    stack: &Rc<StateStack>,
    anchor_position: i64,
  ) -> Result<Option<MatchResult>, OnigError> {
    let compiled = self.compile_ag(
      stack.rule_id,
      stack.end_rule.as_ref(),
      is_first_line,
      line_pos as i64 == anchor_position,
    )?;
    let match_result = compiled
      .scanner
      .find_next_match(line, line_pos, 0)
      .map(|m| MatchResult {
        rule_id: compiled.rules[m.index],
        captures: m.captures,
      });

    if self.g.injections.is_empty() {
      return Ok(match_result);
    }
    let Some((priority_match, injection)) =
      self.match_injections(line, is_first_line, line_pos, stack, anchor_position)?
    else {
      return Ok(match_result);
    };
    let Some(m) = match_result else {
      return Ok(Some(injection));
    };
    let match_score = m.captures[0].0;
    let injection_score = injection.captures[0].0;
    if injection_score < match_score || (priority_match && injection_score == match_score) {
      return Ok(Some(injection));
    }
    Ok(Some(m))
  }

  fn injection_flags(&mut self, path: PathId) -> Rc<[bool]> {
    if let Some(f) = self.g.injection_cache.get(&path) {
      return f.clone();
    }
    let names = self.scopes.names_of(path);
    let flags: Rc<[bool]> = self.g.injections.iter().map(|i| i.matcher.matches(&names)).collect();
    self.g.injection_cache.insert(path, flags.clone());
    flags
  }

  fn match_injections(
    &mut self,
    line: OnigStr,
    is_first_line: bool,
    line_pos: usize,
    stack: &Rc<StateStack>,
    anchor_position: i64,
  ) -> Result<Option<(bool, MatchResult)>, OnigError> {
    let injections = self.g.injections.clone();
    let flags = self.injection_flags(stack.content_name_scopes);
    let mut best_rating = u32::MAX as u64 + 1;
    let mut best: Option<(i32, MatchResult)> = None;
    for (i, injection) in injections.iter().enumerate() {
      if !flags[i] {
        continue;
      }
      let compiled = self.compile_ag(
        injection.rule_id,
        None,
        is_first_line,
        line_pos as i64 == anchor_position,
      )?;
      let Some(m) = compiled.scanner.find_next_match(line, line_pos, 0) else {
        continue;
      };
      let rating = m.captures[0].0 as u64;
      if rating >= best_rating {
        continue;
      }
      best_rating = rating;
      best = Some((
        injection.priority,
        MatchResult {
          rule_id: compiled.rules[m.index],
          captures: m.captures,
        },
      ));
      if rating == line_pos as u64 {
        break;
      }
    }
    Ok(best.map(|(priority, m)| (priority == -1, m)))
  }

  fn handle_captures(
    &mut self,
    line: OnigStr,
    is_first_line: bool,
    stack: &Rc<StateStack>,
    tokens: &mut LineTokens,
    captures: &[RuleId],
    capture_indices: &[(u32, u32)],
  ) -> Result<(), OnigError> {
    if captures.is_empty() {
      return Ok(());
    }
    let len = captures.len().min(capture_indices.len());
    let mut local: Vec<(PathId, u32)> = Vec::new();
    let max_end = capture_indices[0].1;

    for i in 0..len {
      let capture_rule = captures[i];
      if capture_rule == 0 {
        continue;
      }
      let (start, end) = capture_indices[i];
      if start == end {
        continue;
      }
      if start > max_end {
        break;
      }
      while let Some(&(path, end_pos)) = local.last() {
        if end_pos > start {
          break;
        }
        tokens.produce_from_scopes(path, end_pos);
        local.pop();
      }
      match local.last() {
        Some(&(path, _)) => tokens.produce_from_scopes(path, start),
        None => tokens.produce(stack, start),
      }

      let retokenize = match self.g.rule(capture_rule).kind {
        RuleKind::Capture { retokenize } => retokenize,
        _ => 0,
      };
      if retokenize != 0 {
        let name_scopes = self.push_name(
          stack.content_name_scopes,
          capture_rule,
          false,
          line.bytes,
          capture_indices,
        );
        let content = self.push_name(name_scopes, capture_rule, true, line.bytes, capture_indices);
        let stack_clone = stack.push(retokenize, start as i32, -1, false, None, name_scopes, content);
        // The line's byte index over-approximates the substring's, which keeps the prefilter sound
        let sub = match line.index {
          Some(index) => OnigStr::with_index(&line.bytes[..end as usize], index),
          None => OnigStr::new(&line.bytes[..end as usize]),
        };
        self.tokenize_string(
          sub,
          is_first_line && start == 0,
          start as usize,
          stack_clone,
          tokens,
          false,
          0,
        )?;
        continue;
      }

      if self.g.rule(capture_rule).name.is_some() {
        let base = local.last().map_or(stack.content_name_scopes, |&(p, _)| p);
        let path = self.push_name(base, capture_rule, false, line.bytes, capture_indices);
        local.push((path, end));
      }
    }

    while let Some((path, end_pos)) = local.pop() {
      tokens.produce_from_scopes(path, end_pos);
    }
    Ok(())
  }
}
