//! Native `tree-sitter` + `diffr-grammars` implementation of [`ParseProvider`].
//!
//! This is the single module in `diffr-core` that depends on `tree-sitter` and
//! `diffr-grammars`; everything else operates through [`ParseProvider`] and
//! [`SyntaxTree`].
use std::borrow::Cow;
use std::sync::{Arc, LazyLock, Mutex};

use streaming_iterator::StreamingIterator as _;
use tree_sitter as ts;
use typed_arena::Arena;

use super::folds;
use super::guess_language::Language;
use super::query::node_range;
use super::syntax::Syntax;
use super::tree::{FlatNode, FlatTree, HighlightCaptureInput, ParsedSide, ParsedSubtree, NO_NODE};
use super::tree::{
    FoldCapture, FoldMatchInput, ParseProvider, ParsedFile, SyntaxCursor, SyntaxNode, SyntaxTree,
};
use super::tree_sitter_parser::{self, HighlightedNodeIds, TreeSitterConfig};
use crate::config::{LanguageParams, Params};
use crate::constants::Side;
use crate::engine::DiffError;
use crate::hash::{DftHashMap, DftHashSet};
use crate::summary::Highlight;

pub struct NativeSubLanguage {
    pub(crate) query: ts::Query,
    pub(crate) parse_as: Language,
}

pub struct NativeLanguageConfig {
    pub(crate) spec: &'static TreeSitterConfig,
    pub(crate) language: ts::Language,
    pub(crate) highlight_query: ts::Query,
    pub(crate) sub_languages: Vec<NativeSubLanguage>,
}

pub fn from_language(language: Language) -> &'static NativeLanguageConfig {
    static CONFIG_CACHE: LazyLock<Mutex<DftHashMap<Language, &'static NativeLanguageConfig>>> =
        LazyLock::new(|| Mutex::new(DftHashMap::default()));
    let mut cache = CONFIG_CACHE.lock().unwrap();
    cache
        .entry(language)
        .or_insert_with(|| Box::leak(Box::new(build_native_config(language))))
}

fn grammar_for_language(language: Language) -> ts::Language {
    use Language::*;
    let language_fn = match language {
        Ada => diffr_grammars::ADA,
        Apex => diffr_grammars::APEX,
        Asm => diffr_grammars::ASM,
        Bash => diffr_grammars::BASH,
        C => diffr_grammars::C,
        CPlusPlus => diffr_grammars::CPP,
        Clojure => diffr_grammars::CLOJURE_ORCHARD,
        CMake => diffr_grammars::CMAKE,
        CommonLisp => diffr_grammars::COMMONLISP,
        CSharp => diffr_grammars::C_SHARP,
        Css => diffr_grammars::CSS,
        Dart => diffr_grammars::DART_ORCHARD,
        DeviceTree => diffr_grammars::DEVICETREE,
        Dockerfile => diffr_grammars::CONTAINERFILE,
        Elixir => diffr_grammars::ELIXIR,
        Elm => diffr_grammars::ELM,
        EmacsLisp => diffr_grammars::ELISP,
        Erlang => diffr_grammars::ERLANG,
        Fish => diffr_grammars::FISH,
        FSharp => diffr_grammars::FSHARP,
        Fortran => diffr_grammars::FORTRAN,
        Gleam => diffr_grammars::GLEAM,
        Go => diffr_grammars::GO,
        Haskell => diffr_grammars::HASKELL,
        Hcl => diffr_grammars::HCL,
        Html => diffr_grammars::HTML,
        Janet => diffr_grammars::JANET_SIMPLE,
        Java => diffr_grammars::JAVA_ORCHARD,
        JavaScript | JavascriptJsx => diffr_grammars::JAVASCRIPT,
        Json => diffr_grammars::JSON,
        Julia => diffr_grammars::JULIA,
        Kotlin => diffr_grammars::KOTLIN,
        LaTeX => diffr_grammars::LATEX,
        Lua => diffr_grammars::LUA,
        Make => diffr_grammars::MAKE,
        Newick => diffr_grammars::NEWICK,
        Nix => diffr_grammars::NIX,
        ObjC => diffr_grammars::OBJC,
        OCaml => diffr_grammars::OCAML,
        OCamlInterface => diffr_grammars::OCAML_INTERFACE,
        Pascal => diffr_grammars::PASCAL,
        Perl => diffr_grammars::PERL,
        Php => diffr_grammars::PHP,
        Proto => diffr_grammars::PROTO,
        Python => diffr_grammars::PYTHON,
        Qml => diffr_grammars::QMLJS,
        R => diffr_grammars::R,
        Racket => diffr_grammars::RACKET,
        Ruby => diffr_grammars::RUBY,
        Rust => diffr_grammars::RUST_ORCHARD,
        Scala => diffr_grammars::SCALA,
        Scheme => diffr_grammars::SCHEME,
        Smali => diffr_grammars::SMALI,
        Solidity => diffr_grammars::SOLIDITY,
        Sql => diffr_grammars::SQL,
        Swift => diffr_grammars::SWIFT,
        Toml => diffr_grammars::TOML,
        TypeScript => diffr_grammars::TYPESCRIPT,
        TypeScriptTsx => diffr_grammars::TSX_DIFFR,
        Xml => diffr_grammars::XML,
        Yaml => diffr_grammars::YAML,
        Verilog => diffr_grammars::VERILOG,
        Vhdl => diffr_grammars::VHDL,
        Zig => diffr_grammars::ZIG,
    };
    ts::Language::new(language_fn)
}

fn build_native_config(language: Language) -> NativeLanguageConfig {
    let spec = tree_sitter_parser::from_language(language);
    let ts_language = grammar_for_language(language);
    let highlight_query = ts::Query::new(&ts_language, &spec.highlight_query).unwrap();
    let sub_languages = spec
        .sub_languages
        .iter()
        .map(|sub| NativeSubLanguage {
            query: ts::Query::new(&ts_language, sub.query).unwrap(),
            parse_as: sub.parse_as,
        })
        .collect();
    NativeLanguageConfig {
        spec,
        language: ts_language,
        highlight_query,
        sub_languages,
    }
}

impl<'t> SyntaxNode<'t> for ts::Node<'t> {
    fn id(&self) -> usize {
        ts::Node::id(self)
    }
    fn kind(&self) -> &'t str {
        ts::Node::kind(self)
    }
    fn start_byte(&self) -> usize {
        ts::Node::start_byte(self)
    }
    fn end_byte(&self) -> usize {
        ts::Node::end_byte(self)
    }
    fn start_row(&self) -> u32 {
        ts::Node::start_position(self).row as u32
    }
    fn start_col(&self) -> usize {
        ts::Node::start_position(self).column
    }
    fn end_row(&self) -> u32 {
        ts::Node::end_position(self).row as u32
    }
    fn end_col(&self) -> usize {
        ts::Node::end_position(self).column
    }
    fn is_error(&self) -> bool {
        ts::Node::is_error(self)
    }
    fn is_extra(&self) -> bool {
        ts::Node::is_extra(self)
    }
    fn child_count(&self) -> usize {
        ts::Node::child_count(self)
    }
}

impl<'t> SyntaxCursor<'t> for ts::TreeCursor<'t> {
    type Node = ts::Node<'t>;

    fn node(&self) -> Self::Node {
        ts::TreeCursor::node(self)
    }
    fn goto_first_child(&mut self) -> bool {
        ts::TreeCursor::goto_first_child(self)
    }
    fn goto_next_sibling(&mut self) -> bool {
        ts::TreeCursor::goto_next_sibling(self)
    }
    fn goto_parent(&mut self) -> bool {
        ts::TreeCursor::goto_parent(self)
    }
}

impl SyntaxTree for ts::Tree {
    type Cursor<'t> = ts::TreeCursor<'t>;

    fn walk(&self) -> Self::Cursor<'_> {
        ts::Tree::walk(self)
    }
}

pub fn to_tree(src: &str, config: &NativeLanguageConfig) -> ts::Tree {
    let mut parser = ts::Parser::new();
    parser
        .set_language(&config.language)
        .expect("Incompatible tree-sitter version");
    parser.parse(src, None).unwrap()
}

fn node_depth(node: ts::Node<'_>) -> usize {
    let mut d = 0;
    let mut at = node;
    while let Some(parent) = at.parent() {
        d += 1;
        at = parent;
    }
    d
}

pub(crate) fn collect_native_matches(
    tree: &ts::Tree,
    src: &str,
    compiled: &crate::config::query::AnnotationQuery,
) -> Vec<FoldMatchInput> {
    let query = &compiled.query;
    let capture_names = query.capture_names();
    let mut cursor = ts::QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), src.as_bytes());
    let mut out = Vec::new();
    while let Some(matched) = matches.next() {
        let pattern = &compiled.patterns[matched.pattern_index];
        let captures = matched
            .captures
            .iter()
            .map(|capture| {
                let node = capture.node;
                let range = node_range(node);
                FoldCapture {
                    name: capture_names[capture.index as usize].to_owned(),
                    node_id: node.id(),
                    kind: node.kind().to_owned(),
                    start_byte: node.start_byte(),
                    end_byte: node.end_byte(),
                    start_row: range.start.line.0,
                    start_col: range.start.byte_column,
                    end_row: range.end.line.0,
                    end_col: range.end.byte_column,
                    depth: node_depth(node),
                }
            })
            .collect();
        out.push(FoldMatchInput {
            tags: pattern.tags.clone(),
            source_name: compiled.sources[pattern.source].clone(),
            captures,
        });
    }
    out
}

fn native_highlighted_node_ids(
    tree: &ts::Tree,
    src: &str,
    config: &LanguageParams,
) -> Result<HighlightedNodeIds, folds::Conflict> {
    let cn = config.parser.highlight_query.capture_names();
    let mut qc = ts::QueryCursor::new();
    let mut q_matches = qc.matches(
        &config.parser.highlight_query,
        tree.root_node(),
        src.as_bytes(),
    );
    let mut comment_ids = DftHashSet::default();
    let mut keyword_ids = DftHashSet::default();
    let mut string_ids = DftHashSet::default();
    let mut type_ids = DftHashSet::default();
    while let Some(m) = q_matches.next() {
        for c in m.captures {
            tree_sitter_parser::record_highlight_name(
                cn[c.index as usize],
                c.node.id(),
                &mut comment_ids,
                &mut keyword_ids,
                &mut string_ids,
                &mut type_ids,
            );
        }
    }
    let fold_matches = collect_native_matches(tree, src, &config.query);
    Ok(HighlightedNodeIds {
        fold_kinds: folds::classify_matches(&fold_matches, src)?,
        comment_ids,
        keyword_ids,
        string_ids,
        type_ids,
    })
}

pub struct NativeParsedFile {
    tree: ts::Tree,
    config: Arc<LanguageParams>,
}

impl ParsedFile for NativeParsedFile {
    type Tree = ts::Tree;

    fn tree(&self) -> &Self::Tree {
        &self.tree
    }

    fn config(&self) -> &'static TreeSitterConfig {
        self.config.parser.spec
    }

    fn highlights(&self, src: &str) -> Vec<Highlight> {
        let names = self.config.parser.highlight_query.capture_names();
        let mut cursor = ts::QueryCursor::new();
        let mut matches = cursor.matches(
            &self.config.parser.highlight_query,
            self.tree.root_node(),
            src.as_bytes(),
        );
        let mut captures = Vec::new();
        while let Some(matched) = matches.next() {
            for capture in matched.captures {
                let node = capture.node;
                if node.start_byte() < node.end_byte() {
                    captures.push((
                        node.start_byte(),
                        node.end_byte(),
                        Cow::Borrowed(names[capture.index as usize]),
                    ));
                }
            }
        }
        captures
    }

    fn highlighted_node_ids(&self, src: &str) -> Result<HighlightedNodeIds, folds::Conflict> {
        native_highlighted_node_ids(&self.tree, src, &self.config)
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
        let mut subtrees = Vec::new();
        for (language, subconfig) in self.config.sub_languages() {
            let mut query_cursor = ts::QueryCursor::new();
            let mut query_matches =
                query_cursor.matches(&language.query, self.tree.root_node(), src.as_bytes());
            while let Some(m) = query_matches.next() {
                let node = m.nodes_for_capture_index(0).next().unwrap();
                if node.byte_range().is_empty() {
                    continue;
                }
                let mut parser = ts::Parser::new();
                parser
                    .set_language(&subconfig.parser.language)
                    .expect("Incompatible tree-sitter version");
                parser
                    .set_included_ranges(&[node.range()])
                    .expect("Incompatible tree-sitter version");
                let subtree = parser.parse(src, None).unwrap();
                let sub_highlights = native_highlighted_node_ids(&subtree, src, subconfig)?;
                subtrees.push((node.id(), subtree, subconfig.parser.spec, sub_highlights));
            }
        }
        Ok(subtrees)
    }
}

/// [`ParseProvider`] backed by native `tree-sitter` and `diffr-grammars`.
pub struct NativeParser<'a>(pub &'a Params);

impl<'a> ParseProvider for NativeParser<'a> {
    type File<'b>
        = NativeParsedFile
    where
        Self: 'b;

    fn parse_side(
        &self,
        language: Language,
        _side: Side,
        src: &str,
    ) -> Result<Self::File<'_>, DiffError> {
        let config = Arc::clone(self.0.language(language)?);
        let tree = to_tree(src, config.parser);
        Ok(NativeParsedFile { tree, config })
    }
}

/// Parse `src` with native tree-sitter and convert to difftastic [`Syntax`].
pub fn parse<'a>(
    arena: &'a Arena<Syntax<'a>>,
    src: &str,
    config: &Arc<LanguageParams>,
    ignore_comments: bool,
) -> Result<Vec<&'a Syntax<'a>>, folds::Conflict> {
    let parsed = NativeParsedFile {
        tree: to_tree(src, config.parser),
        config: Arc::clone(config),
    };
    let (nodes, _errors) = tree_sitter_parser::to_syntax(&parsed, src, arena, ignore_comments)?;
    Ok(nodes)
}

pub fn print_tree(src: &str, tree: &ts::Tree) {
    let mut cursor = tree.walk();
    print_cursor(src, &mut cursor, 0);
}

fn print_cursor(src: &str, cursor: &mut ts::TreeCursor, depth: usize) {
    loop {
        let node = cursor.node();
        let formatted_node = format!(
            "{} {} - {}",
            node.kind().replace('\n', "\\n"),
            node.start_position(),
            node.end_position()
        );
        if node.child_count() == 0 {
            let node_src = &src[node.start_byte()..node.end_byte()];
            println!("{}{} {:?}", "  ".repeat(depth), formatted_node, node_src);
        } else {
            println!("{}{}", "  ".repeat(depth), formatted_node);
        }
        if cursor.goto_first_child() {
            print_cursor(src, cursor, depth + 1);
            cursor.goto_parent();
        }
        if !cursor.goto_next_sibling() {
            break;
        }
    }
}

impl FlatTree {
    pub(crate) fn from_ts_tree(tree: &ts::Tree) -> Self {
        let mut nodes = Vec::new();
        let mut cursor = tree.walk();
        flatten_node(&mut cursor, NO_NODE, &mut nodes);
        Self { nodes }
    }
}

fn flatten_node(cursor: &mut ts::TreeCursor<'_>, parent: u32, out: &mut Vec<FlatNode>) -> u32 {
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

/// The tree `web-tree-sitter` gives diffr-web for `src`, built natively.
pub fn external_side(
    params: &Params,
    language: Language,
    src: &str,
) -> Result<ParsedSide, DiffError> {
    let config = params.language(language)?;
    Ok(snapshot_parsed_side(
        &to_tree(src, config.parser),
        src,
        config,
    ))
}

pub(crate) fn snapshot_parsed_side(
    tree: &ts::Tree,
    src: &str,
    config: &LanguageParams,
) -> ParsedSide {
    let names = config.parser.highlight_query.capture_names();
    let mut qc = ts::QueryCursor::new();
    let mut matches = qc.matches(
        &config.parser.highlight_query,
        tree.root_node(),
        src.as_bytes(),
    );
    let mut highlights = Vec::new();
    while let Some(matched) = matches.next() {
        for capture in matched.captures {
            let node = capture.node;
            highlights.push(HighlightCaptureInput {
                node_id: node.id(),
                start_byte: node.start_byte(),
                end_byte: node.end_byte(),
                name: names[capture.index as usize].to_owned(),
            });
        }
    }
    let fold_matches = collect_native_matches(tree, src, &config.query);
    let mut subtrees = Vec::new();
    for (language, subconfig) in config.sub_languages() {
        let mut query_cursor = ts::QueryCursor::new();
        let mut query_matches =
            query_cursor.matches(&language.query, tree.root_node(), src.as_bytes());
        while let Some(m) = query_matches.next() {
            let node = m.nodes_for_capture_index(0).next().unwrap();
            if node.byte_range().is_empty() {
                continue;
            }
            let mut parser = ts::Parser::new();
            parser
                .set_language(&subconfig.parser.language)
                .expect("Incompatible tree-sitter version");
            parser
                .set_included_ranges(&[node.range()])
                .expect("Incompatible tree-sitter version");
            let subtree = parser.parse(src, None).unwrap();
            let sub_side = snapshot_parsed_side(&subtree, src, subconfig);
            subtrees.push(ParsedSubtree {
                node_id: node.id(),
                language: format!("{:?}", language.parse_as).to_lowercase(),
                side: sub_side,
            });
        }
    }
    ParsedSide {
        tree: FlatTree::from_ts_tree(tree),
        highlights,
        fold_matches,
        subtrees,
    }
}
