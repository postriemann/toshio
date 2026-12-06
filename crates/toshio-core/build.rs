use std::env;
use std::fs;
use std::path::PathBuf;

const SOURCES: &[&str] = &[
  "regparse.c",
  "regcomp.c",
  "regexec.c",
  "regenc.c",
  "regerror.c",
  "regext.c",
  "regsyntax.c",
  "regtrav.c",
  "regversion.c",
  "st.c",
  "reggnu.c",
  "onig_init.c",
  "unicode.c",
  "unicode_unfold_key.c",
  "unicode_fold1_key.c",
  "unicode_fold2_key.c",
  "unicode_fold3_key.c",
  "ascii.c",
  "utf8.c",
];

fn main() {
  let src = PathBuf::from("oniguruma/src");
  let out = PathBuf::from(env::var("OUT_DIR").unwrap());
  let pointer_bytes = env::var("CARGO_CFG_TARGET_POINTER_WIDTH")
    .unwrap()
    .parse::<usize>()
    .unwrap()
    / 8;
  let windows = env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows";

  // Oniguruma's autoconf `config.h`, written for the target instead of probed
  let mut config = String::new();
  config.push_str("#define HAVE_STDINT_H 1\n#define HAVE_INTTYPES_H 1\n#define HAVE_SYS_TYPES_H 1\n");
  config.push_str("#define SIZEOF_INT 4\n#define SIZEOF_LONG_LONG 8\n");
  config.push_str(&format!(
    "#define SIZEOF_LONG {}\n",
    if windows { 4 } else { pointer_bytes }
  ));
  config.push_str(&format!("#define SIZEOF_VOIDP {pointer_bytes}\n"));
  if !windows {
    config.push_str("#define HAVE_UNISTD_H 1\n#define HAVE_SYS_TIME_H 1\n#define HAVE_SYS_TIMES_H 1\n");
    config.push_str("#define HAVE_ALLOCA 1\n#define HAVE_ALLOCA_H 1\n");
  }
  fs::write(out.join("config.h"), config).unwrap();

  cc::Build::new()
    .include(&out)
    .include(&src)
    // Oniguruma declares function pointers as `int (*)()`, which C23 (GCC 15's default)
    // reads as taking no arguments
    .std("gnu17")
    .warnings(false)
    .files(SOURCES.iter().map(|f| src.join(f)))
    .compile("onig");

  println!("cargo:rerun-if-changed=oniguruma");
  println!("cargo:rerun-if-changed=build.rs");
}
