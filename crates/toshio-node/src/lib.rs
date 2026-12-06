//! Node.js bindings for `toshio-core`.

use std::cell::RefCell;
use std::rc::Rc;

use napi::bindgen_prelude::*;
use napi::{JsString, JsStringUtf16};
use napi_derive::napi;
use toshio_core::grammar::RawToken;
use toshio_core::html::{HtmlOptions, HtmlTheme};
use toshio_core::onig::{
  OnigStr, RegexCache, Scanner, ONIG_OPTION_NOT_BEGIN_POSITION, ONIG_OPTION_NOT_BEGIN_STRING,
  ONIG_OPTION_NOT_END_STRING,
};
use toshio_core::utf::Utf8Line;
use toshio_core::{Registry, StateStack, TokenizeOptions};

fn to_napi(e: String) -> Error {
  Error::from_reason(e)
}

/// The UTF-16 code units of a JavaScript string. napi-rs keeps the NUL terminator in the slice.
fn units<'a>(s: &'a JsStringUtf16) -> &'a [u16] {
  let all = s.as_slice();
  &all[..all.len().saturating_sub(1)]
}

/// Grammars, themes and the scope paths they share
#[napi]
pub struct NativeRegistry {
  inner: Rc<RefCell<Registry>>,
  last_stack: Option<Rc<StateStack>>,
  last_stopped_early: bool,
  /// The last line tokenized by `tokenizeLine`/`tokenizeLine2`, for `rethemeLastLine`
  last_line: Option<(u32, Utf8Line, Vec<RawToken>)>,
}

/// A tokenizer state, as returned in `ruleStack`
#[napi]
pub struct NativeStateStack {
  registry: Rc<RefCell<Registry>>,
  stack: Rc<StateStack>,
}

#[napi(object)]
pub struct NativeToken {
  pub start_index: u32,
  pub end_index: u32,
  pub scopes: Vec<String>,
}

#[napi]
impl NativeRegistry {
  #[napi(constructor)]
  #[allow(clippy::new_without_default)]
  pub fn new() -> Self {
    NativeRegistry {
      inner: Rc::new(RefCell::new(Registry::new())),
      last_stack: None,
      last_stopped_early: false,
      last_line: None,
    }
  }

  /// Add or replace a raw grammar (JSON); returns its scope name
  #[napi]
  pub fn set_grammar(&self, json: String) -> Result<String> {
    self.inner.borrow_mut().set_grammar(&json).map_err(to_napi)
  }

  #[napi]
  pub fn has_grammar(&self, scope_name: String) -> bool {
    self.inner.borrow().has_grammar(&scope_name)
  }

  /// Create a grammar for `scopeName`, or `null` if its raw grammar isn't loaded
  #[napi]
  pub fn create_grammar(
    &self,
    scope_name: String,
    injections: Vec<String>,
    balanced_bracket_selectors: Option<Vec<String>>,
    unbalanced_bracket_selectors: Option<Vec<String>>,
    initial_language: u32,
  ) -> Option<u32> {
    let brackets = balanced_bracket_selectors.map(|b| (b, unbalanced_bracket_selectors.unwrap_or_default()));
    self
      .inner
      .borrow_mut()
      .create_grammar(&scope_name, injections, brackets, initial_language)
  }

  #[napi]
  pub fn dispose_grammar(&self, grammar: u32) {
    self.inner.borrow_mut().dispose_grammar(grammar);
  }

  /// Load a raw theme (JSON with `settings`)
  #[napi]
  pub fn add_theme(&self, json: String) -> Result<u32> {
    self.inner.borrow_mut().add_theme(&json).map_err(to_napi)
  }

  #[napi]
  pub fn dispose_theme(&self, theme: u32) {
    self.inner.borrow_mut().dispose_theme(theme);
  }

  #[napi]
  pub fn color_map(&self, theme: u32) -> Result<Vec<String>> {
    Ok(self.inner.borrow().color_map(theme).map_err(to_napi)?.to_vec())
  }

  /// `grammar.tokenizeLine()`; the resulting state is read with `lastStack()`
  #[napi]
  pub fn tokenize_line(
    &mut self,
    grammar: u32,
    line: JsString,
    prev: Option<&NativeStateStack>,
    time_limit: u32,
  ) -> Result<Vec<NativeToken>> {
    let line = line.into_utf16()?;
    let mut registry = self.inner.borrow_mut();
    let (utf8, result) = registry
      .tokenize_line(grammar, units(&line), prev.map(|p| &p.stack), time_limit)
      .map_err(to_napi)?;
    let tokens = result
      .tokens
      .iter()
      .map(|t| NativeToken {
        start_index: utf8.to_utf16(t.start),
        end_index: utf8.to_utf16(t.end),
        scopes: registry.scope_names(t.path).into_iter().map(String::from).collect(),
      })
      .collect();
    self.last_stack = Some(result.stack);
    self.last_stopped_early = result.stopped_early;
    self.last_line = Some((grammar, utf8, result.tokens));
    Ok(tokens)
  }

  /// `grammar.tokenizeLine2()`; the resulting state is read with `lastStack()`
  #[napi]
  pub fn tokenize_line2(
    &mut self,
    grammar: u32,
    theme: u32,
    line: JsString,
    prev: Option<&NativeStateStack>,
    time_limit: u32,
  ) -> Result<Uint32Array> {
    let line = line.into_utf16()?;
    let mut registry = self.inner.borrow_mut();
    let (utf8, result) = registry
      .tokenize_line(grammar, units(&line), prev.map(|p| &p.stack), time_limit)
      .map_err(to_napi)?;
    let tokens = registry
      .binary_tokens(grammar, theme, &utf8, &result.tokens)
      .map_err(to_napi)?;
    self.last_stack = Some(result.stack);
    self.last_stopped_early = result.stopped_early;
    self.last_line = Some((grammar, utf8, result.tokens));
    Ok(Uint32Array::new(tokens))
  }

  /// Binary tokens of the last line from `tokenizeLine`/`tokenizeLine2`, under another theme
  #[napi]
  pub fn retheme_last_line(&self, grammar: u32, theme: u32) -> Result<Uint32Array> {
    let Some((g, utf8, tokens)) = &self.last_line else {
      return Err(Error::from_reason("No line has been tokenized"));
    };
    if *g != grammar {
      return Err(Error::from_reason("The last line was tokenized with another grammar"));
    }
    let tokens = self
      .inner
      .borrow_mut()
      .binary_tokens(grammar, theme, utf8, tokens)
      .map_err(to_napi)?;
    Ok(Uint32Array::new(tokens))
  }

  /// Tokenize all lines of `code` for each theme (see `CodeTokens` for the layout).
  /// The state after the last line is read with `lastStack()`.
  #[napi]
  pub fn tokenize_code(
    &mut self,
    grammar: u32,
    themes: Vec<u32>,
    code: JsString,
    prev: Option<&NativeStateStack>,
    max_line_length: u32,
    time_limit: u32,
  ) -> Result<Vec<Uint32Array>> {
    let code = code.into_utf16()?;
    let options = TokenizeOptions {
      max_line_length,
      time_limit,
    };
    let result = self
      .inner
      .borrow_mut()
      .tokenize_code(grammar, &themes, units(&code), prev.map(|p| p.stack.clone()), &options)
      .map_err(to_napi)?;
    self.last_stack = result.stack;
    self.last_stopped_early = false;
    Ok(result.themes.into_iter().map(Uint32Array::new).collect())
  }

  /// The lines of `codeToHtml` for `code`, one theme or several (`multiple`);
  /// `null` when the code has lone surrogates. The final state is read with `lastStack()`.
  #[napi]
  #[allow(clippy::too_many_arguments)]
  pub fn render_html(
    &mut self,
    grammar: u32,
    themes: Vec<u32>,
    colors: Vec<Vec<String>>,
    variants: Vec<String>,
    code: JsString,
    prev: Option<&NativeStateStack>,
    max_line_length: u32,
    time_limit: u32,
    multiple: bool,
    default_color: bool,
    css_variable_prefix: String,
    merge_whitespaces: bool,
  ) -> Result<Option<String>> {
    let code = code.into_utf16()?;
    let options = TokenizeOptions {
      max_line_length,
      time_limit,
    };
    let html = HtmlOptions {
      multiple,
      default_color,
      css_variable_prefix,
      merge_whitespaces,
    };
    let themes: Vec<_> = themes
      .into_iter()
      .zip(colors)
      .zip(variants)
      .map(|((id, colors), variant)| (id, HtmlTheme { colors, variant }))
      .collect();
    let (lines, stack) = self
      .inner
      .borrow_mut()
      .render_html(
        grammar,
        &themes,
        units(&code),
        prev.map(|p| p.stack.clone()),
        &options,
        &html,
      )
      .map_err(to_napi)?;
    self.last_stack = stack;
    self.last_stopped_early = false;
    Ok(lines)
  }

  /// Scan `code` for the state at its end only
  #[napi]
  pub fn state_after(
    &mut self,
    grammar: u32,
    code: JsString,
    prev: Option<&NativeStateStack>,
    max_line_length: u32,
    time_limit: u32,
  ) -> Result<()> {
    let code = code.into_utf16()?;
    let options = TokenizeOptions {
      max_line_length,
      time_limit,
    };
    self.last_stack = self
      .inner
      .borrow_mut()
      .state_after(grammar, units(&code), prev.map(|p| p.stack.clone()), &options)
      .map_err(to_napi)?;
    Ok(())
  }

  /// The state after the last tokenization, `null` when nothing was tokenized
  #[napi]
  pub fn last_stack(&self) -> Option<NativeStateStack> {
    self.last_stack.as_ref().map(|s| NativeStateStack {
      registry: self.inner.clone(),
      stack: s.clone(),
    })
  }

  #[napi]
  pub fn last_stopped_early(&self) -> bool {
    self.last_stopped_early
  }
}

#[napi]
impl NativeStateStack {
  #[napi(getter)]
  pub fn depth(&self) -> u32 {
    self.stack.depth
  }

  #[napi]
  pub fn equals(&self, other: &NativeStateStack) -> bool {
    StateStack::equals(&self.stack, &other.stack)
  }

  /// The innermost `name` scope of each state, from the top of the stack down
  #[napi]
  pub fn get_scopes(&self) -> Vec<String> {
    let registry = self.registry.borrow();
    let mut out = Vec::new();
    let mut s = Some(&self.stack);
    while let Some(stack) = s {
      if let Some(name) = registry.scope_names(stack.name_scopes).last() {
        if !name.is_empty() {
          out.push(name.to_string());
        }
      }
      s = stack.parent.as_ref();
    }
    out
  }
}

/// A string prepared for scanning (`OnigString`)
#[napi]
pub struct NativeString {
  line: Utf8Line,
  id: u64,
}

#[napi]
impl NativeString {
  #[napi(constructor)]
  pub fn new(content: JsString) -> Result<Self> {
    let content = content.into_utf16()?;
    let line = Utf8Line::from_utf16(units(&content), false);
    let id = OnigStr::new(&[]).id;
    Ok(NativeString { line, id })
  }
}

#[napi(object)]
pub struct NativeCaptureIndex {
  pub start: u32,
  pub end: u32,
  pub length: u32,
}

#[napi(object)]
pub struct NativeMatch {
  pub index: u32,
  pub capture_indices: Vec<NativeCaptureIndex>,
}

/// Patterns searched together for the leftmost match (`OnigScanner`)
#[napi]
pub struct NativeScanner {
  scanner: Scanner,
}

#[napi]
impl NativeScanner {
  #[napi(constructor)]
  pub fn new(patterns: Vec<JsString>) -> Result<Self> {
    let mut cache = RegexCache::default();
    let sources = patterns
      .into_iter()
      .map(|p| {
        let utf16 = p.into_utf16()?;
        Ok(Rc::from(Utf8Line::from_utf16(units(&utf16), false).bytes))
      })
      .collect::<Result<Vec<Rc<[u8]>>>>()?;
    let scanner = Scanner::new(&mut cache, &sources).map_err(|e| Error::from_reason(e.0))?;
    Ok(NativeScanner { scanner })
  }

  #[napi]
  pub fn find_next_match(&self, string: &NativeString, start_position: u32, options: u32) -> Option<NativeMatch> {
    let mut onig_options = 0;
    if options & 1 != 0 {
      onig_options |= ONIG_OPTION_NOT_BEGIN_STRING;
    }
    if options & 2 != 0 {
      onig_options |= ONIG_OPTION_NOT_END_STRING;
    }
    if options & 4 != 0 {
      onig_options |= ONIG_OPTION_NOT_BEGIN_POSITION;
    }
    let line = &string.line;
    let s = OnigStr {
      id: string.id,
      ..OnigStr::new(&line.bytes)
    };
    let m = self
      .scanner
      .find_next_match(s, line.to_utf8(start_position) as usize, onig_options)?;
    Some(NativeMatch {
      index: m.index as u32,
      capture_indices: m
        .captures
        .iter()
        .map(|&(b, e)| {
          let (start, end) = (line.to_utf16(b), line.to_utf16(e));
          NativeCaptureIndex {
            start,
            end,
            length: end.wrapping_sub(start),
          }
        })
        .collect(),
    })
  }
}
