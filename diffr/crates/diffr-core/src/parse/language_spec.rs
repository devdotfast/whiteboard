//! Pure language syntax metadata and raw `.scm` highlight queries.
//!
//! This module has no dependency on `tree-sitter` or `diffr-grammars`, so both
//! native `diffr` and grammar-free `diffr-web` share the exact same language
//! configuration.
use std::sync::{LazyLock, Mutex};

use crate::hash::{DftHashMap, DftHashSet};
use crate::parse::guess_language as guess;

pub struct SubLanguageSpec {
    pub query: &'static str,
    pub parse_as: guess::Language,
}

pub struct LanguageSpec {
    pub atom_nodes: DftHashSet<&'static str>,
    pub delimiter_tokens: Vec<(&'static str, &'static str)>,
    pub ignore_trailing_tokens: Vec<(&'static str, &'static str)>,
    pub highlight_query: String,
    pub sub_languages: Vec<SubLanguageSpec>,
}

const OCAML_ATOM_NODES: [&str; 6] = [
    "character",
    "string",
    "quoted_string",
    "tag",
    "type_variable",
    "attribute_id",
];


pub fn from_language(language: guess::Language) -> &'static LanguageSpec {
    static SPEC_CACHE: LazyLock<Mutex<DftHashMap<guess::Language, &'static LanguageSpec>>> =
        LazyLock::new(|| Mutex::new(DftHashMap::default()));

    let mut cache = SPEC_CACHE.lock().unwrap();
    cache
        .entry(language)
        .or_insert_with(|| Box::leak(Box::new(build_spec(language))))
}

fn build_spec(language: guess::Language) -> LanguageSpec {
    use guess::Language::*;
    match language {
        Ada => {
            LanguageSpec {
                atom_nodes: ["string_literal", "character_literal"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("../../vendored_parsers/highlights/ada.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Apex => {

            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_sfapex__apex__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Asm => {

            LanguageSpec {
                atom_nodes: vec!["string"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_asm__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Bash => {

            LanguageSpec {
                atom_nodes: ["string", "raw_string", "heredoc_body", "simple_expansion"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_bash__highlight_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        C => {
            LanguageSpec {
                atom_nodes: ["string_literal", "char_literal"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_c__highlight_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        CPlusPlus => {

            let mut highlight_query = include_str!("highlights/tree_sitter_c__highlight_query.scm").to_owned();
            highlight_query.push_str(include_str!("highlights/tree_sitter_cpp__highlight_query.scm"));

            LanguageSpec {
                // The C++ grammar extends the C grammar, so the node
                // names are generally the same.
                atom_nodes: ["string_literal", "char_literal", "raw_string_literal"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]"), ("<", ">")],
                ignore_trailing_tokens: vec![],
                highlight_query: highlight_query,
                sub_languages: vec![],
            }
        }
        Clojure => {

            LanguageSpec {
                atom_nodes: ["kwd_lit", "regex_lit"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")]
                    .into_iter()
                    .collect(),
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_clojure_orchard__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        CMake => {
            LanguageSpec {
                atom_nodes: ["argument"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")")].into_iter().collect(),
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("../../vendored_parsers/highlights/cmake.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        CommonLisp => {

            LanguageSpec {
                atom_nodes: ["str_lit", "char_lit"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")")],
                ignore_trailing_tokens: vec![],
                highlight_query: ("").to_owned(),
                sub_languages: vec![],
            }
        }
        CSharp => {
            LanguageSpec {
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
                highlight_query: (include_str!("../../vendored_parsers/highlights/c-sharp.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Css => {

            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_css__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Dart => {
            LanguageSpec {
                atom_nodes: ["string_literal", "script_tag"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]"), ("<", ">")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_dart_orchard__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        DeviceTree => {
            LanguageSpec {
                atom_nodes: ["byte_string_literal", "string_literal"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("<", ">"), ("{", "}"), ("(", ")")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("../../vendored_parsers/highlights/devicetree.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Dockerfile => {
            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_containerfile__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Elixir => {

            LanguageSpec {
                atom_nodes: vec!["string", "sigil", "heredoc"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("do", "end")]
                    .into_iter()
                    .collect(),
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_elixir__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Elm => {

            LanguageSpec {
                atom_nodes: ["string_constant_expr"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("[", "]"), ("(", ")")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_elm__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        EmacsLisp => {

            LanguageSpec {
                atom_nodes: [].into_iter().collect(),
                ignore_trailing_tokens: vec![],
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")]
                    .into_iter()
                    .collect(),
                highlight_query: (include_str!("highlights/tree_sitter_elisp__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Erlang => {

            LanguageSpec {
                atom_nodes: [].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_erlang__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Fish => {
            let highlight_query =
                (include_str!("highlights/tree_sitter_fish__highlights_query.scm")).to_owned();

            LanguageSpec {
                atom_nodes: ["single_quote_string", "double_quote_string"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query,
                sub_languages: vec![],
            }
        }
        FSharp => {

            LanguageSpec {
                atom_nodes: ["string", "triple_quoted_string"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_fsharp__highlights_query.scm")).to_owned(),

                sub_languages: vec![],
            }
        }
        Fortran => {
            LanguageSpec {
                atom_nodes: ["string_literal", "number_literal"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("(/", "/)"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_fortran__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Gleam => {
            LanguageSpec {
                atom_nodes: ["string"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_gleam__highlight_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Go => {

            LanguageSpec {
                atom_nodes: ["interpreted_string_literal", "raw_string_literal"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("{", "}"), ("[", "]"), ("(", ")")]
                    .into_iter()
                    .collect(),
                ignore_trailing_tokens: vec![("parameter_list", ","), ("argument_list", ",")],
                highlight_query: (include_str!("highlights/tree_sitter_go__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Haskell => {
            LanguageSpec {
                atom_nodes: ["qualified_variable"].into_iter().collect(),
                delimiter_tokens: vec![("[", "]"), ("(", ")")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_haskell__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Hcl => {
            LanguageSpec {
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
                highlight_query: (include_str!("../../vendored_parsers/highlights/hcl.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Html => {

            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_html__highlights_query.scm")).to_owned(),
                sub_languages: vec![
                    SubLanguageSpec {
                        query: "(style_element (raw_text) @contents)",
                        parse_as: Css,
                    },
                    SubLanguageSpec {
                        query: "(script_element (raw_text) @contents)",
                        parse_as: JavaScript,
                    },
                ],
            }
        }
        Janet => {
            LanguageSpec {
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
                highlight_query: (include_str!("../../vendored_parsers/highlights/janet_simple.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Java => {
            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_java_orchard__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        JavaScript | JavascriptJsx => {

            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_javascript__highlight_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Json => {

            LanguageSpec {
                atom_nodes: ["string"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_json__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Julia => {

            LanguageSpec {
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
                highlight_query: (include_str!("../../vendored_parsers/highlights/julia.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Kotlin => {
            LanguageSpec {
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
                highlight_query: (include_str!("../../vendored_parsers/highlights/kotlin.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        LaTeX => {
            LanguageSpec {
                atom_nodes: [].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("../../vendored_parsers/highlights/latex.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Lua => {

            LanguageSpec {
                atom_nodes: ["string"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("{", "}"), ("[", "]")]
                    .into_iter()
                    .collect(),
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_lua__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Make => {

            LanguageSpec {
                atom_nodes: ["shell_text", "text"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")")].into_iter().collect(),
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_make__highlights_query.scm")).to_owned(),
                sub_languages: vec![SubLanguageSpec {
                    query: "(shell_function (shell_command) @contents)",
                    parse_as: Bash,
                }],
            }
        }
        Newick => {

            LanguageSpec {
                atom_nodes: [].into_iter().collect(),
                delimiter_tokens: vec![("(", ")")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("../../vendored_parsers/highlights/newick.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Nix => {

            LanguageSpec {
                atom_nodes: ["string_expression", "indented_string_expression"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("{", "}"), ("[", "]")].into_iter().collect(),
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_nix__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        ObjC => {
            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_objc__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        OCaml => {
            LanguageSpec {
                atom_nodes: OCAML_ATOM_NODES.iter().copied().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_ocaml__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        OCamlInterface => {
            LanguageSpec {
                atom_nodes: OCAML_ATOM_NODES.iter().copied().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
                ignore_trailing_tokens: vec![],
                // TODO: why doesn't include_str!("highlights/tree_sitter_ocaml__highlights_query.scm") work here?
                highlight_query: ("").to_owned(),
                sub_languages: vec![],
            }
        }
        Pascal => {

            LanguageSpec {
                atom_nodes: [].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("../../vendored_parsers/highlights/pascal.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Perl => {
            LanguageSpec {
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
                highlight_query: (include_str!("highlights/ts_parser_perl__highlights_query.scm")).to_owned(),
                ignore_trailing_tokens: vec![],
                sub_languages: vec![],
            }
        }
        Php => {

            LanguageSpec {
                atom_nodes: ["string", "encapsed_string"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]"), ("{", "}")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_php__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Proto => {
            LanguageSpec {
                atom_nodes: ["string"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("../../vendored_parsers/highlights/proto.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Python => {
            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_python__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Qml => {

            let mut highlight_query = include_str!("highlights/tree_sitter_javascript__highlight_query.scm").to_owned();
            highlight_query.push_str(include_str!("highlights/tree_sitter_typescript__highlights_query.scm"));
            highlight_query.push_str(include_str!("highlights/tree_sitter_qmljs__highlights_query.scm"));

            LanguageSpec {
                atom_nodes: ["string", "template_string", "regex"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]"), ("<", ">")],
                ignore_trailing_tokens: vec![],
                highlight_query: highlight_query,
                sub_languages: vec![],
            }
        }
        R => {
            LanguageSpec {
                atom_nodes: ["string", "special"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_r__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Racket => {
            LanguageSpec {
                atom_nodes: ["string", "byte_string", "regex", "here_string"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_racket__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Ruby => {
            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_ruby__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Rust => {

            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_rust_orchard__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Scala => {
            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_scala__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Scheme => {
            LanguageSpec {
                atom_nodes: ["string"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_scheme__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Smali => {
            LanguageSpec {
                atom_nodes: ["string"].into_iter().collect(),
                delimiter_tokens: Vec::new(),
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("../../vendored_parsers/highlights/smali.scm")).to_owned(),
                sub_languages: Vec::new(),
            }
        }
        Solidity => {
            LanguageSpec {
                atom_nodes: ["string", "hex_string_literal", "unicode_string_literal"]
                    .into_iter()
                    .collect(),
                delimiter_tokens: vec![("[", "]"), ("(", ")"), ("{", "}")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_solidity__highlight_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Sql => {
            LanguageSpec {
                atom_nodes: ["string", "identifier"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_sequel__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Swift => {

            LanguageSpec {
                atom_nodes: ["line_string_literal"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("(", ")"), ("[", "]"), ("<", ">")],
                ignore_trailing_tokens: vec![
                    ("value_arguments", ","),
                    ("array_literal", ","),
                    ("dictionary_literal", ","),
                ],
                highlight_query: (include_str!("highlights/tree_sitter_swift__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Toml => {

            LanguageSpec {
                atom_nodes: ["string", "quoted_key"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("[", "]")],
                ignore_trailing_tokens: vec![
                    // Arrays have always supported trailing commas.
                    ("array", ","),
                    // Inline tables support trailing commas as of TOML 1.1
                    // https://github.com/toml-lang/toml/pull/904
                    // but the tree-sitter parser doesn't allow that syntax yet.
                ],
                highlight_query: (include_str!("highlights/tree_sitter_toml_ng__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        TypeScript | TypeScriptTsx => {

            let mut highlight_query = include_str!("highlights/tree_sitter_javascript__highlight_query.scm").to_owned();
            highlight_query.push_str(include_str!("highlights/tree_sitter_typescript__highlights_query.scm"));

            LanguageSpec {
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
                highlight_query: highlight_query,
                sub_languages: vec![],
            }
        }
        Xml => {

            LanguageSpec {
                // XMLDecl is the <?xml ...?> header, but the parser
                // just treats it as a sequence of tokens rather than
                // e.g. string subexpressions, so flatten.
                ignore_trailing_tokens: vec![],
                atom_nodes: ["AttValue", "XMLDecl"].into_iter().collect(),
                delimiter_tokens: vec![("<", ">")],
                highlight_query: (include_str!("highlights/tree_sitter_xml__xml_highlight_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Yaml => {

            LanguageSpec {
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
                highlight_query: (include_str!("highlights/tree_sitter_yaml__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Verilog => {
            LanguageSpec {
                ignore_trailing_tokens: vec![],
                atom_nodes: ["integral_number"].into_iter().collect(),
                delimiter_tokens: vec![("(", ")"), ("[", "]"), ("begin", "end")],
                highlight_query: (include_str!("../../vendored_parsers/highlights/verilog.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Vhdl => {

            LanguageSpec {
                atom_nodes: [].into_iter().collect(),
                delimiter_tokens: vec![("(", ")")],
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_vhdl__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
        Zig => {

            LanguageSpec {
                atom_nodes: ["string"].into_iter().collect(),
                delimiter_tokens: vec![("{", "}"), ("[", "]"), ("(", ")")]
                    .into_iter()
                    .collect(),
                ignore_trailing_tokens: vec![],
                highlight_query: (include_str!("highlights/tree_sitter_zig__highlights_query.scm")).to_owned(),
                sub_languages: vec![],
            }
        }
    }
}
