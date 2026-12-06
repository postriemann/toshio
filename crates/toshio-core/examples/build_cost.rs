//! Time building superset automata for every pattern of a grammar.
//!
//! ```sh
//! cargo run --release -p toshio-core --example build_cost -- emacs-lisp
//! ```

use std::time::Instant;
use std::{env, fs};

use regex_automata::meta::Regex;
use regex_automata::util::syntax;
use serde_json::Value;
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

fn main() {
  let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
  let lang = env::args().nth(1).unwrap_or_else(|| "emacs-lisp".into());
  let json: Value =
    serde_json::from_str(&fs::read_to_string(format!("{root}/node_modules/tm-grammars/grammars/{lang}.json")).unwrap())
      .unwrap();
  let mut patterns = Vec::new();
  collect(&json, &mut patterns);
  let mut times = Vec::new();
  let started = Instant::now();
  for p in &patterns {
    let Some(s) = superset(p.as_bytes(), true) else {
      continue;
    };
    let t = Instant::now();
    let ok = Regex::builder()
      .syntax(syntax::Config::new().unicode(false).utf8(false))
      .build(&s.pattern)
      .is_ok();
    times.push((t.elapsed(), p.len(), s.pattern.len(), ok));
  }
  println!("{lang}: {} patterns, {:?} total", patterns.len(), started.elapsed());
  times.sort_by_key(|t| std::cmp::Reverse(t.0));
  for (d, len, translated, ok) in times.iter().take(5) {
    println!("{d:>10.2?} pattern {len} bytes, superset {translated} bytes, built: {ok}");
  }
}
