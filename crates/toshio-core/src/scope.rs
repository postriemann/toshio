//! Interned scope names and a trie of scope paths.
//!
//! vscode-textmate keeps a linked list of scopes per token (`ScopeStack` and
//! `AttributedScopeStack`). Here every distinct path is a trie node, so the
//! theme attributes and selector matches of a path are computed once and cached
//! by node instead of once per token.

use std::rc::Rc;

use rustc_hash::FxHashMap;

pub type ScopeId = u32;
pub type PathId = u32;
pub const NO_PATH: PathId = u32::MAX;

pub struct PathNode {
  pub parent: PathId,
  pub scope: ScopeId,
  /// `false` for the root vscode-textmate creates without a theme lookup
  pub lookup: bool,
}

#[derive(Default)]
pub struct Scopes {
  names: Vec<Rc<str>>,
  ids: FxHashMap<Rc<str>, ScopeId>,
  nodes: Vec<PathNode>,
  children: FxHashMap<(PathId, ScopeId, bool), PathId>,
}

impl Scopes {
  pub fn intern(&mut self, name: &str) -> ScopeId {
    if let Some(&id) = self.ids.get(name) {
      return id;
    }
    let id = self.names.len() as ScopeId;
    let rc: Rc<str> = Rc::from(name);
    self.names.push(rc.clone());
    self.ids.insert(rc, id);
    id
  }

  /// Intern each space-separated scope, keeping empty segments like `split(/ /g)`
  pub fn intern_path(&mut self, path: &str) -> Vec<ScopeId> {
    path.split(' ').map(|s| self.intern(s)).collect()
  }

  #[inline]
  pub fn name(&self, id: ScopeId) -> &str {
    &self.names[id as usize]
  }

  #[inline]
  pub fn node(&self, id: PathId) -> &PathNode {
    &self.nodes[id as usize]
  }

  pub fn node_count(&self) -> usize {
    self.nodes.len()
  }

  fn child(&mut self, parent: PathId, scope: ScopeId, lookup: bool) -> PathId {
    if let Some(&id) = self.children.get(&(parent, scope, lookup)) {
      return id;
    }
    let id = self.nodes.len() as PathId;
    self.nodes.push(PathNode { parent, scope, lookup });
    self.children.insert((parent, scope, lookup), id);
    id
  }

  pub fn root(&mut self, scope: ScopeId, lookup: bool) -> PathId {
    self.child(NO_PATH, scope, lookup)
  }

  #[inline]
  pub fn push(&mut self, parent: PathId, scope: ScopeId) -> PathId {
    self.child(parent, scope, true)
  }

  pub fn push_all(&mut self, mut parent: PathId, scopes: &[ScopeId]) -> PathId {
    for &s in scopes {
      parent = self.push(parent, s);
    }
    parent
  }

  /// Scope ids from the root to `path`
  pub fn ids_of(&self, mut path: PathId) -> Vec<ScopeId> {
    let mut out = Vec::new();
    while path != NO_PATH {
      let n = self.node(path);
      out.push(n.scope);
      path = n.parent;
    }
    out.reverse();
    out
  }

  /// Scope names from the root to `path`
  pub fn names_of(&self, path: PathId) -> Vec<&str> {
    self.ids_of(path).into_iter().map(|id| self.name(id)).collect()
  }
}
