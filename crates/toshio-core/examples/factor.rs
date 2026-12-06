//! Print how `optimize::factor_alternations` rewrites the longest patterns of a grammar.
//!
//! ```sh
//! cargo run --release -p toshio-core --example factor -- css
//! ```

use std::{env, fs};

use serde_json::Value;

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
  let lang = env::args().nth(1).unwrap_or_else(|| "css".into());
  let json: Value =
    serde_json::from_str(&fs::read_to_string(format!("{root}/node_modules/tm-grammars/grammars/{lang}.json")).unwrap())
      .unwrap();
  let mut patterns = Vec::new();
  collect(&json, &mut patterns);
  patterns.sort_by_key(|p| std::cmp::Reverse(p.len()));
  for p in patterns.iter().take(8) {
    let shown: String = p.chars().take(90).collect();
    match toshio_core::optimize::factor_alternations(p.as_bytes()) {
      Some(f) => {
        let out = String::from_utf8_lossy(&f.pattern);
        let shown_out: String = out.chars().take(140).collect();
        println!(
          "{} -> {} (ascii only: {})\n  {shown}\n  {shown_out}",
          p.len(),
          out.len(),
          f.ascii_only
        );
      }
      None => println!("{} unchanged\n  {shown}", p.len()),
    }
  }
}
