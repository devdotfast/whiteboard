//! Shared source-to-domain diff computation, independent of CLI and transport.
#[cfg(all(test, feature = "native-grammars"))]
use crate::config::body_params;
use crate::config::ConfigError;
#[cfg(feature = "native-grammars")]
use crate::config::Params;
use crate::constants::Side;
use crate::diff::changes::ChangeMap;
use crate::diff::shortest_path::{mark_syntax, ExceededGraphLimit};
use crate::diff::sliders::fix_all_sliders;
use crate::diff::unchanged;
use crate::line_parser;
use crate::options::DiffOptions;
use crate::parse::folds;
use crate::parse::guess_language::{guess, language_name, Language, LanguageOverride};
use crate::parse::language_spec;
use crate::parse::syntax::{self, init_next_prev, MatchedPos, Syntax};
use crate::parse::syntax_builder::{self, ExceededParseErrorLimit, ToSyntaxError};
use crate::parse::tree::{HighlightCaptureInput, ParsedSide};
#[cfg(feature = "native-grammars")]
use crate::parse::tree_sitter_parser as tsp;
use crate::summary::{DiffResult, FallbackCause, FileContent, FileFormat, Highlight};
use humansize::{format_size, FormatSizeOptions, BINARY};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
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

impl DiffResult {
    #[cfg(all(test, feature = "native-grammars"))]
    pub(crate) fn from_sources(path: &str, lhs: &str, rhs: &str) -> Self {
        Self::from_sources_with_params(path, lhs, rhs, &body_params())
    }

    /// A diff with the given parameters, for tests whose queries cannot
    /// conflict.
    #[cfg(all(test, feature = "native-grammars"))]
    pub(crate) fn from_sources_with_params(
        path: &str,
        lhs: &str,
        rhs: &str,
        params: &Params,
    ) -> Self {
        Self::try_from_sources_with_params(path, lhs, rhs, params)
            .expect("the test's fold queries do not conflict")
    }

    #[cfg(all(test, feature = "native-grammars"))]
    pub(crate) fn try_from_sources_with_params(
        path: &str,
        lhs: &str,
        rhs: &str,
        params: &Params,
    ) -> Result<Self, DiffError> {
        Self::from_sources_with_options(path, lhs, rhs, params, &DiffOptions::default())
    }

    #[cfg(feature = "native-grammars")]
    pub fn from_sources_with_options(
        path: &str,
        lhs: &str,
        rhs: &str,
        params: &Params,
        options: &DiffOptions,
    ) -> Result<Self, DiffError> {
        diff_file_content(params, path, lhs, rhs, options, &[])
    }

    /// Diff using externally parsed trees and query captures (e.g. from
    /// `web-tree-sitter` in the browser). Runs the exact same fold, syntax,
    /// structural diff, and fallback logic as [`Self::from_sources_with_options`].
    pub fn from_parsed_with_options(
        path: &str,
        lhs: &str,
        rhs: &str,
        lhs_parsed: Option<&ParsedSide>,
        rhs_parsed: Option<&ParsedSide>,
        options: &DiffOptions,
    ) -> Result<Self, DiffError> {
        diff_parsed_content(path, lhs, rhs, lhs_parsed, rhs_parsed, options, &[])
    }
}

fn intern_capture_name(name: &str) -> &'static str {
    static INTERNER: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut set = INTERNER
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap();
    if let Some(&existing) = set.get(name) {
        return existing;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    set.insert(leaked);
    leaked
}

fn highlights_from_captures(captures: &[HighlightCaptureInput]) -> Vec<Highlight> {
    captures
        .iter()
        .filter(|c| c.start_byte < c.end_byte)
        .map(|c| (c.start_byte, c.end_byte, intern_capture_name(&c.name)))
        .collect()
}

/// Core structural diffing over already-built [`Syntax`] trees, shared by
/// native `tree-sitter` and external (`web-tree-sitter`) parsing.
fn diff_syntax_nodes<'a>(
    language: Language,
    lhs_src: &str,
    rhs_src: &str,
    lhs: &[&'a Syntax<'a>],
    rhs: &[&'a Syntax<'a>],
    diff_options: &DiffOptions,
    lhs_folds: &mut Vec<folds::Fold>,
    rhs_folds: &mut Vec<folds::Fold>,
    comment_positions: impl FnOnce() -> (Vec<MatchedPos>, Vec<MatchedPos>),
) -> (FileFormat, Vec<MatchedPos>, Vec<MatchedPos>) {
    let mut change_map = ChangeMap::default();
    let possibly_changed = if env::var("DFT_DBG_KEEP_UNCHANGED").is_ok() {
        vec![(lhs.to_vec(), rhs.to_vec())]
    } else {
        unchanged::mark_unchanged(lhs, rhs, &mut change_map)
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
        folds::unmatched(lhs, lhs_folds);
        folds::unmatched(rhs, rhs_folds);
        let (lhs_positions, rhs_positions) = line_parser::change_positions(lhs_src, rhs_src);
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
        fix_all_sliders(language, lhs, &mut change_map);
        fix_all_sliders(language, rhs, &mut change_map);

        let mut lhs_positions = syntax::change_positions(lhs, &change_map, lhs_folds);
        let mut rhs_positions = syntax::change_positions(rhs, &change_map, rhs_folds);

        if diff_options.ignore_comments {
            let (lhs_comments, rhs_comments) = comment_positions();
            lhs_positions.extend(lhs_comments);
            rhs_positions.extend(rhs_comments);
        }

        (
            FileFormat::SupportedLanguage(language),
            lhs_positions,
            rhs_positions,
        )
    }
}

/// Diff two sides using externally parsed trees and query captures.
pub fn diff_parsed_content(
    display_path: &str,
    lhs_src: &str,
    rhs_src: &str,
    lhs_parsed: Option<&ParsedSide>,
    rhs_parsed: Option<&ParsedSide>,
    diff_options: &DiffOptions,
    overrides: &[(LanguageOverride, Vec<glob::Pattern>)],
) -> Result<DiffResult, DiffError> {
    let guess_src = if rhs_src.is_empty() { lhs_src } else { rhs_src };
    let language = guess(Path::new(display_path), guess_src, overrides);

    if lhs_src == rhs_src {
        let file_format = match language {
            Some(language) => FileFormat::SupportedLanguage(language),
            None => FileFormat::PlainText,
        };
        let mut lhs_folds = Vec::new();
        let mut rhs_folds = Vec::new();
        let parsed = lhs_parsed.or(rhs_parsed);
        let (lhs_highlights, rhs_highlights) = match (language, parsed) {
            (Some(lang), Some(side))
                if diff_options.parse_unchanged && diff_options.by_line.is_none() =>
            {
                let spec = language_spec::from_language(lang);
                let hl = if diff_options.syntax {
                    let h = highlights_from_captures(&side.highlights);
                    (h.clone(), h)
                } else {
                    (Vec::new(), Vec::new())
                };
                let arena = Arena::new();
                if let Ok((lhs, rhs)) = syntax_builder::to_syntax_from_parsed_sides_with_limit(
                    lhs_src,
                    rhs_src,
                    side,
                    side,
                    &arena,
                    spec,
                    diff_options,
                ) {
                    let mut change_map = ChangeMap::default();
                    unchanged::mark_unchanged(&lhs, &rhs, &mut change_map);
                    let _ = syntax::change_positions(&lhs, &change_map, &mut lhs_folds);
                    let _ = syntax::change_positions(&rhs, &change_map, &mut rhs_folds);
                }
                hl
            }
            (Some(_), Some(side)) if diff_options.syntax => {
                let h = highlights_from_captures(&side.highlights);
                (h.clone(), h)
            }
            _ => (Vec::new(), Vec::new()),
        };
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
    let mut rhs_folds = Vec::new();
    let mut lhs_highlights: Vec<Highlight> = Vec::new();
    let mut rhs_highlights: Vec<Highlight> = Vec::new();

    let (file_format, lhs_positions, rhs_positions) = if let Some(cause) = diff_options.by_line {
        let file_format = FileFormat::TextFallback {
            cause,
            reason: by_line_reason(cause).to_owned(),
        };
        let (lhs_positions, rhs_positions) = line_parser::change_positions(lhs_src, rhs_src);
        (file_format, lhs_positions, rhs_positions)
    } else if lhs_src.len() > diff_options.byte_limit || rhs_src.len() > diff_options.byte_limit {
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
    } else {
        match (language, lhs_parsed, rhs_parsed) {
            (Some(lang), Some(lhs_side), Some(rhs_side)) => {
                let spec = language_spec::from_language(lang);
                if diff_options.syntax {
                    lhs_highlights = highlights_from_captures(&lhs_side.highlights);
                    rhs_highlights = highlights_from_captures(&rhs_side.highlights);
                }
                let arena = Arena::new();
                match syntax_builder::to_syntax_from_parsed_sides_with_limit(
                    lhs_src,
                    rhs_src,
                    lhs_side,
                    rhs_side,
                    &arena,
                    spec,
                    diff_options,
                ) {
                    Ok((lhs, rhs)) => diff_syntax_nodes(
                        lang,
                        lhs_src,
                        rhs_src,
                        &lhs,
                        &rhs,
                        diff_options,
                        &mut lhs_folds,
                        &mut rhs_folds,
                        || {
                            (
                                syntax_builder::comment_positions_from_parsed_side(
                                    lhs_side, lhs_src, spec,
                                ),
                                syntax_builder::comment_positions_from_parsed_side(
                                    rhs_side, rhs_src, spec,
                                ),
                            )
                        },
                    ),
                    Err(ToSyntaxError::QueryConflict(conflict, side)) => {
                        return Err(QueryConflict {
                            path: display_path.to_owned(),
                            side,
                            conflict,
                        }
                        .into());
                    }
                    Err(ToSyntaxError::ExceededParseErrorLimit(ExceededParseErrorLimit {
                        error_count,
                        first_error_pos,
                    })) => {
                        let location = match first_error_pos {
                            Some((line, column, side)) => {
                                let in_initial = match side {
                                    Side::Left => " in initial file",
                                    Side::Right => "",
                                };
                                format!(", first at {}:{}{}", line.display(), column, in_initial)
                            }
                            None => "".to_owned(),
                        };
                        let file_format = FileFormat::TextFallback {
                            cause: FallbackCause::ParseErrorLimit,
                            reason: format!(
                                "{} {} parse error{}{}, exceeded diff.parse_error_limit ({}); raise it in diffr config",
                                error_count,
                                language_name(lang),
                                if error_count == 1 { "" } else { "s" },
                                location,
                                diff_options.parse_error_limit
                            ),
                        };
                        let conflict = |side| {
                            move |conflict| QueryConflict {
                                path: display_path.to_owned(),
                                side,
                                conflict,
                            }
                        };
                        let (lhs, _) = syntax_builder::to_syntax_from_parsed_side(
                            lhs_side,
                            lhs_src,
                            &arena,
                            spec,
                            diff_options.ignore_comments,
                        )
                        .map_err(conflict(Side::Left))?;
                        let (rhs, _) = syntax_builder::to_syntax_from_parsed_side(
                            rhs_side,
                            rhs_src,
                            &arena,
                            spec,
                            diff_options.ignore_comments,
                        )
                        .map_err(conflict(Side::Right))?;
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

#[cfg(feature = "native-grammars")]
pub fn diff_file_content(
    params: &Params,
    display_path: &str,
    lhs_src: &str,
    rhs_src: &str,
    diff_options: &DiffOptions,
    overrides: &[(LanguageOverride, Vec<glob::Pattern>)],
) -> Result<DiffResult, DiffError> {
    // A deleted file's language comes from what it was.
    let guess_src = if rhs_src.is_empty() { lhs_src } else { rhs_src };
    let language = guess(Path::new(display_path), guess_src, overrides);
    let lang_config = language
        .map(|lang| params.language(lang).map(|config| (lang, config)))
        .transpose()?;

    // Highlights come from the same parse as the folds, so a side that
    // parsed has them whether or not the match runs.
    let highlights = |lhs_tree: &tree_sitter::Tree, rhs_tree: &tree_sitter::Tree, parser| {
        if diff_options.syntax {
            (
                tsp::highlight_captures(lhs_tree, lhs_src, parser),
                tsp::highlight_captures(rhs_tree, rhs_src, parser),
            )
        } else {
            (Vec::new(), Vec::new())
        }
    };

    if lhs_src == rhs_src {
        let file_format = match language {
            Some(language) => FileFormat::SupportedLanguage(language),
            None => FileFormat::PlainText,
        };
        let mut lhs_folds = Vec::new();
        let mut rhs_folds = Vec::new();
        let (lhs_highlights, rhs_highlights) = match lang_config {
            Some((_, lang_config))
                if diff_options.parse_unchanged && diff_options.by_line.is_none() =>
            {
                let tree = tsp::to_tree(lhs_src, lang_config.parser);
                let hl = if diff_options.syntax {
                    highlights(&tree, &tree, lang_config.parser)
                } else {
                    (Vec::new(), Vec::new())
                };
                let arena = Arena::new();
                if let Ok((lhs, rhs)) = tsp::to_syntax_with_limit(
                    lhs_src,
                    rhs_src,
                    &tree,
                    &tree,
                    &arena,
                    lang_config,
                    diff_options,
                ) {
                    let mut change_map = ChangeMap::default();
                    unchanged::mark_unchanged(&lhs, &rhs, &mut change_map);
                    let _ = syntax::change_positions(&lhs, &change_map, &mut lhs_folds);
                    let _ = syntax::change_positions(&rhs, &change_map, &mut rhs_folds);
                }
                hl
            }
            Some((_, lang_config)) if diff_options.syntax => {
                let tree = tsp::to_tree(lhs_src, lang_config.parser);
                highlights(&tree, &tree, lang_config.parser)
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
    let (file_format, lhs_positions, rhs_positions) = match lang_config {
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
        Some((language, lang_config)) => {
            let arena = Arena::new();
            match tsp::to_tree_with_limit(diff_options, lang_config.parser, lhs_src, rhs_src) {
                Ok((lhs_tree, rhs_tree)) => {
                    (lhs_highlights, rhs_highlights) =
                        highlights(&lhs_tree, &rhs_tree, lang_config.parser);
                    match tsp::to_syntax_with_limit(
                        lhs_src,
                        rhs_src,
                        &lhs_tree,
                        &rhs_tree,
                        &arena,
                        lang_config,
                        diff_options,
                    ) {
                        Ok((lhs, rhs)) => diff_syntax_nodes(
                            language,
                            lhs_src,
                            rhs_src,
                            &lhs,
                            &rhs,
                            diff_options,
                            &mut lhs_folds,
                            &mut rhs_folds,
                            || {
                                (
                                    tsp::comment_positions(&lhs_tree, lhs_src, lang_config),
                                    tsp::comment_positions(&rhs_tree, rhs_src, lang_config),
                                )
                            },
                        ),
                        Err(ToSyntaxError::QueryConflict(conflict, side)) => {
                            return Err(QueryConflict {
                                path: display_path.to_owned(),
                                side,
                                conflict,
                            }
                            .into());
                        }
                        Err(ToSyntaxError::ExceededParseErrorLimit(ExceededParseErrorLimit {
                            error_count,
                            first_error_pos,
                        })) => {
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
                                lang_config,
                                diff_options.ignore_comments,
                            )
                            .map_err(conflict(Side::Left))?;
                            let (rhs, _) = tsp::to_syntax(
                                &rhs_tree,
                                rhs_src,
                                &arena,
                                lang_config,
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
                Err(tsp::ExceededByteLimit(num_bytes)) => {
                    let format_options = FormatSizeOptions::from(BINARY).decimal_places(1);
                    let file_format = FileFormat::TextFallback {
                        cause: FallbackCause::ByteLimit,
                        reason: format!(
                            "{} exceeded diff.byte_limit ({}); raise it in diffr config",
                            format_size(num_bytes, format_options),
                            diff_options.byte_limit
                        ),
                    };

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
    use crate::protocol::{project, FileRef};

    fn assert_native_and_parsed_parity(path: &str, lhs: &str, rhs: &str, options: &DiffOptions) {
        let params = Params::default();
        let native = diff_file_content(&params, path, lhs, rhs, options, &[]).unwrap();

        let guess_src = if rhs.is_empty() { lhs } else { rhs };
        let lang = guess(Path::new(path), guess_src, &[]).expect("language");
        let lang_cfg = params.language(lang).unwrap();
        let lhs_tree = tsp::to_tree(lhs, lang_cfg.parser);
        let rhs_tree = tsp::to_tree(rhs, lang_cfg.parser);
        let lhs_side = tsp::snapshot_parsed_side(&lhs_tree, lhs, lang_cfg);
        let rhs_side = tsp::snapshot_parsed_side(&rhs_tree, rhs, lang_cfg);
        let parsed = diff_parsed_content(
            path,
            lhs,
            rhs,
            Some(&lhs_side),
            Some(&rhs_side),
            options,
            &[],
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
        let native_json = serde_json::to_value(project::diff(
            &native,
            project::Inputs { file: &file, sizes },
        ))
        .unwrap();
        let parsed_json = serde_json::to_value(project::diff(
            &parsed,
            project::Inputs { file: &file, sizes },
        ))
        .unwrap();
        assert_eq!(native_json, parsed_json, "parity mismatch for {path}");
    }

    #[test]
    fn parsed_seam_matches_native_goldens_across_languages() {
        let ts_before = "export function f(a: number) {\n  const x = a + 1;\n  return x * 2;\n}\n";
        let ts_after =
            "export function f(a: number, b: number) {\n  const x = a + b;\n  return x * 2;\n}\n";
        assert_native_and_parsed_parity(
            "src/a.ts",
            ts_before,
            ts_after,
            &DiffOptions {
                syntax: true,
                ..DiffOptions::default()
            },
        );
        // Unchanged file with parse_unchanged (the cloudboard lens case).
        assert_native_and_parsed_parity(
            "src/unchanged.ts",
            ts_before,
            ts_before,
            &DiffOptions {
                syntax: true,
                parse_unchanged: true,
                ..DiffOptions::default()
            },
        );
        // Python indentation-based folds.
        let py_before = "def alpha(x):\n    y = x + 1\n    return y\n";
        let py_after = "def alpha(x, z):\n    y = x + z\n    return y\n";
        assert_native_and_parsed_parity("app.py", py_before, py_after, &DiffOptions::default());
        // Rust.
        let rs_before = "fn add(a: i32) -> i32 {\n    a + 1\n}\n";
        let rs_after = "fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";
        assert_native_and_parsed_parity("lib.rs", rs_before, rs_after, &DiffOptions::default());
        // HTML with embedded CSS + JS subtrees.
        let html_before = "<style>.a { color: red; }</style><script>const x = 1;</script>\n";
        let html_after = "<style>.a { color: blue; }</style><script>const x = 2;</script>\n";
        assert_native_and_parsed_parity(
            "index.html",
            html_before,
            html_after,
            &DiffOptions::default(),
        );
    }
}
