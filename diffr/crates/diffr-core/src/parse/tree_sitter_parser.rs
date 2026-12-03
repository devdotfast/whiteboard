//! Native tree-sitter parser adapter over [`super::language_spec`] and
//! [`super::syntax_builder`].
use std::sync::{LazyLock, Mutex};

use streaming_iterator::StreamingIterator as _;
use tree_sitter as ts;
use typed_arena::Arena;

use super::folds;
use super::language_spec::{self, LanguageSpec};
use super::syntax::{self, AtomKind, MatchedPos, Syntax};
use super::syntax_builder::{
    self, ExceededParseErrorLimit, HighlightedNodeIds, ParseErrors, ToSyntaxError,
};
use super::tree::{FlatTree, HighlightCaptureInput, ParsedSide, ParsedSubtree};
use crate::config::LanguageParams;
use crate::constants::Side;
use crate::hash::{DftHashMap, DftHashSet};
use crate::options::DiffOptions;
use crate::parse::guess_language as guess;
use crate::summary::Highlight;

/// A language may contain certain nodes that are in other languages
/// and should be parsed as such (e.g. HTML `<script>` nodes
/// containing JavaScript).
pub(crate) struct TreeSitterSubLanguage {
    query: ts::Query,
    pub(crate) parse_as: guess::Language,
}

/// Configuration for a native tree-sitter parser.
pub struct TreeSitterConfig {
    pub(crate) spec: &'static LanguageSpec,
    pub(crate) language: ts::Language,
    highlight_query: ts::Query,
    pub(crate) sub_languages: Vec<TreeSitterSubLanguage>,
}

pub fn from_language(language: guess::Language) -> &'static TreeSitterConfig {
    static CONFIG_CACHE: LazyLock<Mutex<DftHashMap<guess::Language, &'static TreeSitterConfig>>> =
        LazyLock::new(|| Mutex::new(DftHashMap::default()));

    let mut cache = CONFIG_CACHE.lock().unwrap();
    cache
        .entry(language)
        .or_insert_with(|| Box::leak(Box::new(build_config(language))))
}

fn grammar_for_language(language: guess::Language) -> ts::Language {
    use guess::Language::*;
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

fn build_config(language: guess::Language) -> TreeSitterConfig {
    let spec = language_spec::from_language(language);
    let ts_language = grammar_for_language(language);
    let highlight_query = ts::Query::new(&ts_language, &spec.highlight_query).unwrap();
    let sub_languages = spec
        .sub_languages
        .iter()
        .map(|sub| TreeSitterSubLanguage {
            query: ts::Query::new(&ts_language, sub.query).unwrap(),
            parse_as: sub.parse_as,
        })
        .collect();
    TreeSitterConfig {
        spec,
        language: ts_language,
        highlight_query,
        sub_languages,
    }
}

/// Parse `src` with tree-sitter.
pub fn to_tree(src: &str, config: &TreeSitterConfig) -> tree_sitter::Tree {
    let mut parser = ts::Parser::new();
    parser
        .set_language(&config.language)
        .expect("Incompatible tree-sitter version");

    parser.parse(src, None).unwrap()
}

#[derive(Debug)]
pub(crate) struct ExceededByteLimit(pub(crate) usize);

pub(crate) fn to_tree_with_limit(
    diff_options: &DiffOptions,
    config: &TreeSitterConfig,
    lhs_src: &str,
    rhs_src: &str,
) -> Result<(tree_sitter::Tree, tree_sitter::Tree), ExceededByteLimit> {
    if lhs_src.len() > diff_options.byte_limit || rhs_src.len() > diff_options.byte_limit {
        let num_bytes = std::cmp::max(lhs_src.len(), rhs_src.len());
        return Err(ExceededByteLimit(num_bytes));
    }

    Ok((to_tree(lhs_src, config), to_tree(rhs_src, config)))
}

pub(crate) fn parse_subtrees(
    src: &str,
    config: &LanguageParams,
    tree: &tree_sitter::Tree,
) -> Result<
    DftHashMap<
        usize,
        (
            tree_sitter::Tree,
            &'static LanguageSpec,
            HighlightedNodeIds,
        ),
    >,
    folds::Conflict,
> {
    let mut subtrees = DftHashMap::default();

    for (language, subconfig) in config.sub_languages() {
        let mut query_cursor = tree_sitter::QueryCursor::new();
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
            let sub_highlights = tree_highlights(&subtree, src, subconfig)?;

            subtrees.insert(node.id(), (subtree, subconfig.parser.spec, sub_highlights));
        }
    }

    Ok(subtrees)
}

fn tree_highlights(
    tree: &tree_sitter::Tree,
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
            syntax_builder::record_highlight_name(
                cn[c.index as usize],
                c.node.id(),
                &mut comment_ids,
                &mut keyword_ids,
                &mut string_ids,
                &mut type_ids,
            );
        }
    }

    Ok(HighlightedNodeIds {
        fold_kinds: folds::classify(tree, src, Some(&config.query))?,
        comment_ids,
        keyword_ids,
        string_ids,
        type_ids,
    })
}

/// Every highlight capture in a parsed side as byte intervals with the
/// capture name from the language's highlights query.
pub(crate) fn highlight_captures(
    tree: &tree_sitter::Tree,
    src: &str,
    config: &'static TreeSitterConfig,
) -> Vec<Highlight> {
    let names = config.highlight_query.capture_names();
    let mut cursor = ts::QueryCursor::new();
    let mut matches = cursor.matches(&config.highlight_query, tree.root_node(), src.as_bytes());
    let mut captures = Vec::new();
    while let Some(matched) = matches.next() {
        for capture in matched.captures {
            let node = capture.node;
            if node.start_byte() < node.end_byte() {
                captures.push((
                    node.start_byte(),
                    node.end_byte(),
                    names[capture.index as usize],
                ));
            }
        }
    }
    captures
}

/// Snapshot a native parse into a [`ParsedSide`] (used for golden parity tests
/// between native `tree-sitter` and the external `ParsedSide` seam).
pub fn snapshot_parsed_side(
    tree: &tree_sitter::Tree,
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
    let fold_matches = folds::collect_native_matches(tree, src, &config.query);
    let mut subtrees = Vec::new();
    for (language, subconfig) in config.sub_languages() {
        let mut query_cursor = tree_sitter::QueryCursor::new();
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

pub fn print_tree(src: &str, tree: &tree_sitter::Tree) {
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
            println!("{}{}", "  ".repeat(depth), formatted_node,);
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

pub(crate) fn comment_positions(
    tree: &tree_sitter::Tree,
    src: &str,
    config: &LanguageParams,
) -> Vec<MatchedPos> {
    let arena = Arena::new();
    let ignore_comments = false;

    let (nodes, _errors) = to_syntax(tree, src, &arena, config, ignore_comments)
        .expect("a tree that converted once converts again");
    let positions = syntax::comment_positions(&nodes);

    positions
        .into_iter()
        .map(|pos| MatchedPos {
            kind: syntax::MatchKind::Ignored {
                highlight: syntax::TokenKind::Atom(AtomKind::Comment),
            },
            pos,
        })
        .collect()
}

pub(crate) fn to_syntax_with_limit<'a>(
    lhs_src: &str,
    rhs_src: &str,
    lhs_tree: &tree_sitter::Tree,
    rhs_tree: &tree_sitter::Tree,
    arena: &'a Arena<Syntax<'a>>,
    config: &LanguageParams,
    diff_options: &DiffOptions,
) -> Result<(Vec<&'a Syntax<'a>>, Vec<&'a Syntax<'a>>), ToSyntaxError> {
    let (lhs_nodes, lhs_errors) = to_syntax(
        lhs_tree,
        lhs_src,
        arena,
        config,
        diff_options.ignore_comments,
    )
    .map_err(|conflict| ToSyntaxError::QueryConflict(conflict, Side::Left))?;
    let (rhs_nodes, rhs_errors) = to_syntax(
        rhs_tree,
        rhs_src,
        arena,
        config,
        diff_options.ignore_comments,
    )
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

pub(crate) fn to_syntax<'a>(
    tree: &tree_sitter::Tree,
    src: &str,
    arena: &'a Arena<Syntax<'a>>,
    config: &LanguageParams,
    ignore_comments: bool,
) -> Result<(Vec<&'a Syntax<'a>>, ParseErrors), folds::Conflict> {
    if src.trim().is_empty() {
        return Ok((vec![], ParseErrors::default()));
    }

    let highlights = tree_highlights(tree, src, config)?;
    let subtrees_owned = parse_subtrees(src, config, tree)?;
    let subtrees: DftHashMap<usize, (&tree_sitter::Tree, &'static LanguageSpec, HighlightedNodeIds)> =
        subtrees_owned
            .iter()
            .map(|(&id, (t, spec, hl))| {
                (
                    id,
                    (
                        t,
                        *spec,
                        HighlightedNodeIds {
                            fold_kinds: hl.fold_kinds.clone(),
                            keyword_ids: hl.keyword_ids.clone(),
                            comment_ids: hl.comment_ids.clone(),
                            string_ids: hl.string_ids.clone(),
                            type_ids: hl.type_ids.clone(),
                        },
                    ),
                )
            })
            .collect();

    Ok(syntax_builder::to_syntax_from_tree(
        tree,
        src,
        arena,
        config.parser.spec,
        &highlights,
        &subtrees,
        ignore_comments,
    ))
}

/// Parse `src` with tree-sitter and convert to difftastic Syntax.
pub fn parse<'a>(
    arena: &'a Arena<Syntax<'a>>,
    src: &str,
    config: &LanguageParams,
    ignore_comments: bool,
) -> Result<Vec<&'a Syntax<'a>>, folds::Conflict> {
    let tree = to_tree(src, config.parser);
    let (nodes, _errors) = to_syntax(&tree, src, arena, config, ignore_comments)?;
    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use strum::IntoEnumIterator as _;

    use super::*;
    use crate::config::Params;

    #[test]
    fn tsx_import_type_arrays_parse_without_errors() {
        let params = Params::default();
        let config = params.language(guess::Language::TypeScriptTsx).unwrap();
        for source in [
            "interface Props { entries?: import('./types').Entry[]; }",
            "type Entries = import('./types').Entry[][];",
            "const entries: import('./types').Namespace.Entry[] = [];",
            "type Entries = Array<import('./types').Entry[]>;",
        ] {
            assert!(
                !to_tree(source, config.parser).root_node().has_error(),
                "{source}"
            );
        }
        assert!(
            to_tree(
                "interface Props { entries?: import('./types').Entry[; }",
                config.parser
            )
            .root_node()
            .has_error(),
            "invalid syntax must still report an error"
        );
    }

    #[test]
    fn test_parse() {
        let arena = Arena::new();
        let params = Params::default();
        let css_config = params.language(guess::Language::Css).unwrap();
        parse(&arena, ".foo {}", css_config, false).unwrap();
    }

    #[test]
    fn test_parse_empty_file() {
        let arena = Arena::new();
        let params = Params::default();
        let config = params.language(guess::Language::EmacsLisp).unwrap();
        let res = parse(&arena, "", config, false).unwrap();

        let expected: Vec<&Syntax> = vec![];
        assert_eq!(res, expected);
    }

    #[test]
    fn test_subtrees() {
        let arena = Arena::new();
        let params = Params::default();
        let config = params.language(guess::Language::Html).unwrap();
        let res = parse(&arena, "<style>.a { color: red; }</style>", config, false).unwrap();

        match res[0] {
            Syntax::List { children, .. } => {
                assert_eq!(children.len(), 3);
                assert!(matches!(children[1], Syntax::List { .. }));
            }
            _ => {
                panic!("Top level isn't a list");
            }
        };
    }

    #[test]
    fn test_configs_valid() {
        for language in guess::Language::iter() {
            from_language(language);
        }
    }
}
