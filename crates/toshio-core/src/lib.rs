//! The core of toshio: a TextMate tokenizer compatible with Shiki's, on native Oniguruma.
//!
//! This is a port of vscode-textmate (as used by Shiki) that produces the same tokens.

pub mod dfa;
pub mod grammar;
pub mod html;
pub mod matcher;
pub mod metadata;
pub mod onig;
pub mod optimize;
pub mod prefilter;
pub mod raw;
pub mod registry;
pub mod rule;
pub mod scope;
pub mod superset;
pub mod theme;
pub mod utf;

pub use grammar::StateStack;
pub use registry::{CodeTokens, GrammarId, Registry, ThemeId, TokenizeOptions};
