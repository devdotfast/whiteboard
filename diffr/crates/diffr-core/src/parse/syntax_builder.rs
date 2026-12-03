//! Parser-agnostic conversion from a [`SyntaxTree`] + query captures into
//! difftastic [`Syntax`] nodes.
//!
//! Both native `tree-sitter` and browser `web-tree-sitter` run through this
//! exact module so fold classification, comment/keyword/string/type tagging,
//! delimiter splitting, and trailing-token handling stay 100% identical.
use line_numbers::{LineNumber, LinePositions};
use typed_arena::Arena;

use super::folds;
use super::guess_language as guess;
use super::language_spec::{self, LanguageSpec};
use super::syntax::{self, AtomKind, FoldMetadata, MatchedPos, StringKind, Syntax};
use super::tree::{
    FlatTree, FoldMatchInput, HighlightCaptureInput, ParsedSide, SyntaxCursor, SyntaxNode,
    SyntaxTree,
};
use crate::constants::Side;
use crate::hash::{DftHashMap, DftHashSet};
use crate::options::DiffOptions;

/// Why two trees did not become syntax to match on.
#[derive(Debug)]
pub(crate) enum ToSyntaxError {
    /// The trees converted, but with too many parse errors to match on.
    ExceededParseErrorLimit(ExceededParseErrorLimit),
    /// The fold query captured one node with two ranges on this side.
    QueryConflict(folds::Conflict, Side),
}

#[derive(Debug)]
pub(crate) struct ExceededParseErrorLimit {
    /// The total number of parse errors found across both inputs.
    pub(crate) error_count: usize,
    /// The line, zero-indexed column, and side of the first parse
    /// error, if any. The right-hand side is preferred when both sides
    /// have errors.
    pub(crate) first_error_pos: Option<(LineNumber, usize, Side)>,
}

/// Parse error information accumulated while walking a syntax AST.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ParseErrors {
    /// The number of error nodes seen.
    pub(crate) count: usize,
    /// The line and zero-indexed column of the first error node seen,
    /// if any.
    pub(crate) first_pos: Option<(LineNumber, usize)>,
}

impl ParseErrors {
    /// Record an error node, remembering the position of the first one.
    pub(crate) fn record<'t, N: SyntaxNode<'t>>(&mut self, node: &N) {
        self.count += 1;
        if self.first_pos.is_none() {
            self.first_pos = Some((node.start_row().into(), node.start_col()));
        }
    }
}

#[derive(Debug)]
pub(crate) struct HighlightedNodeIds {
    pub(crate) fold_kinds: DftHashMap<usize, FoldMetadata>,
    pub(crate) keyword_ids: DftHashSet<usize>,
    pub(crate) comment_ids: DftHashSet<usize>,
    pub(crate) string_ids: DftHashSet<usize>,
    pub(crate) type_ids: DftHashSet<usize>,
}

/// Classify a highlight capture name into the same buckets used by
/// `tree_sitter_parser::tree_highlights`.
pub(crate) fn record_highlight_name(
    name: &str,
    node_id: usize,
    comment_ids: &mut DftHashSet<usize>,
    keyword_ids: &mut DftHashSet<usize>,
    string_ids: &mut DftHashSet<usize>,
    type_ids: &mut DftHashSet<usize>,
) {
    let is_comment = name == "comment" || name.starts_with("comment.");
    let is_type = name == "type"
        || name.starts_with("type.")
        || name.starts_with("storage.type.")
        || name.starts_with("keyword.type.")
        || name == "tag"
        || name == "constructor"
        || name == "label";
    let is_keyword = !is_type
        && (name == "keyword"
            || name.starts_with("keyword.")
            || name == "constant"
            || name.starts_with("constant.")
            || name == "operator"
            || name == "repeat"
            || name == "conditional"
            || name == "boolean"
            || name == "exception"
            || name == "include");
    let is_string = name == "string"
        || name.starts_with("string.")
        || name == "character"
        || name.starts_with("character.");

    // Preserve the exact precedence order of `tree_highlights`:
    // comment > keyword > string > type.
    if is_comment {
        comment_ids.insert(node_id);
    } else if is_keyword {
        keyword_ids.insert(node_id);
    } else if is_string {
        string_ids.insert(node_id);
    } else if is_type {
        type_ids.insert(node_id);
    }
}

pub(crate) fn classify_captures(
    highlights: &[HighlightCaptureInput],
    fold_matches: &[FoldMatchInput],
    src: &str,
) -> Result<HighlightedNodeIds, folds::Conflict> {
    let mut comment_ids = DftHashSet::default();
    let mut keyword_ids = DftHashSet::default();
    let mut string_ids = DftHashSet::default();
    let mut type_ids = DftHashSet::default();

    for capture in highlights {
        record_highlight_name(
            &capture.name,
            capture.node_id,
            &mut comment_ids,
            &mut keyword_ids,
            &mut string_ids,
            &mut type_ids,
        );
    }

    Ok(HighlightedNodeIds {
        fold_kinds: folds::classify_matches(fold_matches, src)?,
        comment_ids,
        keyword_ids,
        string_ids,
        type_ids,
    })
}

pub(crate) fn to_syntax_from_parsed_sides_with_limit<'a>(
    lhs_src: &str,
    rhs_src: &str,
    lhs_side: &ParsedSide,
    rhs_side: &ParsedSide,
    arena: &'a Arena<Syntax<'a>>,
    spec: &'static LanguageSpec,
    diff_options: &DiffOptions,
) -> Result<(Vec<&'a Syntax<'a>>, Vec<&'a Syntax<'a>>), ToSyntaxError> {
    let (lhs_nodes, lhs_errors) =
        to_syntax_from_parsed_side(lhs_side, lhs_src, arena, spec, diff_options.ignore_comments)
            .map_err(|conflict| ToSyntaxError::QueryConflict(conflict, Side::Left))?;
    let (rhs_nodes, rhs_errors) =
        to_syntax_from_parsed_side(rhs_side, rhs_src, arena, spec, diff_options.ignore_comments)
            .map_err(|conflict| ToSyntaxError::QueryConflict(conflict, Side::Right))?;
    syntax::init_all_info(&lhs_nodes, &rhs_nodes);

    let error_count = lhs_errors.count + rhs_errors.count;
    if error_count > diff_options.parse_error_limit {
        let first_error_pos = match (rhs_errors.first_pos, lhs_errors.first_pos) {
            (Some((line, column)), _) => Some((line, column, Side::Right)),
            (None, Some((line, column))) => Some((line, column, Side::Left)),
            (None, None) => None,
        };
        return Err(ToSyntaxError::ExceededParseErrorLimit(
            ExceededParseErrorLimit {
                error_count,
                first_error_pos,
            },
        ));
    }

    Ok((lhs_nodes, rhs_nodes))
}

pub(crate) fn to_syntax_from_parsed_side<'a>(
    side: &ParsedSide,
    src: &str,
    arena: &'a Arena<Syntax<'a>>,
    spec: &'static LanguageSpec,
    ignore_comments: bool,
) -> Result<(Vec<&'a Syntax<'a>>, ParseErrors), folds::Conflict> {
    if src.trim().is_empty() || side.tree.nodes.is_empty() {
        return Ok((vec![], ParseErrors::default()));
    }
    let highlights = classify_captures(&side.highlights, &side.fold_matches, src)?;
    let mut subtrees: DftHashMap<usize, (&FlatTree, &'static LanguageSpec, HighlightedNodeIds)> =
        DftHashMap::default();
    for sub in &side.subtrees {
        if let Some(lang) = parse_language_name(&sub.language) {
            let sub_spec = language_spec::from_language(lang);
            let sub_hl = classify_captures(&sub.side.highlights, &sub.side.fold_matches, src)?;
            subtrees.insert(sub.node_id, (&sub.side.tree, sub_spec, sub_hl));
        }
    }
    Ok(to_syntax_from_tree(
        &side.tree,
        src,
        arena,
        spec,
        &highlights,
        &subtrees,
        ignore_comments,
    ))
}

pub(crate) fn comment_positions_from_parsed_side(
    side: &ParsedSide,
    src: &str,
    spec: &'static LanguageSpec,
) -> Vec<MatchedPos> {
    let arena = Arena::new();
    let (nodes, _errors) = to_syntax_from_parsed_side(side, src, &arena, spec, false)
        .expect("a tree that converted once converts again");
    syntax::comment_positions(&nodes)
        .into_iter()
        .map(|pos| MatchedPos {
            kind: syntax::MatchKind::Ignored {
                highlight: syntax::TokenKind::Atom(AtomKind::Comment),
            },
            pos,
        })
        .collect()
}

fn parse_language_name(name: &str) -> Option<guess::Language> {
    use strum::IntoEnumIterator as _;
    let lower = name.to_lowercase();
    guess::Language::iter().find(|lang| format!("{lang:?}").to_lowercase() == lower)
}

/// Core generic AST-to-Syntax conversion shared by native `tree_sitter::Tree`
/// and browser [`FlatTree`].
pub(crate) fn to_syntax_from_tree<'a, T: SyntaxTree>(
    tree: &T,
    src: &str,
    arena: &'a Arena<Syntax<'a>>,
    spec: &'static LanguageSpec,
    highlights: &HighlightedNodeIds,
    subtrees: &DftHashMap<usize, (&T, &'static LanguageSpec, HighlightedNodeIds)>,
    ignore_comments: bool,
) -> (Vec<&'a Syntax<'a>>, ParseErrors) {
    let nl_pos = LinePositions::from(src);
    let mut cursor = tree.walk();

    let mut errors = ParseErrors::default();
    let root_node = cursor.node();
    if root_node.is_error() {
        errors.record(&root_node);
    }

    // The tree always has a single root, whereas we want nodes for
    // each top level syntax item.
    if !cursor.goto_first_child() {
        return (vec![], errors);
    }

    let nodes = all_syntaxes_from_cursor(
        arena,
        src,
        &nl_pos,
        &mut cursor,
        &mut errors,
        spec,
        highlights,
        subtrees,
        ignore_comments,
    );
    (nodes, errors)
}

fn child_tokens<'a, 't, C: SyntaxCursor<'t>>(src: &'a str, cursor: &mut C) -> Vec<Option<&'a str>> {
    let mut tokens = vec![];

    cursor.goto_first_child();
    loop {
        let node = cursor.node();

        // We're only interested in tree-sitter nodes that are plain tokens,
        // not lists or comments.
        if node.child_count() > 1 || node.is_extra() {
            tokens.push(None);
        } else {
            tokens.push(Some(&src[node.start_byte()..node.end_byte()]));
        }

        if !cursor.goto_next_sibling() {
            break;
        }
    }
    cursor.goto_parent();

    tokens
}

fn find_delim_positions<'t, C: SyntaxCursor<'t>>(
    src: &str,
    cursor: &mut C,
    lang_delims: &[(&str, &str)],
) -> Option<(usize, usize)> {
    let tokens = child_tokens(src, cursor);

    for (i, token) in tokens.iter().enumerate() {
        for (open_delim, close_delim) in lang_delims {
            if *token == Some(open_delim) {
                for (j, token) in tokens.iter().skip(i + 1).enumerate() {
                    if *token == Some(close_delim) {
                        return Some((i, i + 1 + j));
                    }
                }
            }
        }
    }

    None
}

fn all_syntaxes_from_cursor<'a, 't, T: SyntaxTree>(
    arena: &'a Arena<Syntax<'a>>,
    src: &str,
    nl_pos: &LinePositions,
    cursor: &mut T::Cursor<'t>,
    errors: &mut ParseErrors,
    spec: &LanguageSpec,
    highlights: &HighlightedNodeIds,
    subtrees: &DftHashMap<usize, (&T, &'static LanguageSpec, HighlightedNodeIds)>,
    ignore_comments: bool,
) -> Vec<&'a Syntax<'a>> {
    let mut nodes: Vec<&Syntax> = vec![];

    loop {
        nodes.extend(syntax_from_cursor(
            arena,
            src,
            nl_pos,
            cursor,
            errors,
            spec,
            highlights,
            subtrees,
            ignore_comments,
        ));

        if !cursor.goto_next_sibling() {
            break;
        }
    }

    nodes
}

fn syntax_from_cursor<'a, 't, T: SyntaxTree>(
    arena: &'a Arena<Syntax<'a>>,
    src: &str,
    nl_pos: &LinePositions,
    cursor: &mut T::Cursor<'t>,
    errors: &mut ParseErrors,
    spec: &LanguageSpec,
    highlights: &HighlightedNodeIds,
    subtrees: &DftHashMap<usize, (&T, &'static LanguageSpec, HighlightedNodeIds)>,
    ignore_comments: bool,
) -> Option<&'a Syntax<'a>> {
    let node = cursor.node();

    // See if we should go into a sub-document instead (e.g. embedded JavaScript in HTML).
    if let Some((subtree, subspec, subhighlights)) = subtrees.get(&node.id()) {
        let mut sub_cursor = subtree.walk();
        return syntax_from_cursor::<T>(
            arena,
            src,
            nl_pos,
            &mut sub_cursor,
            errors,
            subspec,
            subhighlights,
            &DftHashMap::default(),
            ignore_comments,
        );
    }

    if node.is_error() {
        errors.record(&node);
    }

    let syntax =
        if spec.atom_nodes.contains(node.kind()) || highlights.comment_ids.contains(&node.id()) {
            atom_from_cursor(arena, src, nl_pos, cursor, highlights, ignore_comments)
        } else if highlights.keyword_ids.contains(&node.id()) && node.child_count() == 1 {
            atom_from_cursor(arena, src, nl_pos, cursor, highlights, ignore_comments)
        } else if node.child_count() > 0 {
            Some(list_from_cursor(
                arena,
                src,
                nl_pos,
                cursor,
                errors,
                spec,
                highlights,
                subtrees,
                ignore_comments,
            ))
        } else {
            atom_from_cursor(arena, src, nl_pos, cursor, highlights, ignore_comments)
        }?;
    Some(syntax)
}

fn can_ignore_last_child<'t, N: SyntaxNode<'t>>(
    spec: &LanguageSpec,
    node: &N,
    children: &[&Syntax<'_>],
) -> bool {
    for (node_kind, token_str) in &spec.ignore_trailing_tokens {
        if node.kind() != *node_kind {
            continue;
        }

        if let Some(Syntax::Atom { content, .. }) = children.last() {
            if content == token_str {
                return true;
            }
        }
    }

    false
}

fn list_from_cursor<'a, 't, T: SyntaxTree>(
    arena: &'a Arena<Syntax<'a>>,
    src: &str,
    nl_pos: &LinePositions,
    cursor: &mut T::Cursor<'t>,
    errors: &mut ParseErrors,
    spec: &LanguageSpec,
    highlights: &HighlightedNodeIds,
    subtrees: &DftHashMap<usize, (&T, &'static LanguageSpec, HighlightedNodeIds)>,
    ignore_comments: bool,
) -> &'a Syntax<'a> {
    let list_root_node = cursor.node();

    let outer_open_content = "";
    let outer_open_position =
        nl_pos.from_region(list_root_node.start_byte(), list_root_node.start_byte());
    let outer_close_content = "";
    let outer_close_position =
        nl_pos.from_region(list_root_node.end_byte(), list_root_node.end_byte());

    let (i, j) = match find_delim_positions(src, cursor, &spec.delimiter_tokens) {
        Some((i, j)) => (i as isize, j as isize),
        None => (-1, list_root_node.child_count() as isize),
    };

    let mut inner_open_content = outer_open_content;
    let mut inner_open_position = outer_open_position.clone();
    let mut inner_close_content = outer_close_content;
    let mut inner_close_position = outer_close_position.clone();

    let mut before_delim = vec![];
    let mut between_delim = vec![];
    let mut after_delim = vec![];

    let mut node_i = 0;
    cursor.goto_first_child();
    loop {
        let node = cursor.node();
        if node_i < i {
            before_delim.extend(syntax_from_cursor(
                arena,
                src,
                nl_pos,
                cursor,
                errors,
                spec,
                highlights,
                subtrees,
                ignore_comments,
            ));
        } else if node_i == i {
            inner_open_content = &src[node.start_byte()..node.end_byte()];
            inner_open_position = nl_pos.from_region(node.start_byte(), node.end_byte());
        } else if node_i < j {
            between_delim.extend(syntax_from_cursor(
                arena,
                src,
                nl_pos,
                cursor,
                errors,
                spec,
                highlights,
                subtrees,
                ignore_comments,
            ));
        } else if node_i == j {
            inner_close_content = &src[node.start_byte()..node.end_byte()];
            inner_close_position = nl_pos.from_region(node.start_byte(), node.end_byte());
        } else if node_i > j {
            after_delim.extend(syntax_from_cursor(
                arena,
                src,
                nl_pos,
                cursor,
                errors,
                spec,
                highlights,
                subtrees,
                ignore_comments,
            ));
        }

        if !cursor.goto_next_sibling() {
            break;
        }
        node_i += 1;
    }
    cursor.goto_parent();

    if can_ignore_last_child(spec, &list_root_node, &between_delim) {
        if let Some(Syntax::Atom {
            position, content, ..
        }) = between_delim.pop()
        {
            let position = position.clone();
            let new_last_child =
                Syntax::new_atom(arena, position, content.clone(), AtomKind::CanIgnore);
            between_delim.push(new_last_child);
        }
    }

    let fold = highlights.fold_kinds.get(&list_root_node.id()).cloned();
    let simple_list = before_delim.is_empty() && after_delim.is_empty();
    let inner_list = Syntax::new_list_with_fold(
        arena,
        inner_open_content,
        inner_open_position,
        between_delim,
        inner_close_content,
        inner_close_position,
        if simple_list { fold.clone() } else { None },
    );

    if before_delim.is_empty() && after_delim.is_empty() {
        inner_list
    } else {
        let mut children = before_delim;
        children.push(inner_list);
        children.append(&mut after_delim);

        Syntax::new_list_with_fold(
            arena,
            outer_open_content,
            outer_open_position,
            children,
            outer_close_content,
            outer_close_position,
            fold,
        )
    }
}

fn atom_from_cursor<'a, 't, C: SyntaxCursor<'t>>(
    arena: &'a Arena<Syntax<'a>>,
    src: &str,
    nl_pos: &LinePositions,
    cursor: &mut C,
    highlights: &HighlightedNodeIds,
    ignore_comments: bool,
) -> Option<&'a Syntax<'a>> {
    let node = cursor.node();
    let position = nl_pos.from_region(node.start_byte(), node.end_byte());
    let mut content = &src[node.start_byte()..node.end_byte()];

    if node.kind() == "\n" {
        return None;
    }

    if node.kind() == "jsx_text" {
        content = content.trim();
    }

    let is_highlighted = highlights.keyword_ids.contains(&node.id())
        || highlights.string_ids.contains(&node.id())
        || highlights.type_ids.contains(&node.id());

    let is_extra_comment = !is_highlighted && node.is_extra();

    let highlight = if node.is_error() {
        AtomKind::TreeSitterError
    } else if node.kind() == "comment"
        || highlights.comment_ids.contains(&node.id())
        || is_extra_comment
    {
        if ignore_comments {
            return None;
        }

        AtomKind::Comment
    } else if highlights.keyword_ids.contains(&node.id()) {
        AtomKind::Keyword
    } else if highlights.string_ids.contains(&node.id()) {
        AtomKind::String(StringKind::StringLiteral)
    } else if highlights.type_ids.contains(&node.id()) {
        AtomKind::Type
    } else if node.kind() == "CharData" || node.kind() == "text" {
        AtomKind::String(StringKind::Text)
    } else {
        AtomKind::Normal
    };

    Some(Syntax::new_atom_with_fold(
        arena,
        position,
        content.to_owned(),
        highlight,
        highlights.fold_kinds.get(&node.id()).cloned(),
    ))
}
