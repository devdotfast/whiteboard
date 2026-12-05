#[cfg(all(test, feature = "native-grammars"))]
mod fold_tests;
pub mod folds;
pub mod guess_language;
#[cfg(feature = "native-grammars")]
pub mod native;
#[cfg(feature = "native-grammars")]
pub(crate) mod query;
pub mod syntax;
pub mod tree;
pub mod tree_sitter_parser;
