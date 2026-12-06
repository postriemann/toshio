//! Grammars and themes loaded together, and Shiki's tokenization loop on top of them.

use std::rc::Rc;

use crate::grammar::{BalancedBracketSelectors, Grammar, GrammarMap, LineResult, RawToken, StateStack};
use crate::html::{render_lines, HtmlOptions, HtmlTheme};
use crate::metadata;
use crate::onig::RegexCache;
use crate::raw::RawGrammar;
use crate::scope::{PathId, Scopes};
use crate::theme::Theme;
use crate::utf::Utf8Line;

pub type GrammarId = u32;
pub type ThemeId = u32;

/// Marks a line Shiki leaves untokenized because of `tokenizeMaxLineLength`
pub const LONG_LINE: u32 = u32::MAX;

#[derive(Default)]
pub struct Registry {
  raws: GrammarMap,
  grammars: Vec<Option<Grammar>>,
  themes: Vec<Option<Theme>>,
  scopes: Scopes,
  cache: RegexCache,
}

pub struct TokenizeOptions {
  pub max_line_length: u32,
  pub time_limit: u32,
}

/// Tokens of a whole code string for one or more themes.
///
/// For each theme, per line: `line start, line length, token count`, then
/// `start, metadata` per token (offsets in UTF-16 code units, starts relative
/// to the line). A token count of `LONG_LINE` means the line wasn't tokenized.
pub struct CodeTokens {
  pub themes: Vec<Vec<u32>>,
  pub stack: Option<Rc<StateStack>>,
}

/// Lines of `code` without their `\n` / `\r\n` endings, as `(start, end)` (`splitLines`)
pub fn split_lines(code: &[u16]) -> Vec<(usize, usize)> {
  let mut lines = Vec::new();
  let mut start = 0;
  for (i, &c) in code.iter().enumerate() {
    if c == b'\n' as u16 {
      let end = if i > start && code[i - 1] == b'\r' as u16 {
        i - 1
      } else {
        i
      };
      lines.push((start, end));
      start = i + 1;
    }
  }
  lines.push((start, code.len()));
  lines
}

impl Registry {
  pub fn new() -> Registry {
    Registry::default()
  }

  /// Add or replace a raw grammar; returns its scope name
  pub fn set_grammar(&mut self, json: &str) -> Result<String, String> {
    let raw = RawGrammar::from_json(json)?;
    let scope = raw.scope_name.clone();
    self.raws.insert(scope.clone(), Rc::new(raw));
    Ok(scope)
  }

  pub fn has_grammar(&self, scope_name: &str) -> bool {
    self.raws.contains_key(scope_name)
  }

  pub fn create_grammar(
    &mut self,
    scope_name: &str,
    injections: Vec<String>,
    brackets: Option<(Vec<String>, Vec<String>)>,
    initial_language: u32,
  ) -> Option<GrammarId> {
    let raw = self.raws.get(scope_name)?.clone();
    let brackets = brackets.map(|(b, u)| BalancedBracketSelectors::new(&b, &u));
    self
      .grammars
      .push(Some(Grammar::new(raw, injections, brackets, initial_language)));
    Some((self.grammars.len() - 1) as GrammarId)
  }

  pub fn dispose_grammar(&mut self, id: GrammarId) {
    if let Some(g) = self.grammars.get_mut(id as usize) {
      *g = None;
    }
  }

  pub fn add_theme(&mut self, json: &str) -> Result<ThemeId, String> {
    let theme = Theme::from_json(json)?;
    self.themes.push(Some(theme));
    Ok((self.themes.len() - 1) as ThemeId)
  }

  pub fn dispose_theme(&mut self, id: ThemeId) {
    if let Some(t) = self.themes.get_mut(id as usize) {
      *t = None;
    }
  }

  pub fn color_map(&self, theme: ThemeId) -> Result<&[String], String> {
    Ok(self.theme(theme)?.color_map())
  }

  fn theme(&self, id: ThemeId) -> Result<&Theme, String> {
    self
      .themes
      .get(id as usize)
      .and_then(|t| t.as_ref())
      .ok_or_else(|| "Theme has been disposed".to_string())
  }

  fn grammar_mut(&mut self, id: GrammarId) -> Result<&mut Grammar, String> {
    self
      .grammars
      .get_mut(id as usize)
      .and_then(|g| g.as_mut())
      .ok_or_else(|| "Grammar has been disposed".to_string())
  }

  pub fn scope_names(&self, path: PathId) -> Vec<&str> {
    self.scopes.names_of(path)
  }

  /// `grammar.tokenizeLine()` on a line given as UTF-16
  pub fn tokenize_line(
    &mut self,
    grammar: GrammarId,
    line: &[u16],
    prev: Option<&Rc<StateStack>>,
    time_limit: u32,
  ) -> Result<(Utf8Line, LineResult), String> {
    let utf8 = Utf8Line::from_utf16(line, true);
    let Registry {
      raws,
      grammars,
      scopes,
      cache,
      ..
    } = self;
    let g = grammars
      .get_mut(grammar as usize)
      .and_then(|g| g.as_mut())
      .ok_or("Grammar has been disposed")?;
    let result = g
      .tokenize_line(scopes, cache, raws, &utf8.bytes, prev, time_limit)
      .map_err(|e| e.0)?;
    Ok((utf8, result))
  }

  /// `[startIndex, metadata]` pairs as `tokenizeLine2` returns, merging equal neighbours
  pub fn binary_tokens(
    &mut self,
    grammar: GrammarId,
    theme: ThemeId,
    line: &Utf8Line,
    tokens: &[RawToken],
  ) -> Result<Vec<u32>, String> {
    let mut out = Vec::with_capacity(tokens.len() * 2);
    self.push_binary_tokens(grammar, theme, line, tokens, &mut out)?;
    Ok(out)
  }

  fn push_binary_tokens(
    &mut self,
    grammar: GrammarId,
    theme_id: ThemeId,
    line: &Utf8Line,
    tokens: &[RawToken],
    out: &mut Vec<u32>,
  ) -> Result<usize, String> {
    let Registry {
      grammars,
      themes,
      scopes,
      ..
    } = self;
    let g = grammars
      .get_mut(grammar as usize)
      .and_then(|g| g.as_mut())
      .ok_or("Grammar has been disposed")?;
    let theme = themes
      .get(theme_id as usize)
      .and_then(|t| t.as_ref())
      .ok_or("Theme has been disposed")?;
    let start_len = out.len();
    let mut last: Option<u32> = None;
    for t in tokens {
      let m = g.token_metadata(scopes, theme_id, theme, t.path);
      if last == Some(m) {
        continue;
      }
      out.push(line.to_utf16(t.start));
      out.push(m);
      last = Some(m);
    }
    Ok((out.len() - start_len) / 2)
  }

  /// Shiki's `tokenizeWithTheme` loop over all lines of `code`, for each of `themes`.
  /// Scanning doesn't depend on the theme, so lines are scanned once.
  pub fn tokenize_code(
    &mut self,
    grammar: GrammarId,
    themes: &[ThemeId],
    code: &[u16],
    prev: Option<Rc<StateStack>>,
    options: &TokenizeOptions,
  ) -> Result<CodeTokens, String> {
    for &t in themes {
      self.theme(t)?;
    }
    self.grammar_mut(grammar)?;
    let lines = split_lines(code);
    let mut out: Vec<Vec<u32>> = themes
      .iter()
      .map(|_| Vec::with_capacity(code.len() / 2 + lines.len() * 3))
      .collect();
    let mut stack = prev;

    for &(start, end) in &lines {
      let len = (end - start) as u32;
      for o in out.iter_mut() {
        o.push(start as u32);
        o.push(len);
      }
      if len == 0 {
        for o in out.iter_mut() {
          o.push(0);
        }
        continue;
      }
      if options.max_line_length > 0 && len >= options.max_line_length {
        for o in out.iter_mut() {
          o.push(LONG_LINE);
        }
        continue;
      }
      let (utf8, result) = self.tokenize_line(grammar, &code[start..end], stack.as_ref(), options.time_limit)?;
      for (i, &theme) in themes.iter().enumerate() {
        let count_at = out[i].len();
        out[i].push(0);
        let mut buf = std::mem::take(&mut out[i]);
        let count = self.push_binary_tokens(grammar, theme, &utf8, &result.tokens, &mut buf)?;
        buf[count_at] = count as u32;
        out[i] = buf;
      }
      stack = Some(result.stack);
    }
    Ok(CodeTokens { themes: out, stack })
  }

  /// The lines of `codeToHtml` for `code` (see `html`); `None` when the code has lone
  /// surrogates. The state after the last line is returned too.
  pub fn render_html(
    &mut self,
    grammar: GrammarId,
    themes: &[(ThemeId, HtmlTheme)],
    code: &[u16],
    prev: Option<Rc<StateStack>>,
    options: &TokenizeOptions,
    html: &HtmlOptions,
  ) -> Result<(Option<String>, Option<Rc<StateStack>>), String> {
    let ids: Vec<ThemeId> = themes.iter().map(|(id, _)| *id).collect();
    let tokens = self.tokenize_code(grammar, &ids, code, prev, options)?;
    let html_themes: Vec<&HtmlTheme> = themes.iter().map(|(_, t)| t).collect();
    let lines = render_lines(code, &tokens.themes, &html_themes, html);
    Ok((lines, tokens.stack))
  }

  /// Scan `code` only for the state at its end (`grammarContextCode`)
  pub fn state_after(
    &mut self,
    grammar: GrammarId,
    code: &[u16],
    prev: Option<Rc<StateStack>>,
    options: &TokenizeOptions,
  ) -> Result<Option<Rc<StateStack>>, String> {
    let mut stack = prev;
    for (start, end) in split_lines(code) {
      let len = (end - start) as u32;
      if len == 0 || (options.max_line_length > 0 && len >= options.max_line_length) {
        continue;
      }
      let (_, result) = self.tokenize_line(grammar, &code[start..end], stack.as_ref(), options.time_limit)?;
      stack = Some(result.stack);
    }
    Ok(stack)
  }

  pub fn foreground(metadata: u32) -> u32 {
    metadata::foreground(metadata)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn splits_lines_like_shiki() {
    let code: Vec<u16> = "a\r\nb\rc\n\nd".encode_utf16().collect();
    assert_eq!(split_lines(&code), vec![(0, 1), (3, 6), (7, 7), (8, 9)]);
    assert_eq!(split_lines(&[]), vec![(0, 0)]);
  }
}
