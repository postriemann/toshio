//! The lines of Shiki's `codeToHtml` output, rendered from tokens without building HAST.
//!
//! This follows `codeToTokens` (with `flatTokenVariants` for several themes), the default
//! `mergeWhitespaces` of `codeToHast`, `tokensToHast` for the classic structure, and the
//! escaping of `hast-util-to-html`, so the output is the same string.

use crate::metadata;
use crate::registry::LONG_LINE;

pub struct HtmlTheme {
  /// Color of each foreground id, with color replacements applied; empty for none
  pub colors: Vec<String>,
  /// Key of the theme in `themes` (like `dark`)
  pub variant: String,
}

pub struct HtmlOptions {
  /// Rendering for `themes` (CSS variables), rather than `theme`
  pub multiple: bool,
  /// With `themes`: the first theme is the `defaultColor` one, colored without a variable
  pub default_color: bool,
  pub css_variable_prefix: String,
  pub merge_whitespaces: bool,
}

const ITALIC: u32 = 1;
const BOLD: u32 = 2;
const UNDERLINE: u32 = 4;
const STRIKETHROUGH: u32 = 8;

/// A token's style under one theme: index into `colors` (`None` for no color), font style
#[derive(Clone, Copy, PartialEq)]
struct Style {
  color: Option<u32>,
  font_style: u32,
}

struct Token {
  start: usize,
  end: usize,
  /// One per theme; `None` for whitespace split from a decorated token, which has no style
  styles: Option<Vec<Style>>,
}

/// JavaScript's `\s`
fn is_js_space(c: u16) -> bool {
  matches!(c, 0x09..=0x0D | 0x20 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF)
}

/// Per theme, the tokens of a line as (start, style); `None` for a line left untokenized
type LineTokens = Option<Vec<Vec<(usize, Style)>>>;

/// Parse a line of each theme's buffer (see `CodeTokens`) at `positions`, advancing them.
/// Returns the line's start, length, and per theme its tokens as (start, style).
fn read_line(buffers: &[Vec<u32>], positions: &mut [usize]) -> (usize, usize, LineTokens) {
  let mut themes = Vec::with_capacity(buffers.len());
  let (mut line_start, mut line_length, mut long) = (0, 0, false);
  for (buffer, p) in buffers.iter().zip(positions.iter_mut()) {
    line_start = buffer[*p] as usize;
    line_length = buffer[*p + 1] as usize;
    let count = buffer[*p + 2];
    *p += 3;
    if count == LONG_LINE {
      long = true;
      continue;
    }
    let mut tokens = Vec::with_capacity(count as usize);
    for j in 0..count as usize {
      let start = buffer[*p + 2 * j] as usize;
      let next = if j + 1 < count as usize {
        buffer[*p + 2 * j + 2] as usize
      } else {
        line_length
      };
      if start == next {
        continue;
      }
      let m = buffer[*p + 2 * j + 1];
      tokens.push((
        start,
        Style {
          color: Some(metadata::foreground(m)),
          font_style: metadata::font_style(m),
        },
      ));
    }
    *p += 2 * count as usize;
    themes.push(tokens);
  }
  (line_start, line_length, if long { None } else { Some(themes) })
}

/// Split the tokens of all themes at the union of their boundaries (`alignThemesTokenization`)
fn align(themes: &[Vec<(usize, Style)>], line_start: usize, line_length: usize) -> Vec<Token> {
  let mut out = Vec::new();
  let mut index = vec![0; themes.len()];
  let mut start = 0;
  while start < line_length {
    let mut end = line_length;
    let mut styles = Vec::with_capacity(themes.len());
    for (t, tokens) in themes.iter().enumerate() {
      while index[t] + 1 < tokens.len() && tokens[index[t] + 1].0 <= start {
        index[t] += 1;
      }
      styles.push(tokens[index[t]].1);
      if let Some(next) = tokens.get(index[t] + 1) {
        end = end.min(next.0);
      }
    }
    out.push(Token {
      start: line_start + start,
      end: line_start + end,
      styles: Some(styles),
    });
    start = end;
  }
  out
}

/// `mergeWhitespaceTokens` of `codeToHast`
fn merge_whitespaces(tokens: Vec<Token>, code: &[u16], multiple: bool) -> Vec<Token> {
  let decorated = |t: &Token| {
    // Tokens of several themes carry their style as CSS, without a font style to check
    !multiple
      && t
        .styles
        .as_ref()
        .is_some_and(|s| s[0].font_style & (UNDERLINE | STRIKETHROUGH) != 0)
  };
  let mut out: Vec<Token> = Vec::with_capacity(tokens.len());
  let mut carry: Option<(usize, usize)> = None;
  let count = tokens.len();
  for (i, token) in tokens.into_iter().enumerate() {
    let could_merge = !decorated(&token);
    let whitespace = code[token.start..token.end].iter().all(|&c| is_js_space(c));
    if could_merge && whitespace && i + 1 < count {
      carry = Some(match carry {
        Some((start, _)) => (start, token.end),
        None => (token.start, token.end),
      });
      continue;
    }
    match carry.take() {
      Some((start, _)) if could_merge => out.push(Token { start, ..token }),
      Some((start, end)) => {
        out.push(Token {
          start,
          end,
          styles: None,
        });
        out.push(token);
      }
      None => out.push(token),
    }
  }
  out
}

/// `getTokenStyleObject`
fn style_object(style: &Style, colors: &[String]) -> Vec<(&'static str, String)> {
  let mut out = Vec::new();
  if let Some(color) = style
    .color
    .and_then(|c| colors.get(c as usize))
    .filter(|c| !c.is_empty())
  {
    out.push(("color", color.clone()));
  }
  if style.font_style & ITALIC != 0 {
    out.push(("font-style", "italic".to_string()));
  }
  if style.font_style & BOLD != 0 {
    out.push(("font-weight", "bold".to_string()));
  }
  let mut decorations = Vec::new();
  if style.font_style & UNDERLINE != 0 {
    decorations.push("underline");
  }
  if style.font_style & STRIKETHROUGH != 0 {
    decorations.push("line-through");
  }
  if !decorations.is_empty() {
    out.push(("text-decoration", decorations.join(" ")));
  }
  out
}

/// The `style` attribute value of a token (`stringifyTokenStyle`)
fn style_string(styles: &[Style], themes: &[&HtmlTheme], options: &HtmlOptions) -> String {
  let mut out = String::new();
  let mut push = |key: &str, value: &str| {
    if !out.is_empty() {
      out.push(';');
    }
    out.push_str(key);
    out.push(':');
    out.push_str(value);
  };
  if !options.multiple {
    for (key, value) in style_object(&styles[0], &themes[0].colors) {
      push(key, &value);
    }
    return out;
  }
  // `flatTokenVariants`
  let objects: Vec<_> = styles
    .iter()
    .zip(themes)
    .map(|(s, t)| style_object(s, &t.colors))
    .collect();
  let mut keys: Vec<&'static str> = Vec::new();
  for object in &objects {
    for (key, _) in object {
      if !keys.contains(key) {
        keys.push(key);
      }
    }
  }
  for (idx, object) in objects.iter().enumerate() {
    for &key in &keys {
      let value = object
        .iter()
        .find(|(k, _)| *k == key)
        .map_or("inherit", |(_, v)| v.as_str());
      if idx == 0 && options.default_color && (key == "color" || key == "background-color") {
        push(key, value);
      } else {
        let suffix = match key {
          "color" => String::new(),
          "background-color" => "-bg".to_string(),
          _ => format!("-{key}"),
        };
        push(
          &format!("{}{}{}", options.css_variable_prefix, themes[idx].variant, suffix),
          value,
        );
      }
    }
  }
  out
}

/// Escaping of attribute values (double-quoted) by `hast-util-to-html`
fn push_attribute(out: &mut String, value: &str) {
  for c in value.chars() {
    match c {
      '\0' | '"' | '&' | '\'' | '`' => {
        out.push_str(&format!("&#x{:X};", c as u32));
      }
      _ => out.push(c),
    }
  }
}

/// Escaping of text by `hast-util-to-html`; `None` for lone surrogates
fn push_text(out: &mut String, text: &[u16]) -> Option<()> {
  for c in char::decode_utf16(text.iter().copied()) {
    match c.ok()? {
      '<' => out.push_str("&#x3C;"),
      '&' => out.push_str("&#x26;"),
      c => out.push(c),
    }
  }
  Some(())
}

/// The lines of the `<code>` element, from `tokenize_code` buffers (one per theme).
/// `None` when the code has lone surrogates, which a Rust string can't hold.
pub fn render_lines(
  code: &[u16],
  buffers: &[Vec<u32>],
  themes: &[&HtmlTheme],
  options: &HtmlOptions,
) -> Option<String> {
  let mut out = String::with_capacity(code.len() * 4);
  let mut positions = vec![0; buffers.len()];
  let mut first = true;
  while positions[0] < buffers[0].len() {
    let (line_start, line_length, line) = read_line(buffers, &mut positions);
    let mut tokens = match line {
      Some(per_theme) => align(&per_theme, line_start, line_length),
      None => {
        let none = Style {
          color: None,
          font_style: 0,
        };
        vec![Token {
          start: line_start,
          end: line_start + line_length,
          styles: Some(vec![none; themes.len()]),
        }]
      }
    };
    if options.merge_whitespaces {
      tokens = merge_whitespaces(tokens, code, options.multiple);
    }
    if !first {
      out.push('\n');
    }
    first = false;
    out.push_str("<span class=\"line\">");
    for token in &tokens {
      let style = token
        .styles
        .as_ref()
        .map(|s| style_string(s, themes, options))
        .unwrap_or_default();
      if style.is_empty() {
        out.push_str("<span>");
      } else {
        out.push_str("<span style=\"");
        push_attribute(&mut out, &style);
        out.push_str("\">");
      }
      push_text(&mut out, &code[token.start..token.end])?;
      out.push_str("</span>");
    }
    out.push_str("</span>");
  }
  Some(out)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn escapes() {
    let mut s = String::new();
    push_text(&mut s, &"a<b&c>".encode_utf16().collect::<Vec<_>>()).unwrap();
    assert_eq!(s, "a&#x3C;b&#x26;c>");
    let mut s = String::new();
    push_attribute(&mut s, "a\"b'c&d`");
    assert_eq!(s, "a&#x22;b&#x27;c&#x26;d&#x60;");
    assert!(push_text(&mut String::new(), &[0xD800]).is_none());
  }
}
