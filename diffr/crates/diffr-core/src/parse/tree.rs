//! Parser-agnostic syntax tree and query-capture seam.
//!
//! Native `diffr` implements [`SyntaxTree`] directly over `tree_sitter::Tree`
//! with zero extra copying. Browser `diffr-web` populates [`FlatTree`] and
//! capture structs from `web-tree-sitter` in JavaScript and feeds them into
//! the exact same `diffr-core` fold, syntax, diff, and shaping pipeline.
use crate::lines::{SourcePosition, SourceRange};
use serde::{Deserialize, Serialize};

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

#[cfg(feature = "native-grammars")]
mod native {
    use super::*;

    impl<'t> SyntaxNode<'t> for tree_sitter::Node<'t> {
        fn id(&self) -> usize {
            tree_sitter::Node::id(self)
        }
        fn kind(&self) -> &'t str {
            tree_sitter::Node::kind(self)
        }
        fn start_byte(&self) -> usize {
            tree_sitter::Node::start_byte(self)
        }
        fn end_byte(&self) -> usize {
            tree_sitter::Node::end_byte(self)
        }
        fn start_row(&self) -> u32 {
            tree_sitter::Node::start_position(self).row as u32
        }
        fn start_col(&self) -> usize {
            tree_sitter::Node::start_position(self).column
        }
        fn end_row(&self) -> u32 {
            tree_sitter::Node::end_position(self).row as u32
        }
        fn end_col(&self) -> usize {
            tree_sitter::Node::end_position(self).column
        }
        fn is_error(&self) -> bool {
            tree_sitter::Node::is_error(self)
        }
        fn is_extra(&self) -> bool {
            tree_sitter::Node::is_extra(self)
        }
        fn child_count(&self) -> usize {
            tree_sitter::Node::child_count(self)
        }
    }

    impl<'t> SyntaxCursor<'t> for tree_sitter::TreeCursor<'t> {
        type Node = tree_sitter::Node<'t>;

        fn node(&self) -> Self::Node {
            tree_sitter::TreeCursor::node(self)
        }
        fn goto_first_child(&mut self) -> bool {
            tree_sitter::TreeCursor::goto_first_child(self)
        }
        fn goto_next_sibling(&mut self) -> bool {
            tree_sitter::TreeCursor::goto_next_sibling(self)
        }
        fn goto_parent(&mut self) -> bool {
            tree_sitter::TreeCursor::goto_parent(self)
        }
    }

    impl SyntaxTree for tree_sitter::Tree {
        type Cursor<'t> = tree_sitter::TreeCursor<'t>;

        fn walk(&self) -> Self::Cursor<'_> {
            tree_sitter::Tree::walk(self)
        }
    }

    impl FlatTree {
        /// Snapshot a native `tree_sitter::Tree` into a [`FlatTree`].
        /// Used by golden parity tests to verify identical output across both
        /// implementations of [`SyntaxTree`].
        pub fn from_ts_tree(tree: &tree_sitter::Tree) -> Self {
            let mut nodes = Vec::new();
            let mut cursor = tree.walk();
            flatten_node(&mut cursor, NO_NODE, &mut nodes);
            Self { nodes }
        }
    }

    fn flatten_node(
        cursor: &mut tree_sitter::TreeCursor<'_>,
        parent: u32,
        out: &mut Vec<FlatNode>,
    ) -> u32 {
        let node = cursor.node();
        let start = node.start_position();
        let end = node.end_position();
        let idx = out.len() as u32;
        out.push(FlatNode {
            id: node.id(),
            kind: node.kind().to_owned(),
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            start_row: start.row as u32,
            start_col: start.column,
            end_row: end.row as u32,
            end_col: end.column,
            is_error: node.is_error(),
            is_extra: node.is_extra(),
            parent,
            first_child: NO_NODE,
            next_sibling: NO_NODE,
            child_count: node.child_count() as u32,
        });
        if cursor.goto_first_child() {
            let mut prev_sibling: Option<u32> = None;
            loop {
                let child_idx = flatten_node(cursor, idx, out);
                if let Some(prev) = prev_sibling {
                    out[prev as usize].next_sibling = child_idx;
                } else {
                    out[idx as usize].first_child = child_idx;
                }
                prev_sibling = Some(child_idx);
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
            cursor.goto_parent();
        }
        idx
    }
}
