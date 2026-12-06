//! Check that `superset` never finds a later start than Oniguruma, on every pattern of
//! every grammar, from every position of every ASCII line of the grammar's sample.
//!
//! ```sh
//! cargo run --release -p toshio-core --example check_superset
//! ```

use std::{env, fs, thread};

use regex_automata::meta::Regex as Dfa;
use regex_automata::util::syntax;
use regex_automata::Input;
use serde_json::Value;
use toshio_core::onig::Regex;
use toshio_core::rule::RegExpSource;
use toshio_core::superset::superset;

fn collect(v: &Value, out: &mut Vec<String>) {
  match v {
    Value::Object(o) => {
      for (k, v) in o {
        if matches!(k.as_str(), "match" | "begin" | "end" | "while") {
          if let Value::String(s) = v {
            out.push(s.clone());
          }
        }
        collect(v, out);
      }
    }
    Value::Array(a) => a.iter().for_each(|v| collect(v, out)),
    _ => {}
  }
}

fn check(lang: &str, root: &str) -> (usize, usize, Vec<String>) {
  let grammar: Value =
    serde_json::from_str(&fs::read_to_string(format!("{root}/node_modules/tm-grammars/grammars/{lang}.json")).unwrap())
      .unwrap();
  let Ok(sample) = fs::read_to_string(format!("{root}/tm-grammars-themes/samples/{lang}.sample")) else {
    return (0, 0, Vec::new());
  };
  let lines: Vec<String> = sample
    .lines()
    .filter(|l| l.is_ascii() && l.len() < 300)
    .map(|l| format!("{l}\n"))
    .collect();
  let mut sources = Vec::new();
  collect(&grammar, &mut sources);
  sources.sort();
  sources.dedup();

  let (mut checked, mut translated, mut failures) = (0, 0, Vec::new());
  for source in sources {
    // As compiled at runtime: `\z` rewritten, and each `\A`/`\G` variant
    let rs = RegExpSource::new(source.as_bytes(), 1);
    let mut variants = vec![rs.source.clone()];
    if rs.has_anchor {
      for (a, g) in [(false, false), (false, true), (true, false), (true, true)] {
        variants.push(rs.resolve_anchors(a, g));
      }
    }
    for pattern in variants {
      let Ok(onig) = Regex::new(&pattern) else { continue };
      checked += 1;
      let Some(translation) = superset(&pattern, true) else {
        continue;
      };
      let look_behind = translation.look_behind;
      let translation = translation.pattern;
      let Ok(dfa) = Dfa::builder()
        .syntax(syntax::Config::new().unicode(false).utf8(false))
        .build(&translation)
      else {
        failures.push(format!("[{lang}] does not build: {translation}"));
        continue;
      };
      translated += 1;
      'lines: for line in &lines {
        let bytes = line.as_bytes();
        for p in 0..=bytes.len() {
          let expected = onig.search_raw(bytes, p);
          let got = dfa
            .find(Input::new(bytes).range(p.saturating_sub(look_behind)..))
            .map(|m| m.start().max(p));
          if let Some(s) = expected {
            if got.is_none_or(|d| d > s) {
              failures.push(format!(
                "[{lang}] {} at {p} of {:?}: onig {s}, superset {got:?}\n  {translation}",
                String::from_utf8_lossy(&pattern),
                line
              ));
              break 'lines;
            }
          }
        }
      }
    }
  }
  (checked, translated, failures)
}

fn main() {
  let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
  let mut langs: Vec<String> = fs::read_dir(format!("{root}/node_modules/tm-grammars/grammars"))
    .unwrap()
    .map(|e| e.unwrap().path().file_stem().unwrap().to_string_lossy().into_owned())
    .collect();
  if let Some(only) = env::args().nth(1) {
    langs.retain(|l| *l == only);
  }
  langs.sort();
  let chunks: Vec<Vec<String>> = langs
    .chunks(langs.len().div_ceil(12).max(1))
    .map(|c| c.to_vec())
    .collect();
  let handles: Vec<_> = chunks
    .into_iter()
    .map(|chunk| thread::spawn(move || chunk.iter().map(|l| check(l, root)).collect::<Vec<_>>()))
    .collect();
  let (mut checked, mut translated, mut failures) = (0, 0, Vec::new());
  for h in handles {
    for (c, t, f) in h.join().unwrap() {
      checked += c;
      translated += t;
      failures.extend(f);
    }
  }
  for f in failures.iter().take(30) {
    println!("{f}");
  }
  println!(
    "{checked} patterns, {translated} translated, {} unsound",
    failures.len()
  );
  if !failures.is_empty() {
    std::process::exit(1);
  }
}
