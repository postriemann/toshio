//! Tokenize a sample repeatedly and report where the time goes.
//!
//! ```sh
//! cargo run --release -p toshio-core --features profile --example profile -- abap
//! ```
//! Reads grammars from `node_modules/tm-grammars`, themes from `node_modules/tm-themes`
//! and samples from `tm-grammars-themes/samples`, relative to the repository root.

#[cfg(feature = "profile")]
use std::time::Duration;
use std::time::Instant;
use std::{env, fs};

use toshio_core::{Registry, TokenizeOptions};

fn main() {
  let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
  let args: Vec<String> = env::args().skip(1).collect();
  let lang = args.first().map(String::as_str).unwrap_or("typescript");
  let iterations: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(200);

  let mut registry = Registry::new();
  let mut scope = None;
  for entry in fs::read_dir(format!("{root}/node_modules/tm-grammars/grammars")).unwrap() {
    let path = entry.unwrap().path();
    let json = fs::read_to_string(&path).unwrap();
    let scope_name = registry.set_grammar(&json).unwrap();
    if path.file_stem().unwrap() == lang {
      scope = Some(scope_name);
    }
  }
  let scope = scope.unwrap_or_else(|| panic!("no grammar for {lang}"));
  let theme_json = fs::read_to_string(format!("{root}/node_modules/tm-themes/themes/vitesse-dark.json")).unwrap();
  let theme = registry.add_theme(&theme_json).unwrap();
  let grammar = registry
    .create_grammar(&scope, Vec::new(), Some((vec!["*".into()], Vec::new())), 1)
    .unwrap();

  let sample = fs::read_to_string(format!("{root}/tm-grammars-themes/samples/{lang}.sample")).unwrap();
  let code: Vec<u16> = sample.encode_utf16().collect();
  let options = TokenizeOptions {
    max_line_length: 0,
    time_limit: 0,
  };

  // Warm up: compile rules and regexes
  registry
    .tokenize_code(grammar, &[theme], &code, None, &options)
    .unwrap();
  #[cfg(feature = "profile")]
  toshio_core::onig::profile::take();

  let started = Instant::now();
  for _ in 0..iterations {
    registry
      .tokenize_code(grammar, &[theme], &code, None, &options)
      .unwrap();
  }
  let total = started.elapsed();
  println!(
    "{lang}: {:.1} µs per tokenization ({} bytes)",
    total.as_secs_f64() * 1e6 / iterations as f64,
    sample.len()
  );

  #[cfg(feature = "profile")]
  {
    let times = toshio_core::onig::profile::take();
    let searched: Duration = times.iter().map(|t| t.2).sum();
    let count: u64 = times.iter().map(|t| t.1).sum();
    println!(
      "searching: {:.1} µs per tokenization, {} searches of {} patterns",
      searched.as_secs_f64() * 1e6 / iterations as f64,
      count / iterations as u64,
      times.len()
    );
    for (what, n) in toshio_core::onig::profile::take_counts() {
      println!("{:>9} {what}", n / iterations as u64);
    }
    for (pattern, n, d) in times.iter().take(12) {
      let shown: String = pattern.chars().take(110).collect();
      println!(
        "{:>9.1} µs {:>7} searches  {shown}",
        d.as_secs_f64() * 1e6 / iterations as f64,
        n / iterations as u64
      );
    }
  }
}
