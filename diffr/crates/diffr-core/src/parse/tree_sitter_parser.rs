//! Language syntax metadata and parser-agnostic AST-to-[`Syntax`] conversion.

use super::folds;
use super::tree::{
    FoldMatchInput, HighlightCaptureInput, ParsedFile, SyntaxCursor, SyntaxNode, SyntaxTree,
};
use std::sync::{LazyLock, Mutex};

use line_numbers::{LineNumber, LinePositions};
use typed_arena::Arena;

use super::syntax::{self, FoldMetadata, MatchedPos, StringKind};
use crate::constants::Side;
use crate::hash::{DftHashMap, DftHashSet};
use crate::options::DiffOptions;
use crate::parse::guess_language as guess;
use crate::parse::syntax::{AtomKind, Syntax};

#[cfg(feature = "native-grammars")]
pub use super::native::{parse, print_tree, to_tree};

/// A language may contain certain nodes that are in other languages
/// and should be parsed as such (e.g. HTML `<script>` nodes
/// containing JavaScript).
pub struct TreeSitterSubLanguage {
    /// How to identify a node. The query must contain exactly one
    /// capture group (the name is arbitrary).
    pub query: &'static str,

    /// What language parser to use (refers in turn to a TreeSitterConfig).
    pub parse_as: guess::Language,
}

/// Pure language syntax configuration (no compiled tree-sitter objects).
pub struct TreeSitterConfig {
    /// Force these tree-sitter nodes to be difftastic atoms and
    /// ignore their children.
    ///
    /// Difftastic only cares about list delimiters and atom
    /// contents. This ensures that `"x"` and `" x"` are different,
    /// but `[x]` and `[ x]` are not.
    ///
    /// This causes problems for tree-sitter grammars that have more
    /// complex structure for literals. If string interpolation
    /// produces an AST with a separate interpolation node, difftastic
    /// will think that `"$x"` and `" $x"` are the same, because the atom
    /// is just `$x` and the delimiter is `"`.
    ///
    /// This problem also occurs when the tree-sitter AST is missing
    /// some children. This is known limitation of tree-sitter, and
    /// occurs more often for complex string syntax.
    /// <https://github.com/tree-sitter/tree-sitter/issues/1156>
    ///
    /// By forcing the tree-sitter subtree to be a difftastic atom, we
    /// guarantee a correct diff, at the cost of losing some structure
    /// in the tree-sitter AST.
    atom_nodes: DftHashSet<&'static str>,

    /// We want to consider delimiter tokens as part of lists, not
    /// standalone atoms. Tree-sitter includes delimiter tokens, so
    /// mark which token pairs we consider to be delimiters.
    delimiter_tokens: Vec<(&'static str, &'static str)>,

    /// Tokens that we may ignore if they occur in a trailing
    /// position. This ensures that `[1, 2]` and `[1, 2,]` don't show
    /// as a change, and reformatting doesn't change diff results.
    ///
    /// We need this to be opt-in, as some languages treat trailing
    /// tokens as meaningful in some positions. E.g. `(1)` and `(1,)`
    /// are different in Python (the latter is a tuple).
    ///
    /// Note that core diffing still sees these tokens, and we only
    /// handle them specially in post-processing.
    ignore_trailing_tokens: Vec<(&'static str, &'static str)>,

    /// The tree-sitter query used for syntax highlighting this
    /// language.
    pub highlight_query: String,

    /// Sub-languages in use, if any.
    pub sub_languages: Vec<TreeSitterSubLanguage>,
}

// TODO: begin/end and object/end.
const OCAML_ATOM_NODES: [&str; 6] = [
    "character",
    "string",
    "quoted_string",
    "tag",
    "type_variable",
    "attribute_id",
];

pub fn from_language(language: guess::Language) -> &'static TreeSitterConfig {
    // Constructing a tree sitter query is relatively expensive: it
    // can take tens of milliseconds.
    //
    // This is a problem when diffing many files in the same
    // directory, so ensure we only construct the TreeSitterConfig
    // once per language rather than once per file.
    static CONFIG_CACHE: LazyLock<Mutex<DftHashMap<guess::Language, &'static TreeSitterConfig>>> =
        LazyLock::new(|| Mutex::new(DftHashMap::default()));

    let mut cache = CONFIG_CACHE.lock().unwrap();
    cache
        .entry(language)
        .or_insert_with(|| Box::leak(Box::new(build_config(language))))
}

fn build_config(language: guess::Language) -> TreeSitterConfig {
    use guess::Language::*;
    match language {
        Ada => TreeSitterConfig {
            atom_nodes: ["string_literal", "character_literal"]
                .into_iter()
                .collect(),
            delimiter_tokens: vec![("(", ")"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/ada.scm").to_owned(),
            sub_languages: vec![],
        },
        Apex => TreeSitterConfig {
            atom_nodes: [
                "string_literal",
                "null_literal",
                "boolean",
                "int",
                "decimal_floating_point_literal",
                "date_literal",
                "currency_literal",
            ]
            .into_iter()
            .collect(),
            delimiter_tokens: vec![("[", "]"), ("(", ")"), ("{", "}")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!(
                "highlights/tree_sitter_sfapex__apex__highlights_query.scm"
            )
            .to_owned(),
            sub_languages: vec![],
        },
        Asm => TreeSitterConfig {
            atom_nodes: vec!["string"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_asm__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Bash => TreeSitterConfig {
            atom_nodes: ["string", "raw_string", "heredoc_body", "simple_expansion"]
                .into_iter()
                .collect(),
            delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_bash__highlight_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        C => TreeSitterConfig {
            atom_nodes: ["string_literal", "char_literal"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_c__highlight_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        CPlusPlus => {
            let mut highlight_query =
                include_str!("highlights/tree_sitter_c__highlight_query.scm").to_owned();
            highlight_query.push_str(include_str!(
                "highlights/tree_sitter_cpp__highlight_query.scm"
            ));

            TreeSitterConfig {
                // The C++ grammar extends the C grammar, so the node
                // names are generally the same.
                atom_nodes: ["string_literal", "char_literal", "raw_string_literal"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]"), ("<", ">")],
                ignore_trailing_tokens: vec![],
                highlight_query,
                sub_languages: vec![],
            }
        }
        Clojure => TreeSitterConfig {
            atom_nodes: ["kwd_lit", "regex_lit"].into_iter().collect(),
            delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")]
                .into_iter()
                .collect(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!(
                "highlights/tree_sitter_clojure_orchard__highlights_query.scm"
            )
            .to_owned(),
            sub_languages: vec![],
        },
        CMake => TreeSitterConfig {
            atom_nodes: ["argument"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")")].into_iter().collect(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/cmake.scm").to_owned(),
            sub_languages: vec![],
        },
        CommonLisp => TreeSitterConfig {
            atom_nodes: ["str_lit", "char_lit"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: "".to_owned(),
            sub_languages: vec![],
        },
        CSharp => TreeSitterConfig {
            atom_nodes: [
                "string_literal",
                "verbatim_string_literal",
                "character_literal",
                "modifier",
            ]
            .into_iter()
            .collect(),
            delimiter_tokens: vec![("{", "}"), ("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/c-sharp.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Css => TreeSitterConfig {
            atom_nodes: [
                "integer_value",
                "float_value",
                "color_value",
                "string_value",
            ]
            .into_iter()
            .collect(),
            delimiter_tokens: vec![("{", "}"), ("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_css__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Dart => TreeSitterConfig {
            atom_nodes: ["string_literal", "script_tag"].into_iter().collect(),
            delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]"), ("<", ">")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!(
                "highlights/tree_sitter_dart_orchard__highlights_query.scm"
            )
            .to_owned(),
            sub_languages: vec![],
        },
        DeviceTree => TreeSitterConfig {
            atom_nodes: ["byte_string_literal", "string_literal"]
                .into_iter()
                .collect(),
            delimiter_tokens: vec![("<", ">"), ("{", "}"), ("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/devicetree.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Dockerfile => TreeSitterConfig {
            atom_nodes: [
                "shell_command",
                "json_string",
                "double_quoted_string",
                "single_quoted_string",
                "unquoted_string",
                "image_name",
                "image_tag",
                "image_digest",
            ]
            .into_iter()
            .collect(),
            delimiter_tokens: vec![("[", "]"), ("{", "}")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!(
                "highlights/tree_sitter_containerfile__highlights_query.scm"
            )
            .to_owned(),
            sub_languages: vec![],
        },
        Elixir => TreeSitterConfig {
            atom_nodes: vec!["string", "sigil", "heredoc"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("{", "}"), ("do", "end")]
                .into_iter()
                .collect(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_elixir__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Elm => TreeSitterConfig {
            atom_nodes: ["string_constant_expr"].into_iter().collect(),
            delimiter_tokens: vec![("{", "}"), ("[", "]"), ("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_elm__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        EmacsLisp => TreeSitterConfig {
            atom_nodes: [].into_iter().collect(),
            ignore_trailing_tokens: vec![],
            delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")]
                .into_iter()
                .collect(),
            highlight_query: include_str!("highlights/tree_sitter_elisp__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Erlang => TreeSitterConfig {
            atom_nodes: [].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_erlang__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Fish => {
            let highlight_query =
                (include_str!("highlights/tree_sitter_fish__highlights_query.scm")).to_owned();

            TreeSitterConfig {
                atom_nodes: ["single_quote_string", "double_quote_string"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query,
                sub_languages: vec![],
            }
        }
        FSharp => TreeSitterConfig {
            atom_nodes: ["string", "triple_quoted_string"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_fsharp__highlights_query.scm")
                .to_owned(),

            sub_languages: vec![],
        },
        Fortran => TreeSitterConfig {
            atom_nodes: ["string_literal", "number_literal"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("(/", "/)"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_fortran__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Gleam => TreeSitterConfig {
            atom_nodes: ["string"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_gleam__highlight_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Go => TreeSitterConfig {
            atom_nodes: ["interpreted_string_literal", "raw_string_literal"]
                .into_iter()
                .collect(),
            delimiter_tokens: vec![("{", "}"), ("[", "]"), ("(", ")")]
                .into_iter()
                .collect(),
            ignore_trailing_tokens: vec![("parameter_list", ","), ("argument_list", ",")],
            highlight_query: include_str!("highlights/tree_sitter_go__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Haskell => TreeSitterConfig {
            atom_nodes: ["qualified_variable"].into_iter().collect(),
            delimiter_tokens: vec![("[", "]"), ("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_haskell__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Hcl => TreeSitterConfig {
            atom_nodes: ["string_lit", "heredoc_template"].into_iter().collect(),
            delimiter_tokens: vec![
                ("[", "]"),
                ("(", ")"),
                ("{", "}"),
                ("%{", "}"),
                ("%{~", "~}"),
                ("${", "}"),
            ],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/hcl.scm").to_owned(),
            sub_languages: vec![],
        },
        Html => TreeSitterConfig {
            atom_nodes: [
                "doctype",
                "quoted_attribute_value",
                "raw_text",
                "tag_name",
                "text",
            ]
            .into_iter()
            .collect(),
            delimiter_tokens: vec![("<", ">"), ("<!", ">"), ("<!--", "-->")]
                .into_iter()
                .collect(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_html__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![
                TreeSitterSubLanguage {
                    query: "(style_element (raw_text) @contents)",
                    parse_as: Css,
                },
                TreeSitterSubLanguage {
                    query: "(script_element (raw_text) @contents)",
                    parse_as: JavaScript,
                },
            ],
        },
        Janet => TreeSitterConfig {
            atom_nodes: [].into_iter().collect(),
            delimiter_tokens: vec![
                ("@{", "}"),
                ("@(", ")"),
                ("@[", "]"),
                ("{", "}"),
                ("(", ")"),
                ("[", "]"),
            ]
            .into_iter()
            .collect(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/janet_simple.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Java => {
            TreeSitterConfig {
                atom_nodes: [
                    "string_literal",
                    // The Java parser has a subnode (boolean_type
                    // ("bool")) for built-in types. This isn't a
                    // problem for diffing, but the syntax
                    // highlighting only applies to the parent node, so flatten.
                    //
                    // TODO: our syntax highlighting logic should
                    // consider parent tree-sitter nodes when applying
                    // the highlights.scm.
                    "boolean_type",
                    "integral_type",
                    "floating_point_type",
                    "void_type",
                ]
                .into_iter()
                .collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
                // There aren't many places where Java allows trailing commas.
                ignore_trailing_tokens: vec![("enum_body", ","), ("array_initializer", ",")],
                highlight_query: include_str!(
                    "highlights/tree_sitter_java_orchard__highlights_query.scm"
                )
                .to_owned(),
                sub_languages: vec![],
            }
        }
        JavaScript | JavascriptJsx => {
            TreeSitterConfig {
                atom_nodes: ["string", "template_string", "regex"].into_iter().collect(),
                delimiter_tokens: vec![
                    ("[", "]"),
                    ("(", ")"),
                    ("{", "}"),
                    // We may see a standalone < token in an expression
                    // like 1 < 2, but we should never see both a < and a
                    // > at the same level in JSX.
                    ("<", ">"),
                ],
                ignore_trailing_tokens: vec![
                    ("object", ","),
                    ("object_pattern", ","),
                    ("array", ","),
                    ("array_pattern", ","),
                    ("arguments", ","),
                    ("formal_parameters", ","),
                    ("named_imports", ","),
                ],
                highlight_query: include_str!(
                    "highlights/tree_sitter_javascript__highlight_query.scm"
                )
                .to_owned(),
                sub_languages: vec![],
            }
        }
        Json => TreeSitterConfig {
            atom_nodes: ["string"].into_iter().collect(),
            delimiter_tokens: vec![("{", "}"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_json__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Julia => TreeSitterConfig {
            atom_nodes: [
                "string_literal",
                "prefixed_string_literal",
                "command_literal",
                "character_literal",
            ]
            .into_iter()
            .collect(),
            delimiter_tokens: vec![("{", "}"), ("[", "]"), ("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/julia.scm").to_owned(),
            sub_languages: vec![],
        },
        Kotlin => {
            TreeSitterConfig {
                // Flattening nullable type means we can't diff the
                // structure of complex types within, but it beats
                // ignoring nullable changes.
                // https://github.com/Wilfred/difftastic/issues/411
                atom_nodes: [
                    "nullable_type",
                    "string_literal",
                    "line_string_literal",
                    "character_literal",
                ]
                .into_iter()
                .collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]"), ("<", ">")]
                    .into_iter()
                    .collect(),
                ignore_trailing_tokens: vec![],
                highlight_query: include_str!("../../vendored_parsers/highlights/kotlin.scm")
                    .to_owned(),
                sub_languages: vec![],
            }
        }
        LaTeX => TreeSitterConfig {
            atom_nodes: [].into_iter().collect(),
            delimiter_tokens: vec![("{", "}"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/latex.scm").to_owned(),
            sub_languages: vec![],
        },
        Lua => TreeSitterConfig {
            atom_nodes: ["string"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")]
                .into_iter()
                .collect(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_lua__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Make => TreeSitterConfig {
            atom_nodes: ["shell_text", "text"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")")].into_iter().collect(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_make__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![TreeSitterSubLanguage {
                query: "(shell_function (shell_command) @contents)",
                parse_as: Bash,
            }],
        },
        Newick => TreeSitterConfig {
            atom_nodes: [].into_iter().collect(),
            delimiter_tokens: vec![("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/newick.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Nix => TreeSitterConfig {
            atom_nodes: ["string_expression", "indented_string_expression"]
                .into_iter()
                .collect(),
            delimiter_tokens: vec![("{", "}"), ("[", "]")].into_iter().collect(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_nix__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        ObjC => TreeSitterConfig {
            atom_nodes: ["string_literal"].into_iter().collect(),
            delimiter_tokens: vec![
                ("(", ")"),
                ("{", "}"),
                ("[", "]"),
                ("@(", ")"),
                ("@{", "}"),
                ("@[", "]"),
            ],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_objc__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        OCaml => TreeSitterConfig {
            atom_nodes: OCAML_ATOM_NODES.iter().copied().collect(),
            delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_ocaml__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        OCamlInterface => {
            TreeSitterConfig {
                atom_nodes: OCAML_ATOM_NODES.iter().copied().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
                ignore_trailing_tokens: vec![],
                // TODO: why doesn't include_str!("highlights/tree_sitter_ocaml__highlights_query.scm") work here?
                highlight_query: "".to_owned(),
                sub_languages: vec![],
            }
        }
        Pascal => TreeSitterConfig {
            atom_nodes: [].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/pascal.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Perl => TreeSitterConfig {
            atom_nodes: [
                "scalar",
                "container_variable",
                "match_regexp",
                "quoted_regexp",
                "substitution_regexp",
                "string_literal",
                "interpolated_string_literal",
                "heredoc_content",
            ]
            .into_iter()
            .collect(),
            delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
            highlight_query: include_str!("highlights/ts_parser_perl__highlights_query.scm")
                .to_owned(),
            ignore_trailing_tokens: vec![],
            sub_languages: vec![],
        },
        Php => TreeSitterConfig {
            atom_nodes: ["string", "encapsed_string"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_php__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Proto => TreeSitterConfig {
            atom_nodes: ["string"].into_iter().collect(),
            delimiter_tokens: vec![("{", "}")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/proto.scm").to_owned(),
            sub_languages: vec![],
        },
        Python => {
            TreeSitterConfig {
                atom_nodes: ["string"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
                ignore_trailing_tokens: vec![
                    ("dictionary", ","),
                    ("list", ","),
                    ("set", ","),
                    // Deliberately not considering tuple, to avoid
                    // treating (1) and (1,) as equivalent.
                    ("argument_list", ","),
                    ("parameters", ","),
                ],
                highlight_query: include_str!(
                    "highlights/tree_sitter_python__highlights_query.scm"
                )
                .to_owned(),
                sub_languages: vec![],
            }
        }
        Qml => {
            let mut highlight_query =
                include_str!("highlights/tree_sitter_javascript__highlight_query.scm").to_owned();
            highlight_query.push_str(include_str!(
                "highlights/tree_sitter_typescript__highlights_query.scm"
            ));
            highlight_query.push_str(include_str!(
                "highlights/tree_sitter_qmljs__highlights_query.scm"
            ));

            TreeSitterConfig {
                atom_nodes: ["string", "template_string", "regex"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]"), ("<", ">")],
                ignore_trailing_tokens: vec![],
                highlight_query,
                sub_languages: vec![],
            }
        }
        R => TreeSitterConfig {
            atom_nodes: ["string", "special"].into_iter().collect(),
            delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_r__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Racket => TreeSitterConfig {
            atom_nodes: ["string", "byte_string", "regex", "here_string"]
                .into_iter()
                .collect(),
            delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_racket__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Ruby => TreeSitterConfig {
            atom_nodes: ["string", "heredoc_body", "regex"].into_iter().collect(),
            delimiter_tokens: vec![
                ("{", "}"),
                ("(", ")"),
                ("[", "]"),
                ("|", "|"),
                ("def", "end"),
                ("begin", "end"),
                ("class", "end"),
            ],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_ruby__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Rust => {
            TreeSitterConfig {
                atom_nodes: ["char_literal", "string_literal", "raw_string_literal"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]"), ("|", "|"), ("<", ">")],
                ignore_trailing_tokens: vec![
                    ("arguments", ","),
                    ("parameters", ","),
                    ("type_parameters", ","),
                    ("field_declaration_list", ","),
                    ("field_initializer_list", ","),
                    ("array_expression", ","),
                    ("tuple_expression", ","),
                    ("use_list", ","),
                    ("enum_variant_list", ","),
                    // I believe that you can't distinguish code
                    // with/without commas in macros, and this is
                    // important to keep vec![1] and vec![1,] as equivalent.
                    ("token_tree", ","),
                ],
                highlight_query: include_str!(
                    "highlights/tree_sitter_rust_orchard__highlights_query.scm"
                )
                .to_owned(),
                sub_languages: vec![],
            }
        }
        Scala => TreeSitterConfig {
            atom_nodes: ["string", "interpolated_string_expression"]
                .into_iter()
                .collect(),
            delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")],
            ignore_trailing_tokens: vec![
                ("arguments", ","),
                ("parameters", ","),
                ("class_parameters", ","),
                ("type_parameters", ","),
                ("type_arguments", ","),
                ("tuple_expression", ","),
                ("tuple_type", ","),
                ("tuple_pattern", ","),
                ("bindings", ","),
                ("namespace_selectors", ","),
            ],
            highlight_query: include_str!("highlights/tree_sitter_scala__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Scheme => TreeSitterConfig {
            atom_nodes: ["string"].into_iter().collect(),
            delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_scheme__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Smali => TreeSitterConfig {
            atom_nodes: ["string"].into_iter().collect(),
            delimiter_tokens: Vec::new(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("../../vendored_parsers/highlights/smali.scm").to_owned(),
            sub_languages: Vec::new(),
        },
        Solidity => TreeSitterConfig {
            atom_nodes: ["string", "hex_string_literal", "unicode_string_literal"]
                .into_iter()
                .collect(),
            delimiter_tokens: vec![("[", "]"), ("(", ")"), ("{", "}")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_solidity__highlight_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Sql => TreeSitterConfig {
            atom_nodes: ["string", "identifier"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_sequel__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Swift => TreeSitterConfig {
            atom_nodes: ["line_string_literal"].into_iter().collect(),
            delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]"), ("<", ">")],
            ignore_trailing_tokens: vec![
                ("value_arguments", ","),
                ("array_literal", ","),
                ("dictionary_literal", ","),
            ],
            highlight_query: include_str!("highlights/tree_sitter_swift__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Toml => {
            TreeSitterConfig {
                atom_nodes: ["string", "quoted_key"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("[", "]")],
                ignore_trailing_tokens: vec![
                    // Arrays have always supported trailing commas.
                    ("array", ","),
                    // Inline tables support trailing commas as of TOML 1.1
                    // https://github.com/toml-lang/toml/pull/904
                    // but the tree-sitter parser doesn't allow that syntax yet.
                ],
                highlight_query: include_str!(
                    "highlights/tree_sitter_toml_ng__highlights_query.scm"
                )
                .to_owned(),
                sub_languages: vec![],
            }
        }
        TypeScript | TypeScriptTsx => {
            let mut highlight_query =
                include_str!("highlights/tree_sitter_javascript__highlight_query.scm").to_owned();
            highlight_query.push_str(include_str!(
                "highlights/tree_sitter_typescript__highlights_query.scm"
            ));

            TreeSitterConfig {
                atom_nodes: ["string", "template_string", "regex", "predefined_type"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]"), ("<", ">")],
                ignore_trailing_tokens: vec![
                    ("object", ","),
                    ("object_pattern", ","),
                    ("array", ","),
                    ("array_pattern", ","),
                    ("arguments", ","),
                    ("formal_parameters", ","),
                    ("named_imports", ","),
                ],
                highlight_query,
                sub_languages: vec![],
            }
        }
        Xml => {
            TreeSitterConfig {
                // XMLDecl is the <?xml ...?> header, but the parser
                // just treats it as a sequence of tokens rather than
                // e.g. string subexpressions, so flatten.
                ignore_trailing_tokens: vec![],
                atom_nodes: ["AttValue", "XMLDecl"].into_iter().collect(),
                delimiter_tokens: vec![("<", ">")],
                highlight_query: include_str!(
                    "highlights/tree_sitter_xml__xml_highlight_query.scm"
                )
                .to_owned(),
                sub_languages: vec![],
            }
        }
        Yaml => TreeSitterConfig {
            atom_nodes: [
                "string_scalar",
                "double_quote_scalar",
                "single_quote_scalar",
                "block_scalar",
            ]
            .into_iter()
            .collect(),
            ignore_trailing_tokens: vec![],
            delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")],
            highlight_query: include_str!("highlights/tree_sitter_yaml__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Verilog => TreeSitterConfig {
            ignore_trailing_tokens: vec![],
            atom_nodes: ["integral_number"].into_iter().collect(),
            delimiter_tokens: vec![("(", ")"), ("[", "]"), ("begin", "end")],
            highlight_query: include_str!("../../vendored_parsers/highlights/verilog.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Vhdl => TreeSitterConfig {
            atom_nodes: [].into_iter().collect(),
            delimiter_tokens: vec![("(", ")")],
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_vhdl__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
        Zig => TreeSitterConfig {
            atom_nodes: ["string"].into_iter().collect(),
            delimiter_tokens: vec![("{", "}"), ("[", "]"), ("(", ")")]
                .into_iter()
                .collect(),
            ignore_trailing_tokens: vec![],
            highlight_query: include_str!("highlights/tree_sitter_zig__highlights_query.scm")
                .to_owned(),
            sub_languages: vec![],
        },
    }
}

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
    for c in highlights {
        record_highlight_name(
            &c.name,
            c.node_id,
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

pub(crate) fn comment_positions<F: ParsedFile>(parsed: &F, src: &str) -> Vec<MatchedPos> {
    let arena = Arena::new();
    let ignore_comments = false;

    let (nodes, _errors) = to_syntax(parsed, src, &arena, ignore_comments)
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

/// Parse error information accumulated while walking a tree-sitter AST.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ParseErrors {
    /// The number of error nodes seen.
    count: usize,
    /// The line and zero-indexed column of the first error node seen,
    /// if any.
    first_pos: Option<(LineNumber, usize)>,
}

impl ParseErrors {
    /// Record an error node, remembering the position of the first one.
    fn record<'t, N: SyntaxNode<'t>>(&mut self, node: &N) {
        self.count += 1;
        if self.first_pos.is_none() {
            self.first_pos = Some((node.start_row().into(), node.start_col()));
        }
    }
}

pub(crate) fn to_syntax_with_limit<'a, F: ParsedFile>(
    lhs_src: &str,
    rhs_src: &str,
    lhs_parsed: &F,
    rhs_parsed: &F,
    arena: &'a Arena<Syntax<'a>>,
    diff_options: &DiffOptions,
) -> Result<(Vec<&'a Syntax<'a>>, Vec<&'a Syntax<'a>>), ToSyntaxError> {
    let (lhs_nodes, lhs_errors) =
        to_syntax(lhs_parsed, lhs_src, arena, diff_options.ignore_comments)
            .map_err(|conflict| ToSyntaxError::QueryConflict(conflict, Side::Left))?;
    let (rhs_nodes, rhs_errors) =
        to_syntax(rhs_parsed, rhs_src, arena, diff_options.ignore_comments)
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

pub(crate) fn to_syntax<'a, F: ParsedFile>(
    parsed: &F,
    src: &str,
    arena: &'a Arena<Syntax<'a>>,
    ignore_comments: bool,
) -> Result<(Vec<&'a Syntax<'a>>, ParseErrors), folds::Conflict> {
    if src.trim().is_empty() || parsed.tree().is_empty() {
        return Ok((vec![], ParseErrors::default()));
    }

    let highlights = parsed.highlighted_node_ids(src)?;
    let subtrees_owned = parsed.subtrees(src)?;
    let subtrees: DftHashMap<usize, (&F::Tree, &'static TreeSitterConfig, HighlightedNodeIds)> =
        subtrees_owned
            .iter()
            .map(|(id, t, cfg, hl)| (*id, (t, *cfg, hl.clone())))
            .collect();

    let nl_pos = LinePositions::from(src);
    let mut cursor = parsed.tree().walk();

    let mut errors = ParseErrors::default();
    let root_node = cursor.node();
    if root_node.is_error() {
        errors.record(&root_node);
    }

    if !cursor.goto_first_child() {
        return Ok((vec![], errors));
    }

    let nodes = all_syntaxes_from_cursor(
        arena,
        src,
        &nl_pos,
        &mut cursor,
        &mut errors,
        parsed.config(),
        &highlights,
        &subtrees,
        ignore_comments,
    );
    Ok((nodes, errors))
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

/// Are any of the children of the node at `cursor` delimiters? Return
/// their indexes if so.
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

#[derive(Debug, Clone)]
pub struct HighlightedNodeIds {
    pub(crate) fold_kinds: DftHashMap<usize, FoldMetadata>,
    pub(crate) keyword_ids: DftHashSet<usize>,
    pub(crate) comment_ids: DftHashSet<usize>,
    pub(crate) string_ids: DftHashSet<usize>,
    pub(crate) type_ids: DftHashSet<usize>,
}

/// Convert all the tree-sitter nodes at this level to difftastic
/// syntax nodes.
///
/// `cursor` should be pointing at the first tree-sitter node in a level.
fn all_syntaxes_from_cursor<'a, 't, T: SyntaxTree>(
    arena: &'a Arena<Syntax<'a>>,
    src: &str,
    nl_pos: &LinePositions,
    cursor: &mut T::Cursor<'t>,
    errors: &mut ParseErrors,
    config: &TreeSitterConfig,
    highlights: &HighlightedNodeIds,
    subtrees: &DftHashMap<usize, (&T, &'static TreeSitterConfig, HighlightedNodeIds)>,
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
            config,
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

/// Convert the tree-sitter node at `cursor` to a difftastic syntax
/// node.
fn syntax_from_cursor<'a, 't, T: SyntaxTree>(
    arena: &'a Arena<Syntax<'a>>,
    src: &str,
    nl_pos: &LinePositions,
    cursor: &mut T::Cursor<'t>,
    errors: &mut ParseErrors,
    config: &TreeSitterConfig,
    highlights: &HighlightedNodeIds,
    subtrees: &DftHashMap<usize, (&T, &'static TreeSitterConfig, HighlightedNodeIds)>,
    ignore_comments: bool,
) -> Option<&'a Syntax<'a>> {
    let node = cursor.node();

    // See if we should go into a sub-document instead (e.g. embedded JavaScript in HTML).
    if let Some((subtree, subconfig, subhighlights)) = subtrees.get(&node.id()) {
        let mut sub_cursor = subtree.walk();
        return syntax_from_cursor::<T>(
            arena,
            src,
            nl_pos,
            &mut sub_cursor,
            errors,
            subconfig,
            subhighlights,
            &DftHashMap::default(),
            ignore_comments,
        );
    }

    if node.is_error() {
        errors.record(&node);
    }

    let syntax =
        if config.atom_nodes.contains(node.kind()) || highlights.comment_ids.contains(&node.id()) {
            // Treat nodes like string literals as atoms, regardless
            // of whether they have children.
            //
            // Also, if this node is highlighted as a comment, treat it as
            // an atom unconditionally.
            atom_from_cursor(arena, src, nl_pos, cursor, highlights, ignore_comments)
        } else if highlights.keyword_ids.contains(&node.id()) && node.child_count() == 1 {
            // If this list has a single child, and the list itself (not
            // the child) is marked as a keyword, treat it as an atom with
            // keyword highlighting.
            atom_from_cursor(arena, src, nl_pos, cursor, highlights, ignore_comments)
        } else if node.child_count() > 0 {
            Some(list_from_cursor(
                arena,
                src,
                nl_pos,
                cursor,
                errors,
                config,
                highlights,
                subtrees,
                ignore_comments,
            ))
        } else {
            atom_from_cursor(arena, src, nl_pos, cursor, highlights, ignore_comments)
        }?;
    Some(syntax)
}

/// Does `node` match the ignorable trailing tokens configuration for
/// this language?
fn can_ignore_last_child<'t, N: SyntaxNode<'t>>(
    config: &TreeSitterConfig,
    node: &N,
    children: &[&Syntax<'_>],
) -> bool {
    for (node_kind, token_str) in &config.ignore_trailing_tokens {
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

/// Convert the tree-sitter node at `cursor` to a difftastic list
/// node.
fn list_from_cursor<'a, 't, T: SyntaxTree>(
    arena: &'a Arena<Syntax<'a>>,
    src: &str,
    nl_pos: &LinePositions,
    cursor: &mut T::Cursor<'t>,
    errors: &mut ParseErrors,
    config: &TreeSitterConfig,
    highlights: &HighlightedNodeIds,
    subtrees: &DftHashMap<usize, (&T, &'static TreeSitterConfig, HighlightedNodeIds)>,
    ignore_comments: bool,
) -> &'a Syntax<'a> {
    let list_root_node = cursor.node();

    // We may not have an enclosing delimiter for this list. Use "" as
    // the delimiter text and the start/end of this node as the
    // delimiter positions.
    let outer_open_content = "";
    let outer_open_position =
        nl_pos.from_region(list_root_node.start_byte(), list_root_node.start_byte());
    let outer_close_content = "";
    let outer_close_position =
        nl_pos.from_region(list_root_node.end_byte(), list_root_node.end_byte());

    // TODO: this should probably only allow the delimiters to be the
    // first and last child in the list.
    let (i, j) = match find_delim_positions(src, cursor, &config.delimiter_tokens) {
        Some((i, j)) => (i as isize, j as isize),
        None => (-1, list_root_node.child_count() as isize),
    };

    let mut inner_open_content = outer_open_content;
    let mut inner_open_position = outer_open_position.clone();
    let mut inner_close_content = outer_close_content;
    let mut inner_close_position = outer_close_position.clone();

    // Tree-sitter trees include the delimiter tokens, so `(x)` is
    // parsed as:
    //
    // "(" "x" ")"
    //
    // However, there's no guarantee that the first token is a
    // delimiter. For example, the C parser treats `foo[0]` as:
    //
    // "foo" "[" "0" "]"
    //
    // Store the syntax nodes before, between and after the
    // delimiters, so we can construct lists.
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
                config,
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
                config,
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
                config,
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

    if can_ignore_last_child(config, &list_root_node, &between_delim) {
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
        // The common case "(" "x" ")", so we don't need the outer list.
        inner_list
    } else {
        // Wrap the inner list in an additional list that includes the
        // syntax nodes before and after the delimiters.
        //
        // "foo" "[" "0" "]" // tree-sitter nodes
        //
        // (List "foo" (List "0")) // difftastic syntax nodes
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

/// Convert the tree-sitter node at `cursor` to a difftastic atom.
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

    // The C and C++ grammars have a '\n' node with the
    // preprocessor. This isn't useful for difftastic, because it's
    // not visible, but leads us to highlight unchanged lines that
    // happen to have preceding newline node.
    if node.kind() == "\n" {
        return None;
    }

    // JSX trims whitespace at the beginning and end of text nodes.
    // TODO: match the exact trimming behaviour used in React.
    //
    // https://reactjs.org/blog/2014/02/20/react-v0.9.html#jsx-whitespace
    // https://github.com/facebook/react/pull/480
    if node.kind() == "jsx_text" {
        content = content.trim();
    }

    let is_highlighted = highlights.keyword_ids.contains(&node.id())
        || highlights.string_ids.contains(&node.id())
        || highlights.type_ids.contains(&node.id());

    // tree-sitter says "extra nodes represent things like comments",
    // but occasionally grammars use extra nodes for things that
    // aren't comments.
    //
    // For example, the Ruby parser treats heredocs as extra, but
    // highlights them as a string. We'd rather treat them as a
    // string, so only consider extra nodes as comments if no other
    // highlighting is present.
    let is_extra_comment = !is_highlighted && node.is_extra();

    let highlight = if node.is_error() {
        AtomKind::TreeSitterError
    } else if node.kind() == "comment"
        || highlights.comment_ids.contains(&node.id())
        || is_extra_comment
    {
        // Most parsers use 'comment' as their comment node name, but
        // also use syntax highlighting to catch other comment nodes.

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

#[cfg(all(test, feature = "native-grammars"))]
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

    /// Simple smoke test for tree-sitter parsing. Having a test also
    /// ensures that this file has its coverage measured.
    /// <https://github.com/mozilla/grcov/issues/617>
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

    /// Test that HTML with CSS inside it is parsed as such, instead of
    /// being left as a single atom.
    #[test]
    fn test_subtrees() {
        let arena = Arena::new();
        let params = Params::default();
        let config = params.language(guess::Language::Html).unwrap();
        let res = parse(&arena, "<style>.a { color: red; }</style>", config, false).unwrap();

        match res[0] {
            Syntax::List { children, .. } => {
                // <style>, content, </style>.
                assert_eq!(children.len(), 3);

                // A list is what we want; it shows that the CSS was parsed
                // into multiple tokens, so we do not check it further.
                assert!(matches!(children[1], Syntax::List { .. }));
            }
            _ => {
                panic!("Top level isn't a list");
            }
        };
    }

    /// Ensure that we don't crash when loading any of the
    /// configs. This can happen on bad highlighting/foo.scm files.
    #[test]
    fn test_configs_valid() {
        for language in guess::Language::iter() {
            from_language(language);
        }
    }
}
