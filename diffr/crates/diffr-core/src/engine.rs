//! Shared source-to-domain diff computation, independent of CLI and transport.
use crate::config::ConfigError;
#[cfg(all(test, feature = "native-grammars"))]
use crate::config::{body_params, Params};
use crate::constants::Side;
use crate::diff::changes::ChangeMap;
use crate::diff::shortest_path::{mark_syntax, ExceededGraphLimit};
use crate::diff::sliders::fix_all_sliders;
use crate::diff::unchanged;
use crate::line_parser;
use crate::options::DiffOptions;
use crate::parse::folds;
use crate::parse::guess_language::{guess, language_name, LanguageOverride};
#[cfg(all(test, feature = "native-grammars"))]
use crate::parse::native::NativeParser;
use crate::parse::syntax::{self, init_next_prev};
use crate::parse::tree::{ParseProvider, ParsedFile};
use crate::parse::tree_sitter_parser as tsp;
use crate::summary::{DiffResult, FallbackCause, FileContent, FileFormat, Highlight};
use humansize::{format_size, FormatSizeOptions, BINARY};
use std::{env, fmt, path::Path};
use typed_arena::Arena;

/// The fallback reason for a file diffed by line because of what it is.
fn by_line_reason(cause: FallbackCause) -> &'static str {
    match cause {
        FallbackCause::Generated => "generated file, diffed by line",
        FallbackCause::Hidden => "hidden file, diffed by line",
        FallbackCause::ByteLimit | FallbackCause::GraphLimit | FallbackCause::ParseErrorLimit => {
            unreachable!("only a file's tags choose a line diff up front")
        }
    }
}

/// A file whose fold query captured one syntax node with two different
/// ranges. The file is not diffed; the stream reports it as a
/// `query_conflict` error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryConflict {
    /// The file's display path.
    pub(crate) path: String,
    pub(crate) side: Side,
    pub(crate) conflict: folds::Conflict,
}

impl fmt::Display for QueryConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (first, second) = &self.conflict.sources;
        write!(
            f,
            "{}:{}{}: {first} and {second} capture the same {} with different fold ranges or indents",
            self.path,
            self.conflict.line + 1,
            match self.side {
                Side::Left => " (before)",
                Side::Right => "",
            },
            self.conflict.kind,
        )
    }
}

impl std::error::Error for QueryConflict {}

/// Why a file was not diffed. The stream reports it as the file's error.
#[derive(Debug)]
pub enum DiffError {
    /// The queries of the file's language do not compile.
    Query(ConfigError),
    Conflict(QueryConflict),
}

impl fmt::Display for DiffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Query(error) => error.fmt(f),
            Self::Conflict(conflict) => conflict.fmt(f),
        }
    }
}

impl std::error::Error for DiffError {}

impl From<ConfigError> for DiffError {
    fn from(error: ConfigError) -> Self {
        Self::Query(error)
    }
}

impl From<QueryConflict> for DiffError {
    fn from(conflict: QueryConflict) -> Self {
        Self::Conflict(conflict)
    }
}

#[cfg(all(test, feature = "native-grammars"))]
impl DiffResult {
    pub(crate) fn from_sources(path: &str, lhs: &str, rhs: &str) -> Self {
        Self::from_sources_with_params(path, lhs, rhs, &body_params())
    }

    /// A diff with the given parameters, for tests whose queries cannot
    /// conflict.
    pub(crate) fn from_sources_with_params(
        path: &str,
        lhs: &str,
        rhs: &str,
        params: &Params,
    ) -> Self {
        Self::try_from_sources_with_params(path, lhs, rhs, params)
            .expect("the test's fold queries do not conflict")
    }

    pub(crate) fn try_from_sources_with_params(
        path: &str,
        lhs: &str,
        rhs: &str,
        params: &Params,
    ) -> Result<Self, DiffError> {
        Self::from_sources_with_options(
            path,
            lhs,
            rhs,
            &NativeParser(params),
            &DiffOptions::default(),
        )
    }
}

impl DiffResult {
    pub fn from_sources_with_options(
        path: &str,
        lhs: &str,
        rhs: &str,
        provider: &impl ParseProvider,
        options: &DiffOptions,
    ) -> Result<Self, DiffError> {
        diff_file_content(provider, path, lhs, rhs, options, &[])
    }
}

pub fn diff_file_content(
    provider: &impl ParseProvider,
    display_path: &str,
    lhs_src: &str,
    rhs_src: &str,
    diff_options: &DiffOptions,
    overrides: &[(LanguageOverride, Vec<glob::Pattern>)],
) -> Result<DiffResult, DiffError> {
    // A deleted file's language comes from what it was.
    let guess_src = if rhs_src.is_empty() { lhs_src } else { rhs_src };
    let language = guess(Path::new(display_path), guess_src, overrides);

    if lhs_src == rhs_src {
        let file_format = match language {
            Some(language) => FileFormat::SupportedLanguage(language),
            None => FileFormat::PlainText,
        };
        let mut lhs_folds = Vec::new();
        let mut rhs_folds = Vec::new();
        let (lhs_highlights, rhs_highlights) = match language {
            Some(lang) if diff_options.parse_unchanged && diff_options.by_line.is_none() => {
                if let Some(parsed) = provider.parse_side(lang, Side::Left, lhs_src)? {
                    let hl = if diff_options.syntax {
                        let h = parsed.highlights(lhs_src);
                        (h.clone(), h)
                    } else {
                        (Vec::new(), Vec::new())
                    };
                    let arena = Arena::new();
                    if let Ok((lhs, rhs)) = tsp::to_syntax_with_limit(
                        lhs_src,
                        rhs_src,
                        &parsed,
                        &parsed,
                        &arena,
                        diff_options,
                    ) {
                        let mut change_map = ChangeMap::default();
                        unchanged::mark_unchanged(&lhs, &rhs, &mut change_map);
                        let _ = syntax::change_positions(&lhs, &change_map, &mut lhs_folds);
                        let _ = syntax::change_positions(&rhs, &change_map, &mut rhs_folds);
                    }
                    hl
                } else {
                    (Vec::new(), Vec::new())
                }
            }
            Some(lang) if diff_options.syntax => {
                if let Some(parsed) = provider.parse_side(lang, Side::Left, lhs_src)? {
                    let h = parsed.highlights(lhs_src);
                    (h.clone(), h)
                } else {
                    (Vec::new(), Vec::new())
                }
            }
            _ => (Vec::new(), Vec::new()),
        };

        // If the two files are byte-for-byte identical, skip graph diffing
        // while keeping paired folds so shape plugins can frame highlights.
        return Ok(DiffResult {
            file_format,
            lhs_src: FileContent::Text(lhs_src.into()),
            rhs_src: FileContent::Text(rhs_src.into()),
            lhs_positions: vec![],
            rhs_positions: vec![],
            lhs_folds,
            rhs_folds,
            lhs_highlights,
            rhs_highlights,
        });
    }

    let mut lhs_folds = Vec::new();
    let mut lhs_highlights: Vec<Highlight> = Vec::new();
    let mut rhs_highlights: Vec<Highlight> = Vec::new();
    let mut rhs_folds = Vec::new();
    let (file_format, lhs_positions, rhs_positions) = match language {
        _ if diff_options.by_line.is_some() => {
            let cause = diff_options.by_line.expect("checked above");
            let file_format = FileFormat::TextFallback {
                cause,
                reason: by_line_reason(cause).to_owned(),
            };
            let (lhs_positions, rhs_positions) = line_parser::change_positions(lhs_src, rhs_src);
            (file_format, lhs_positions, rhs_positions)
        }
        None => {
            let file_format = FileFormat::PlainText;
            let (lhs_positions, rhs_positions) = line_parser::change_positions(lhs_src, rhs_src);
            (file_format, lhs_positions, rhs_positions)
        }
        Some(language)
            if lhs_src.len() > diff_options.byte_limit
                || rhs_src.len() > diff_options.byte_limit =>
        {
            let _ = language;
            let num_bytes = std::cmp::max(lhs_src.len(), rhs_src.len());
            let format_options = FormatSizeOptions::from(BINARY).decimal_places(1);
            let file_format = FileFormat::TextFallback {
                cause: FallbackCause::ByteLimit,
                reason: format!(
                    "{} exceeded diff.byte_limit ({}); raise it in diffr config",
                    format_size(num_bytes, format_options),
                    diff_options.byte_limit
                ),
            };
            let (lhs_positions, rhs_positions) = line_parser::change_positions(lhs_src, rhs_src);
            (file_format, lhs_positions, rhs_positions)
        }
        Some(language) => {
            let arena = Arena::new();
            let lhs_parsed = provider.parse_side(language, Side::Left, lhs_src)?;
            let rhs_parsed = provider.parse_side(language, Side::Right, rhs_src)?;
            match (lhs_parsed, rhs_parsed) {
                (Some(lhs_tree), Some(rhs_tree)) => {
                    if diff_options.syntax {
                        lhs_highlights = lhs_tree.highlights(lhs_src);
                        rhs_highlights = rhs_tree.highlights(rhs_src);
                    }
                    match tsp::to_syntax_with_limit(
                        lhs_src,
                        rhs_src,
                        &lhs_tree,
                        &rhs_tree,
                        &arena,
                        diff_options,
                    ) {
                        Ok((lhs, rhs)) => {
                            let mut change_map = ChangeMap::default();
                            let possibly_changed = if env::var("DFT_DBG_KEEP_UNCHANGED").is_ok() {
                                vec![(lhs.clone(), rhs.clone())]
                            } else {
                                unchanged::mark_unchanged(&lhs, &rhs, &mut change_map)
                            };

                            let mut exceeded_graph_limit = false;

                            for (lhs_section_nodes, rhs_section_nodes) in possibly_changed {
                                init_next_prev(&lhs_section_nodes);
                                init_next_prev(&rhs_section_nodes);

                                match mark_syntax(
                                    lhs_section_nodes.first().copied(),
                                    rhs_section_nodes.first().copied(),
                                    &mut change_map,
                                    diff_options.graph_limit,
                                ) {
                                    Ok(()) => {}
                                    Err(ExceededGraphLimit {}) => {
                                        exceeded_graph_limit = true;
                                        break;
                                    }
                                }
                            }

                            if exceeded_graph_limit {
                                // The parse still stands, so its folds do,
                                // each unpaired: nothing matched the nodes
                                // they belong to.
                                folds::unmatched(&lhs, &mut lhs_folds);
                                folds::unmatched(&rhs, &mut rhs_folds);
                                let (lhs_positions, rhs_positions) =
                                    line_parser::change_positions(lhs_src, rhs_src);
                                (
                                    FileFormat::TextFallback {
                                        cause: FallbackCause::GraphLimit,
                                        reason: format!(
                                            "structural diff exceeded diff.graph_limit ({}); raise it in diffr config",
                                            diff_options.graph_limit
                                        ),
                                    },
                                    lhs_positions,
                                    rhs_positions,
                                )
                            } else {
                                fix_all_sliders(language, &lhs, &mut change_map);
                                fix_all_sliders(language, &rhs, &mut change_map);

                                let mut lhs_positions =
                                    syntax::change_positions(&lhs, &change_map, &mut lhs_folds);
                                let mut rhs_positions =
                                    syntax::change_positions(&rhs, &change_map, &mut rhs_folds);

                                if diff_options.ignore_comments {
                                    let lhs_comments = tsp::comment_positions(&lhs_tree, lhs_src);
                                    lhs_positions.extend(lhs_comments);

                                    let rhs_comments = tsp::comment_positions(&rhs_tree, rhs_src);
                                    rhs_positions.extend(rhs_comments);
                                }

                                (
                                    FileFormat::SupportedLanguage(language),
                                    lhs_positions,
                                    rhs_positions,
                                )
                            }
                        }
                        Err(tsp::ToSyntaxError::QueryConflict(conflict, side)) => {
                            return Err(QueryConflict {
                                path: display_path.to_owned(),
                                side,
                                conflict,
                            }
                            .into());
                        }
                        Err(tsp::ToSyntaxError::ExceededParseErrorLimit(
                            tsp::ExceededParseErrorLimit {
                                error_count,
                                first_error_pos,
                            },
                        )) => {
                            let location = match first_error_pos {
                                Some((line, column, side)) => {
                                    let in_initial = match side {
                                        Side::Left => " in initial file",
                                        Side::Right => "",
                                    };
                                    format!(
                                        ", first at {}:{}{}",
                                        line.display(),
                                        column,
                                        in_initial
                                    )
                                }
                                None => "".to_owned(),
                            };
                            let file_format = FileFormat::TextFallback {
                                cause: FallbackCause::ParseErrorLimit,
                                reason: format!(
                                    "{} {} parse error{}{}, exceeded diff.parse_error_limit ({}); raise it in diffr config",
                                    error_count,
                                    language_name(language),
                                    if error_count == 1 { "" } else { "s" },
                                    location,
                                    diff_options.parse_error_limit
                                ),
                            };

                            // The trees parsed, only with too many errors to
                            // match on. Folds and context still come from them.
                            let conflict = |side| {
                                move |conflict| QueryConflict {
                                    path: display_path.to_owned(),
                                    side,
                                    conflict,
                                }
                            };
                            let (lhs, _) = tsp::to_syntax(
                                &lhs_tree,
                                lhs_src,
                                &arena,
                                diff_options.ignore_comments,
                            )
                            .map_err(conflict(Side::Left))?;
                            let (rhs, _) = tsp::to_syntax(
                                &rhs_tree,
                                rhs_src,
                                &arena,
                                diff_options.ignore_comments,
                            )
                            .map_err(conflict(Side::Right))?;
                            // Folds are identified by syntax id, which only
                            // exists once both sides are numbered.
                            syntax::init_all_info(&lhs, &rhs);
                            folds::unmatched(&lhs, &mut lhs_folds);
                            folds::unmatched(&rhs, &mut rhs_folds);

                            let (lhs_positions, rhs_positions) =
                                line_parser::change_positions(lhs_src, rhs_src);
                            (file_format, lhs_positions, rhs_positions)
                        }
                    }
                }
                _ => {
                    let file_format = FileFormat::PlainText;
                    let (lhs_positions, rhs_positions) =
                        line_parser::change_positions(lhs_src, rhs_src);
                    (file_format, lhs_positions, rhs_positions)
                }
            }
        }
    };

    Ok(DiffResult {
        file_format,
        lhs_src: FileContent::Text(lhs_src.to_owned()),
        rhs_src: FileContent::Text(rhs_src.to_owned()),
        lhs_positions,
        rhs_positions,
        lhs_folds,
        rhs_folds,
        lhs_highlights,
        rhs_highlights,
    })
}

#[cfg(all(test, feature = "native-grammars"))]
mod parity_tests {
    use super::*;
    use crate::pairing::Pairing;
    use crate::parse::native;
    use crate::protocol::{project, FileRef};

    fn assert_parity(path: &str, lhs: &str, rhs: &str, options: &DiffOptions) {
        let params = Params::default();
        let native =
            diff_file_content(&NativeParser(&params), path, lhs, rhs, options, &[]).unwrap();
        let lang = guess(Path::new(path), if rhs.is_empty() { lhs } else { rhs }, &[]).unwrap();
        let cfg = params.language(lang).unwrap();
        let lhs_side = native::snapshot_parsed_side(&native::to_tree(lhs, cfg.parser), lhs, cfg);
        let rhs_side = native::snapshot_parsed_side(&native::to_tree(rhs, cfg.parser), rhs, cfg);
        let parsed = DiffResult::from_sources_with_options(
            path,
            lhs,
            rhs,
            &crate::parse::tree::ExternalParser {
                lhs: Some(&lhs_side),
                rhs: Some(&rhs_side),
            },
            options,
        )
        .unwrap();
        let file = Pairing::Both {
            lhs: FileRef {
                path: path.to_owned(),
                oid: String::new(),
                mode: "100644".to_owned(),
            },
            rhs: FileRef {
                path: path.to_owned(),
                oid: String::new(),
                mode: "100644".to_owned(),
            },
        };
        let sizes = (lhs.len() as u64, rhs.len() as u64);
        assert_eq!(
            serde_json::to_value(project::diff(
                &native,
                project::Inputs { file: &file, sizes }
            ))
            .unwrap(),
            serde_json::to_value(project::diff(
                &parsed,
                project::Inputs { file: &file, sizes }
            ))
            .unwrap(),
            "parity mismatch for {path}"
        );
    }

    #[test]
    fn parsed_seam_matches_native_goldens_across_languages() {
        let ts_before = "export function f(a: number) {\n  const x = a + 1;\n  return x * 2;\n}\n";
        let ts_after =
            "export function f(a: number, b: number) {\n  const x = a + b;\n  return x * 2;\n}\n";
        assert_parity(
            "src/a.ts",
            ts_before,
            ts_after,
            &DiffOptions {
                syntax: true,
                ..DiffOptions::default()
            },
        );
        assert_parity(
            "src/unchanged.ts",
            ts_before,
            ts_before,
            &DiffOptions {
                syntax: true,
                parse_unchanged: true,
                ..DiffOptions::default()
            },
        );
        assert_parity(
            "app.py",
            "def a(x):\n    return x + 1\n",
            "def a(x, z):\n    return x + z\n",
            &DiffOptions::default(),
        );
        assert_parity(
            "lib.rs",
            "fn add(a: i32) -> i32 {\n    a + 1\n}\n",
            "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n",
            &DiffOptions::default(),
        );
        assert_parity(
            "index.html",
            "<style>.a { color: red; }</style><script>const x = 1;</script>\n",
            "<style>.a { color: blue; }</style><script>const x = 2;</script>\n",
            &DiffOptions::default(),
        );
    }
}
