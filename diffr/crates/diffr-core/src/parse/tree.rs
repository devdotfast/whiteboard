//! Parser-agnostic syntax tree, query-capture, and [`ParseProvider`] seam.
//!
//! Native `diffr` implements [`ParseProvider`] in `parse::native` directly over
//! `tree_sitter::Tree` (zero extra copying). Browser `diffr-web` populates
//! [`ParsedSide`] from `web-tree-sitter` and passes [`ExternalParser`] into the
//! exact same `diffr-core` pipeline.
use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use strum::IntoEnumIterator as _;

use super::folds;
use super::guess_language::Language;
use super::tree_sitter_parser::{self, HighlightedNodeIds, TreeSitterConfig};
use crate::constants::Side;
use crate::engine::DiffError;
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
    ) -> Result<Self::File<'_>, DiffError>;
}

/// Sentinel index meaning "no node" in [`FlatNode`] links.
pub const NO_NODE: u32 = u32::MAX;

/// One node in a [`FlatTree`], serialized across the JS↔WASM boundary.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FlatNode {
    pub id: usize,
    pub kind: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_row: u32,
    pub start_col: usize,
    pub end_row: u32,
    pub end_col: usize,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub is_extra: bool,
    #[serde(default = "no_node")]
    pub parent: u32,
    #[serde(default = "no_node")]
    pub first_child: u32,
    #[serde(default = "no_node")]
    pub next_sibling: u32,
    #[serde(default)]
    pub child_count: u32,
}

fn no_node() -> u32 {
    NO_NODE
}

/// A pre-order flat array of syntax nodes with parent/child/sibling links.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct FlatTree {
    pub nodes: Vec<FlatNode>,
}

#[derive(Clone, Copy)]
pub struct FlatNodeRef<'t>(&'t FlatNode);

impl<'t> SyntaxNode<'t> for FlatNodeRef<'t> {
    fn id(&self) -> usize {
        self.0.id
    }
    fn kind(&self) -> &'t str {
        &self.0.kind
    }
    fn start_byte(&self) -> usize {
        self.0.start_byte
    }
    fn end_byte(&self) -> usize {
        self.0.end_byte
    }
    fn start_row(&self) -> u32 {
        self.0.start_row
    }
    fn start_col(&self) -> usize {
        self.0.start_col
    }
    fn end_row(&self) -> u32 {
        self.0.end_row
    }
    fn end_col(&self) -> usize {
        self.0.end_col
    }
    fn is_error(&self) -> bool {
        self.0.is_error
    }
    fn is_extra(&self) -> bool {
        self.0.is_extra
    }
    fn child_count(&self) -> usize {
        self.0.child_count as usize
    }
}

pub struct FlatCursor<'t> {
    nodes: &'t [FlatNode],
    index: usize,
}

impl<'t> SyntaxCursor<'t> for FlatCursor<'t> {
    type Node = FlatNodeRef<'t>;

    fn node(&self) -> Self::Node {
        FlatNodeRef(&self.nodes[self.index])
    }

    fn goto_first_child(&mut self) -> bool {
        let next = self.nodes[self.index].first_child;
        if next == NO_NODE {
            return false;
        }
        self.index = next as usize;
        true
    }

    fn goto_next_sibling(&mut self) -> bool {
        let next = self.nodes[self.index].next_sibling;
        if next == NO_NODE {
            return false;
        }
        self.index = next as usize;
        true
    }

    fn goto_parent(&mut self) -> bool {
        let next = self.nodes[self.index].parent;
        if next == NO_NODE {
            return false;
        }
        self.index = next as usize;
        true
    }
}

impl SyntaxTree for FlatTree {
    type Cursor<'t> = FlatCursor<'t>;

    fn walk(&self) -> Self::Cursor<'_> {
        FlatCursor {
            nodes: &self.nodes,
            index: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

/// One captured node from a fold/annotation query match.
#[derive(Debug, Clone, Deserialize, Serialize)]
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
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FoldMatchInput {
    pub tags: Vec<String>,
    pub source_name: String,
    pub captures: Vec<FoldCapture>,
}

/// One capture from a language's highlight query.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct HighlightCaptureInput {
    pub node_id: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    pub name: String,
}

/// An embedded sub-language tree (e.g. `<script>` in HTML).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ParsedSubtree {
    pub node_id: usize,
    pub language: String,
    pub side: ParsedSide,
}

/// Everything `diffr-core` needs from an external parser for one side of a file.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ParsedSide {
    pub tree: FlatTree,
    #[serde(default)]
    pub highlights: Vec<HighlightCaptureInput>,
    #[serde(default)]
    pub fold_matches: Vec<FoldMatchInput>,
    #[serde(default)]
    pub subtrees: Vec<ParsedSubtree>,
}

/// [`ParsedFile`] adapter over an externally parsed [`ParsedSide`].
pub struct ExternalParsedFile<'a> {
    side: &'a ParsedSide,
    config: &'static TreeSitterConfig,
}

impl<'a> ParsedFile for ExternalParsedFile<'a> {
    type Tree = FlatTree;

    fn tree(&self) -> &Self::Tree {
        &self.side.tree
    }

    fn config(&self) -> &'static TreeSitterConfig {
        self.config
    }

    fn highlights(&self, _src: &str) -> Vec<Highlight> {
        self.side
            .highlights
            .iter()
            .filter(|c| c.start_byte < c.end_byte)
            .map(|c| (c.start_byte, c.end_byte, Cow::Owned(c.name.clone())))
            .collect()
    }

    fn highlighted_node_ids(&self, src: &str) -> Result<HighlightedNodeIds, folds::Conflict> {
        tree_sitter_parser::classify_captures(&self.side.highlights, &self.side.fold_matches, src)
    }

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
    > {
        let mut out = Vec::new();
        for sub in &self.side.subtrees {
            let lower = sub.language.to_lowercase();
            if let Some(lang) = Language::iter().find(|l| format!("{l:?}").to_lowercase() == lower)
            {
                let sub_cfg = tree_sitter_parser::from_language(lang);
                let sub_hl = tree_sitter_parser::classify_captures(
                    &sub.side.highlights,
                    &sub.side.fold_matches,
                    src,
                )?;
                out.push((sub.node_id, sub.side.tree.clone(), sub_cfg, sub_hl));
            }
        }
        Ok(out)
    }
}

/// [`ParseProvider`] backed by pre-parsed trees from an external parser (e.g. `web-tree-sitter`).
pub struct ExternalParser<'a> {
    pub lhs: Option<&'a ParsedSide>,
    pub rhs: Option<&'a ParsedSide>,
}

impl<'a> ParseProvider for ExternalParser<'a> {
    type File<'b>
        = ExternalParsedFile<'b>
    where
        Self: 'b;

    fn parse_side(
        &self,
        language: Language,
        side: Side,
        _src: &str,
    ) -> Result<Self::File<'_>, DiffError> {
        let parsed = match side {
            Side::Left => self.lhs,
            Side::Right => self.rhs,
        };
        let side = parsed.ok_or(DiffError::Unparsed { language, side })?;
        Ok(ExternalParsedFile {
            side,
            config: tree_sitter_parser::from_language(language),
        })
    }
}
