#[cfg(all(test, feature = "native-grammars"))]
mod fold_tests;
pub mod folds;
pub mod guess_language;
pub mod language_spec;
#[cfg(feature = "native-grammars")]
pub(crate) mod query;
pub mod syntax;
pub(crate) mod syntax_builder;
pub mod tree;
#[cfg(feature = "native-grammars")]
pub mod tree_sitter_parser;
