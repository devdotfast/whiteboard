//! Parser-agnostic syntax tree, query-capture, and [`ParseProvider`] seam.
//!
//! Native `diffr` implements [`ParseProvider`] in `parse::native` directly over
//! `tree_sitter::Tree` (zero extra copying).
use super::folds;
use super::guess_language::Language;
use super::tree_sitter_parser::{HighlightedNodeIds, TreeSitterConfig};
use crate::config::ConfigError;
use crate::constants::Side;
use crate::lines::{SourcePosition, SourceRange};
use crate::summary::Highlight;

/// A single node in a syntax tree.
pub trait SyntaxNode<'t>: Copy {
    fn id(&self) -> usize;
    fn kind(&self) -> &'t str;
    fn start_byte(&self) -> usize;
    fn end_byte(&self) -> usize;
    fn start_row(&self) -> u32;
    fn start_col(&self) -> usize;
    fn end_row(&self) -> u32;
    fn end_col(&self) -> usize;
    fn is_error(&self) -> bool;
    fn is_extra(&self) -> bool;
    fn child_count(&self) -> usize;
}

/// A cursor walking a [`SyntaxTree`].
pub trait SyntaxCursor<'t> {
    type Node: SyntaxNode<'t>;

    fn node(&self) -> Self::Node;
    fn goto_first_child(&mut self) -> bool;
    fn goto_next_sibling(&mut self) -> bool;
    fn goto_parent(&mut self) -> bool;
}

/// A parsed syntax tree that can be walked by `diffr-core`.
pub trait SyntaxTree {
    type Cursor<'t>: SyntaxCursor<'t>
    where
        Self: 't;

    fn walk(&self) -> Self::Cursor<'_>;
    fn is_empty(&self) -> bool {
        false
    }
}

/// Result of parsing one side of a file.
pub trait ParsedFile {
    type Tree: SyntaxTree;

    fn tree(&self) -> &Self::Tree;
    fn config(&self) -> &'static TreeSitterConfig;
    fn highlights(&self, src: &str) -> Vec<Highlight>;
    fn highlighted_node_ids(&self, src: &str) -> Result<HighlightedNodeIds, folds::Conflict>;
    fn subtrees(
        &self,
        src: &str,
    ) -> Result<
        Vec<(
            usize,
            Self::Tree,
            &'static TreeSitterConfig,
            HighlightedNodeIds,
        )>,
        folds::Conflict,
    >;
}

/// Supplies parsed syntax trees for each side of a file.
pub trait ParseProvider {
    type File<'a>: ParsedFile
    where
        Self: 'a;

    fn parse_side(
        &self,
        language: Language,
        side: Side,
        src: &str,
    ) -> Result<Option<Self::File<'_>>, ConfigError>;
}

/// One captured node from a fold/annotation query match.
#[derive(Debug, Clone)]
pub struct FoldCapture {
    pub name: String,
    pub node_id: usize,
    pub kind: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_row: u32,
    pub start_col: usize,
    pub end_row: u32,
    pub end_col: usize,
    pub depth: usize,
}

impl FoldCapture {
    pub(crate) fn range(&self) -> SourceRange {
        SourceRange {
            start: SourcePosition {
                line: self.start_row.into(),
                byte_column: self.start_col,
            },
            end: SourcePosition {
                line: self.end_row.into(),
                byte_column: self.end_col,
            },
        }
    }
}

/// One pattern match from a fold/annotation query.
#[derive(Debug, Clone)]
pub struct FoldMatchInput {
    pub tags: Vec<String>,
    pub source_name: String,
    pub captures: Vec<FoldCapture>,
}
