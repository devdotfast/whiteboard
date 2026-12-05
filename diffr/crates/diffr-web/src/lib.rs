//! diffr in the browser. A [`Differ`] holds what the native diffr builds
//! once per run: the configuration, its compiled queries, the classifier
//! and the shape plugins, linked in (see [`plugins`]). [`Differ::diff`]
//! turns the two sides of one changed file into its `file` record of the
//! wire protocol, shaped by the plugins as the native diffr shapes it.
//! Fetching the sources is the page's job.
use diffr_core::config::{Config, Params};
use diffr_core::engine::DiffError;
use diffr_core::options::DiffOptions;
use diffr_core::pairing::Pairing;
use diffr_core::parse::guess_language::{grammar_symbol, guess};
use diffr_core::parse::tree::ParsedSide;
use diffr_core::parse::tree_sitter_parser;
use diffr_core::plugin::walk::prepare_for_shape;
use diffr_core::plugin::MutationFailed;
use diffr_core::present::present;
use diffr_core::protocol::project::{self, Inputs};
use diffr_core::protocol::{Diff, Event, FileChange, FileRef, FileStatus, Outcome, Problem};
use diffr_core::summary::{DiffResult, FallbackCause, FileContent, FileFormat};
use diffr_core::tags;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use wasm_bindgen::prelude::*;

mod plugins;
mod utf16;

#[wasm_bindgen]
pub struct Differ {
    params: Params,
    options: DiffOptions,
    classifier: Option<plugins::Classifier>,
    pipeline: plugins::Pipeline,
    notices: Vec<String>,
}

/// One side of a changed file, as the page names it.
#[derive(Deserialize)]
struct Side {
    path: String,
    #[serde(default)]
    oid: String,
    #[serde(default)]
    mode: String,
    /// The file's text; absent before it is fetched.
    #[serde(default)]
    text: Option<String>,
    /// Externally parsed syntax tree and query captures (e.g. from `web-tree-sitter`).
    /// Its byte and column fields arrive in UTF-16 code units of `text`;
    /// [`Differ::diff_json`] converts them to UTF-8 bytes.
    #[serde(default)]
    parsed: Option<ParsedSide>,
}

/// 0-based half-open line ranges to highlight on each side of a file.
#[derive(Default, Deserialize)]
pub struct Highlights {
    #[serde(default)]
    pub lhs: Vec<(u32, u32)>,
    #[serde(default)]
    pub rhs: Vec<(u32, u32)>,
}

/// Options for [`shape`].
#[derive(Default, Deserialize)]
pub struct ShapeOptions {
    #[serde(default, rename = "contextLines")]
    pub context_lines: Option<u32>,
}

const DEFAULT_CONTEXT_LINES: u32 = 3;

#[derive(Deserialize)]
struct Request {
    status: FileStatus,
    lhs: Option<Side>,
    rhs: Option<Side>,
    /// Ask for highlight captures.
    #[serde(default)]
    syntax: bool,
    /// Optional highlighted line ranges to keep open and frame alongside changes.
    #[serde(default)]
    highlights: Option<Highlights>,
    /// Context lines around showable lines (defaults to the config's context plugin setting).
    #[serde(default, rename = "contextLines")]
    context_lines: Option<u32>,
}

/// A file as the classifier sees it: its manifest entry, with tags, and why
/// it starts hidden.
#[derive(Serialize)]
struct Classified {
    entry: FileChange,
    #[serde(skip_serializing_if = "Option::is_none")]
    hidden: Option<String>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Preview {
    Ready(Classified),
    Failed { error: String },
}

#[derive(Serialize)]
struct Response {
    #[serde(flatten)]
    classified: Classified,
    event: Event,
}

fn js_error(error: anyhow::Error) -> JsError {
    JsError::new(&format!("{error:#}"))
}

fn file_ref(side: &Side) -> FileRef {
    FileRef {
        path: side.path.clone(),
        oid: side.oid.clone(),
        mode: side.mode.clone(),
    }
}

fn entry(request: &Request) -> anyhow::Result<FileChange> {
    let file = match (&request.lhs, &request.rhs) {
        (Some(lhs), Some(rhs)) => Pairing::Both {
            lhs: file_ref(lhs),
            rhs: file_ref(rhs),
        },
        (Some(lhs), None) => Pairing::LeftOnly { lhs: file_ref(lhs) },
        (None, Some(rhs)) => Pairing::RightOnly { rhs: file_ref(rhs) },
        (None, None) => anyhow::bail!("a changed file needs a side"),
    };
    Ok(FileChange {
        file,
        status: request.status,
        tags: Vec::new(),
        grammar: None,
    })
}

/// The wire record for an error, with the code of its typed cause.
fn problem(error: &anyhow::Error) -> Problem {
    let code = if let Some(error) = error.downcast_ref::<DiffError>() {
        match error {
            DiffError::Query(_) => "query_error",
            DiffError::Conflict(_) => "query_conflict",
            DiffError::Unparsed { .. } => "unparsed",
        }
    } else if error.downcast_ref::<MutationFailed>().is_some() {
        "mutation_failed"
    } else {
        "internal"
    };
    Problem {
        code: code.to_owned(),
        message: format!("{error:#}"),
    }
}

/// `config` with `overrides`, a JSON object, merged over it: a table into a
/// table, anything else replaced.
fn merged(config: Option<&str>, overrides: Option<&str>) -> anyhow::Result<Option<String>> {
    fn merge(base: &mut toml::Table, over: toml::Table) {
        for (key, value) in over {
            match (base.get_mut(&key), value) {
                (Some(toml::Value::Table(base)), toml::Value::Table(over)) => merge(base, over),
                (_, value) => {
                    base.insert(key, value);
                }
            }
        }
    }
    let Some(overrides) = overrides else {
        return Ok(config.map(str::to_owned));
    };
    let mut table: toml::Table = toml::from_str(config.unwrap_or_default())?;
    let over: toml::Table = serde_json::from_str(overrides)?;
    merge(&mut table, over);
    Ok(Some(toml::to_string(&table)?))
}

/// Re-run diffr's `context` shape plugin on a saved NDJSON `file` record with
/// optional highlighted line ranges (`{"lhs": [[start, end], ...], "rhs": [...]}`).
///
/// Both real changes and highlighted ranges are treated as showable: both stay
/// open with their enclosing syntax headers/closers and `contextLines` (default 3)
/// of surrounding context. Leaves carry their `highlighted` spans in the output
/// record separately from `changed`.
#[wasm_bindgen]
pub fn shape(
    file_record: &str,
    highlights: Option<String>,
    options: Option<String>,
) -> Result<String, JsError> {
    console_error_panic_hook::set_once();
    shape_json(file_record, highlights.as_deref(), options.as_deref()).map_err(js_error)
}

/// Plain-Rust implementation of [`shape`], callable in native tests.
pub fn shape_json(
    file_record: &str,
    highlights: Option<&str>,
    options: Option<&str>,
) -> anyhow::Result<String> {
    let event: Event = serde_json::from_str(file_record)?;
    let highlights: Highlights = match highlights {
        Some(json) if !json.trim().is_empty() => serde_json::from_str(json)?,
        _ => Highlights::default(),
    };
    let options: ShapeOptions = match options {
        Some(json) if !json.trim().is_empty() => serde_json::from_str(json)?,
        _ => ShapeOptions::default(),
    };
    let context_lines = options.context_lines.unwrap_or(DEFAULT_CONTEXT_LINES);
    let Event::File { file, outcome } = event else {
        anyhow::bail!("expected a `file` record");
    };
    let Outcome::Diff { diff } = outcome else {
        return Ok(serde_json::to_string(&Event::File { file, outcome })?);
    };
    let Diff::Text { .. } = &diff else {
        return Ok(serde_json::to_string(&Event::File {
            file,
            outcome: Outcome::Diff { diff },
        })?);
    };
    let status = match &file {
        Pairing::Both { .. } => FileStatus::Modified,
        Pairing::LeftOnly { .. } => FileStatus::Deleted,
        Pairing::RightOnly { .. } => FileStatus::Added,
    };
    let change = FileChange {
        file: file.clone(),
        status,
        tags: Vec::new(),
        grammar: None,
    };
    let shaped = plugins::ready(present(None, diff, async |mut sides| {
        prepare_for_shape(&mut sides, &highlights.lhs, &highlights.rhs);
        plugins::run_context(&change, sides, context_lines)
    }))??;
    Ok(serde_json::to_string(&Event::File {
        file,
        outcome: Outcome::Diff { diff: shaped },
    })?)
}

#[derive(Serialize)]
struct FoldQuerySpec<'a> {
    name: &'a str,
    text: &'a str,
}

#[derive(Serialize)]
struct SubLanguageQuerySpec<'a> {
    query: &'a str,
    language: String,
    grammar: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LanguageQuerySpec<'a> {
    language: String,
    grammar: &'static str,
    highlight_query: &'a str,
    fold_queries: Vec<FoldQuerySpec<'a>>,
    sub_languages: Vec<SubLanguageQuerySpec<'a>>,
}

#[wasm_bindgen]
impl Differ {
    /// A differ for `config`, the text of a `config.toml`, or the bundled
    /// defaults when it is absent. `overrides` is JSON merged over it, table
    /// by table.
    #[wasm_bindgen(constructor)]
    pub fn new(config: Option<String>, overrides: Option<String>) -> Result<Differ, JsError> {
        console_error_panic_hook::set_once();
        merged(config.as_deref(), overrides.as_deref())
            .and_then(|config| Self::from_config(config.as_deref()))
            .map_err(js_error)
    }

    /// The configuration's JSON Schema, with every setting's description
    /// and default.
    pub fn schema() -> String {
        Config::schema().to_string()
    }

    /// What the configuration asked for that the browser does not run, as
    /// a JSON array of messages.
    pub fn notices(&self) -> String {
        serde_json::to_string(&self.notices).expect("strings serialize")
    }

    /// Classify many files before their sources are fetched. `requests` is a
    /// JSON array of [`Differ::diff`] requests without text. Returns a JSON
    /// array in the same order of `{"entry", "hidden"?}`, or `{"error"}` for
    /// a file the classifier failed on. Content rules need the text, so a
    /// file's diff may tag it further.
    pub fn preview(&self, requests: &str) -> Result<String, JsError> {
        self.preview_json(requests).map_err(js_error)
    }

    /// Identify a file's language and return the raw `.scm` highlight, fold,
    /// and sub-language queries so `web-tree-sitter` in JS can parse it without
    /// duplicating language detection or query files. Returns `"null"` for
    /// unsupported languages.
    #[wasm_bindgen(js_name = languageSpec)]
    pub fn language_spec(&self, path: &str, sample: &str) -> Result<String, JsError> {
        self.language_spec_json(path, sample).map_err(js_error)
    }

    /// Diff one changed file. `request` is JSON:
    /// `{"status": "modified", "lhs": {"path", "oid", "mode", "text"}, "rhs": {...}}`,
    /// with `lhs` absent for an added file and `rhs` for a deleted one, an
    /// optional `"syntax": true` for highlight captures, and an optional
    /// `"summarize": true` to run the summarizer, which blocks on the page's
    /// requests to the model. Returns JSON
    /// `{"entry", "hidden"?, "event"}`: the file classified with its text,
    /// and its `file` record.
    pub fn diff(&self, request: &str) -> Result<String, JsError> {
        self.diff_json(request).map_err(js_error)
    }
}

impl Differ {
    /// Construct a `Differ` with the bundled defaults, callable in native Rust tests.
    pub fn from_default_config() -> anyhow::Result<Self> {
        Self::from_config(None)
    }

    /// Plain-Rust counterpart of [`Differ::language_spec`].
    pub fn language_spec_json(&self, path: &str, sample: &str) -> anyhow::Result<String> {
        let Some(language) = guess(Path::new(path), sample, &[]) else {
            return Ok("null".to_owned());
        };
        let spec = tree_sitter_parser::from_language(language);
        let fold_queries = self
            .params
            .language_query_sources(language)
            .iter()
            .map(|source| FoldQuerySpec {
                name: &source.name,
                text: &source.text,
            })
            .collect();
        let sub_languages = spec
            .sub_languages
            .iter()
            .map(|sub| SubLanguageQuerySpec {
                query: sub.query,
                language: format!("{:?}", sub.parse_as).to_lowercase(),
                grammar: grammar_symbol(sub.parse_as),
            })
            .collect();
        let payload = LanguageQuerySpec {
            language: format!("{language:?}").to_lowercase(),
            grammar: grammar_symbol(language),
            highlight_query: &spec.highlight_query,
            fold_queries,
            sub_languages,
        };
        Ok(serde_json::to_string(&payload)?)
    }

    /// Plain-Rust counterpart of [`Differ::diff`], callable in native Rust tests.
    pub fn diff_json_str(&self, request: &str) -> anyhow::Result<String> {
        self.diff_json(request)
    }

    fn from_config(config: Option<&str>) -> anyhow::Result<Self> {
        let config = match config {
            Some(text) => Config::from_toml_in(text, Path::new(""))?,
            None => Config::default(),
        };
        let mut notices = Vec::new();
        let classifier = plugins::Classifier::from_config(&config.plugins, &mut notices)?;
        let pipeline = plugins::Pipeline::from_config(&config.plugins, &mut notices)?;
        let params = config.compile()?;
        Ok(Differ {
            options: config.diff.options(false),
            params,
            classifier,
            pipeline,
            notices,
        })
    }

    fn preview_json(&self, requests: &str) -> anyhow::Result<String> {
        let requests: Vec<Request> = serde_json::from_str(requests)?;
        let previews: Vec<Preview> = requests
            .iter()
            .map(|request| match self.classify(request, BTreeMap::new()) {
                Ok(classified) => Preview::Ready(classified),
                Err(error) => Preview::Failed {
                    error: format!("{error:#}"),
                },
            })
            .collect();
        Ok(serde_json::to_string(&previews)?)
    }

    fn diff_json(&self, request: &str) -> anyhow::Result<String> {
        fn text(side: &Option<Side>) -> &str {
            side.as_ref()
                .and_then(|side| side.text.as_deref())
                .unwrap_or("")
        }
        let mut request: Request = serde_json::from_str(request)?;
        for side in [&mut request.lhs, &mut request.rhs].into_iter().flatten() {
            if let Some(parsed) = &mut side.parsed {
                utf16::to_utf8(parsed, side.text.as_deref().unwrap_or(""), &side.path)?;
            }
        }
        let blobs = [&request.lhs, &request.rhs]
            .into_iter()
            .flatten()
            .filter(|side| !side.oid.is_empty())
            .filter_map(|side| Some((side.oid.clone(), side.text.clone()?.into_bytes())))
            .collect();
        let classified = self.classify(&request, blobs)?;
        let outcome = match self.shaped(
            &classified,
            text(&request.lhs),
            text(&request.rhs),
            request.lhs.as_ref().and_then(|s| s.parsed.as_ref()),
            request.rhs.as_ref().and_then(|s| s.parsed.as_ref()),
            request.syntax,
            request.highlights.as_ref(),
            request.context_lines,
        ) {
            Ok(diff) => Outcome::Diff { diff },
            Err(error) => Outcome::Error {
                error: problem(&error),
            },
        };
        let event = Event::File {
            file: classified.entry.file.clone(),
            outcome,
        };
        Ok(serde_json::to_string(&Response { classified, event })?)
    }

    fn classify(
        &self,
        request: &Request,
        blobs: BTreeMap<String, Vec<u8>>,
    ) -> anyhow::Result<Classified> {
        let mut entry = entry(request)?;
        let hidden = match &self.classifier {
            Some(classifier) => {
                let (tags, hidden) = classifier.classify(&entry, blobs)?;
                entry.tags = tags;
                hidden
            }
            None => None,
        };
        Ok(Classified { entry, hidden })
    }

    /// Diff, project and shape one file, as the native diffr's `run.rs` does.
    fn shaped(
        &self,
        classified: &Classified,
        before: &str,
        after: &str,
        before_parsed: Option<&ParsedSide>,
        after_parsed: Option<&ParsedSide>,
        syntax: bool,
        highlights: Option<&Highlights>,
        context_lines: Option<u32>,
    ) -> anyhow::Result<Diff> {
        let entry = &classified.entry;
        let sizes = (before.len() as u64, after.len() as u64);
        // A binary file is a successful, size-only record.
        let result = if before.contains('\0') || after.contains('\0') {
            DiffResult {
                file_format: FileFormat::Binary,
                lhs_src: FileContent::Binary,
                rhs_src: FileContent::Binary,
                lhs_positions: vec![],
                rhs_positions: vec![],
                lhs_folds: vec![],
                rhs_folds: vec![],
                lhs_highlights: vec![],
                rhs_highlights: vec![],
            }
        } else {
            let path = match &entry.file {
                Pairing::Both { rhs, .. } | Pairing::RightOnly { rhs } => &rhs.path,
                Pairing::LeftOnly { lhs } => &lhs.path,
            };
            let options = DiffOptions {
                by_line: if entry.tags.iter().any(|tag| tag == tags::GENERATED) {
                    Some(FallbackCause::Generated)
                } else if classified.hidden.is_some() {
                    Some(FallbackCause::Hidden)
                } else {
                    None
                },
                syntax,
                parse_unchanged: highlights.is_some(),
                ..self.options.clone()
            };
            let external = diffr_core::parse::tree::ExternalParser {
                lhs: before_parsed,
                rhs: after_parsed,
            };
            #[cfg(feature = "native-grammars")]
            let diff_result = if before_parsed.is_some() || after_parsed.is_some() {
                DiffResult::from_sources_with_options(path, before, after, &external, &options)?
            } else {
                DiffResult::from_sources_with_options(
                    path,
                    before,
                    after,
                    &diffr_core::parse::native::NativeParser(&self.params),
                    &options,
                )?
            };
            #[cfg(not(feature = "native-grammars"))]
            let diff_result =
                DiffResult::from_sources_with_options(path, before, after, &external, &options)?;
            diff_result
        };
        let diff = project::diff(
            &result,
            Inputs {
                file: &entry.file,
                sizes,
            },
        );
        plugins::ready(present(
            classified.hidden.as_deref(),
            diff,
            async |mut sides| {
                if let Some(highlights) = highlights {
                    prepare_for_shape(&mut sides, &highlights.lhs, &highlights.rhs);
                }
                match context_lines {
                    Some(lines) => plugins::run_context(entry, sides, lines),
                    None => self.pipeline.run(entry, sides),
                }
            },
        ))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diffr_core::parse::native::external_side;
    use serde_json::{json, Value};

    fn differ(config: Option<&str>) -> Differ {
        Differ::from_config(config).expect("the config loads")
    }

    /// Moves a native tree's UTF-8 positions into the UTF-16 code units
    /// web-tree-sitter counts in.
    fn as_web_tree_sitter(parsed: &mut Value, text: &str) {
        let utf16 = |byte: u64| text[..byte as usize].encode_utf16().count() as u64;
        let mut place = |item: &mut Value| {
            for (at, col) in [("start_byte", "start_col"), ("end_byte", "end_col")] {
                let byte = item[at].as_u64().unwrap();
                if let Some(column) = item.get(col).and_then(Value::as_u64) {
                    item[col] = json!(utf16(byte) - utf16(byte - column));
                }
                item[at] = json!(utf16(byte));
            }
        };
        parsed["tree"]["nodes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .for_each(&mut place);
        parsed["highlights"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .for_each(&mut place);
        for found in parsed["fold_matches"].as_array_mut().unwrap() {
            found["captures"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .for_each(&mut place);
        }
    }

    /// Diffs `request` with the trees web-tree-sitter would send for its sides.
    fn diff(differ: &Differ, mut request: Value) -> Value {
        for side in ["lhs", "rhs"] {
            let Some(side) = request.get_mut(side) else {
                continue;
            };
            let path = side["path"].as_str().unwrap().to_owned();
            let text = side["text"].as_str().unwrap().to_owned();
            if let Some(language) = guess(Path::new(&path), &text, &[]) {
                let tree = external_side(&differ.params, language, &text).unwrap();
                let mut parsed = serde_json::to_value(tree).unwrap();
                as_web_tree_sitter(&mut parsed, &text);
                side["parsed"] = parsed;
            }
        }
        serde_json::from_str(
            &differ
                .diff_json(&request.to_string())
                .expect("the file diffs"),
        )
        .unwrap()
    }

    #[test]
    fn a_modified_file_gets_a_shaped_record() {
        let before = "export function f(a: number) {\n  const x = a + 1;\n  return x * 2;\n}\n";
        let after =
            "export function f(a: number, b: number) {\n  const x = a + b;\n  return x * 2;\n}\n";
        let response = diff(
            &differ(None),
            json!({
                "status": "modified",
                "lhs": {"path": "src/a.ts", "text": before},
                "rhs": {"path": "src/a.ts", "text": after},
                "syntax": true,
            }),
        );
        assert_eq!(response["entry"]["status"], "modified");
        let event = &response["event"];
        assert_eq!(event["type"], "file");
        assert_eq!(event["diff"]["type"], "text", "{event}");
        assert!(!event["diff"]["rhs"]["syntax"]
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(event["diff"]["stats"]["textual"]["added"], 2);
    }

    #[test]
    fn a_position_past_the_text_is_an_error_and_the_differ_still_works() {
        let differ = differ(None);
        for text in ["const a = 1;\n", "const a = \"→\";\n"] {
            let language = guess(Path::new("src/a.ts"), text, &[]).unwrap();
            let mut parsed =
                serde_json::to_value(external_side(&differ.params, language, text).unwrap())
                    .unwrap();
            as_web_tree_sitter(&mut parsed, text);
            let past = text.encode_utf16().count() + 1;
            parsed["tree"]["nodes"][0]["end_byte"] = json!(past);
            let request = json!({
                "status": "added",
                "rhs": {"path": "src/a.ts", "text": text, "parsed": parsed},
            });
            let error = differ.diff_json(&request.to_string()).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("position {past} is past the end of src/a.ts")),
                "{error}"
            );
        }
        let response = diff(
            &differ,
            json!({
                "status": "modified",
                "lhs": {"path": "src/a.ts", "text": "const a = \"→\";\n"},
                "rhs": {"path": "src/a.ts", "text": "const a = \"←\";\n"},
            }),
        );
        assert_eq!(response["event"]["diff"]["type"], "text", "{response}");
    }

    #[test]
    fn a_parsed_language_without_its_trees_is_an_error() {
        let request = json!({
            "status": "modified",
            "lhs": {"path": "src/a.ts", "text": "const a = 1;\n"},
            "rhs": {"path": "src/a.ts", "text": "const a = 2;\n"},
        });
        let response: Value =
            serde_json::from_str(&differ(None).diff_json(&request.to_string()).unwrap()).unwrap();
        assert_eq!(response["event"]["error"]["code"], "unparsed", "{response}");
    }

    #[test]
    fn the_context_plugin_folds_unchanged_stretches() {
        let mut before = String::new();
        for line in 0..40 {
            before.push_str(&format!("const v{line} = {line};\n"));
        }
        let after = before.replace("const v20 = 20;", "const v20 = 21;");
        let response = diff(
            &differ(None),
            json!({
                "status": "modified",
                "lhs": {"path": "src/a.ts", "text": before},
                "rhs": {"path": "src/a.ts", "text": after},
            }),
        );
        let text = response["event"]["diff"]["rhs"].to_string();
        assert!(text.contains("\"collapsed\":true"), "{text}");
    }

    #[test]
    fn utf16_positions_fold_and_highlight_on_their_utf8_bytes() {
        let mut before = String::from(
            "// 😀 → arrow\nexport function edgeId(from: N, to: N, element: E) {\n  const id = element.id || `${from.id}→${to.id}`;\n",
        );
        for line in 0..20 {
            before.push_str(&format!("  const v{line} = \"é{line}\";\n"));
        }
        before.push_str("  return id;\n}\n");
        let after = before.replace("return id;", "return id.trim();");
        let response = diff(
            &differ(None),
            json!({
                "status": "modified",
                "lhs": {"path": "src/a.ts", "text": before},
                "rhs": {"path": "src/a.ts", "text": after},
                "syntax": true,
            }),
        );
        let rhs = &response["event"]["diff"]["rhs"];
        let span = |line: u64, capture: &str| {
            rhs["syntax"]
                .as_array()
                .unwrap()
                .iter()
                .find(|span| span["line"] == line && span["capture"] == capture)
                .map(|span| (span["start_column"].clone(), span["end_column"].clone()))
        };
        let comment = "// 😀 → arrow".len();
        assert_eq!(
            span(0, "comment"),
            Some((json!(0), json!(comment))),
            "{rhs}"
        );
        assert_eq!(span(1, "keyword"), Some((json!(0), json!(6))), "{rhs}");
        assert!(rhs.to_string().contains("\"collapsed\":true"), "{rhs}");
    }

    #[test]
    fn a_preview_hides_vendored_and_deleted_files_before_any_source() {
        let previews: Value = serde_json::from_str(
            &differ(None)
                .preview_json(
                    &json!([
                        {"status": "modified", "lhs": {"path": "src/a.ts"}, "rhs": {"path": "src/a.ts"}},
                        {"status": "modified", "lhs": {"path": "vendor/lib.js"}, "rhs": {"path": "vendor/lib.js"}},
                        {"status": "deleted", "lhs": {"path": "src/old.ts"}},
                    ])
                    .to_string(),
                )
                .expect("the files preview"),
        )
        .unwrap();
        let hidden: Vec<bool> = previews
            .as_array()
            .unwrap()
            .iter()
            .map(|preview| preview["hidden"].is_string())
            .collect();
        assert_eq!(hidden, [false, true, true], "{previews}");
        assert!(previews[1]["entry"]["tags"]
            .as_array()
            .unwrap()
            .contains(&"vendored".into()));
    }

    #[test]
    fn a_hidden_file_is_collapsed_and_diffed_by_line() {
        let response = diff(
            &differ(None),
            json!({
                "status": "modified",
                "lhs": {"path": "vendor/lib.js", "text": "a();\n"},
                "rhs": {"path": "vendor/lib.js", "text": "b();\n"},
            }),
        );
        assert!(response["hidden"].is_string(), "{response}");
        let diff = &response["event"]["diff"];
        assert_eq!(diff["stats"]["fallback"]["code"], "hidden", "{diff}");
    }

    #[test]
    fn overrides_merge_into_the_config_table_by_table() {
        let config = merged(
            Some("[plugins.shape.bundled.summarize]\nmin_lines = 5\nprovider = \"openai\"\n"),
            Some(r#"{"plugins": {"shape": {"bundled": {"summarize": {"enabled": true, "provider": "anthropic"}}}}}"#),
        )
        .unwrap()
        .unwrap();
        let table: toml::Table = toml::from_str(&config).unwrap();
        let summarize = &table["plugins"]["shape"]["bundled"]["summarize"];
        assert_eq!(summarize["min_lines"].as_integer(), Some(5));
        assert_eq!(summarize["provider"].as_str(), Some("anthropic"));
        assert_eq!(summarize["enabled"].as_bool(), Some(true));
    }

    #[test]
    fn a_plugin_from_disk_is_a_config_error() {
        let error = Differ::from_config(Some("[plugins.shape.mine]\npath = \"plugins/mine\"\n"));
        assert!(error.is_err());
    }

    /// Visible (non-collapsed) 0-based line numbers on one side of a file record.
    fn visible_lines(region: &Value) -> Vec<u32> {
        if region["visibility"]["collapsed"].as_bool() == Some(true) {
            return Vec::new();
        }
        if region["kind"] == "leaf" {
            let start = region["start"]["line"].as_u64().unwrap() as u32;
            let end_line = region["end"]["line"].as_u64().unwrap() as u32;
            let end_col = region["end"]["column"].as_u64().unwrap() as u32;
            let end = if end_col == 0 { end_line } else { end_line + 1 };
            return (start..end).collect();
        }
        region["children"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(visible_lines)
            .collect()
    }

    /// Highlighted 0-based line numbers reported in leaf `highlighted` spans.
    fn highlighted_lines(region: &Value) -> Vec<u32> {
        if region["kind"] == "leaf" {
            return region["highlighted"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|span| span["line"].as_u64().map(|l| l as u32))
                .collect();
        }
        region["children"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(highlighted_lines)
            .collect()
    }

    #[test]
    fn shape_without_highlights_reproduces_default_folds() {
        let mut before = String::from("export function keep() {\n");
        for i in 0..25 {
            before.push_str(&format!("  const a{i} = {i};\n"));
        }
        before.push_str("}\n");
        let after = before.replace("const a12 = 12;", "const a12 = 999;");
        let response = diff(
            &differ(None),
            json!({
                "status": "modified",
                "lhs": {"path": "src/a.ts", "text": before},
                "rhs": {"path": "src/a.ts", "text": after},
            }),
        );
        let original_event = &response["event"];
        let original_visible = visible_lines(&original_event["diff"]["rhs"]["root"]);

        let reshaped: Value = serde_json::from_str(
            &shape_json(&original_event.to_string(), None, None).expect("shape succeeds"),
        )
        .unwrap();
        let reshaped_visible = visible_lines(&reshaped["diff"]["rhs"]["root"]);
        assert_eq!(reshaped_visible, original_visible);
        assert!(highlighted_lines(&reshaped["diff"]["rhs"]["root"]).is_empty());
    }

    #[test]
    fn shape_keeps_both_changes_and_highlighted_unchanged_region_with_framing() {
        // Function `first` is unchanged (lines 0..16); function `second` has a change (lines 17..33).
        let mut before = String::from("export function first() {\n");
        for i in 0..14 {
            before.push_str(&format!("  const f{i} = {i};\n"));
        }
        before.push_str("}\n\nexport function second() {\n");
        for i in 0..14 {
            before.push_str(&format!("  const s{i} = {i};\n"));
        }
        before.push_str("}\n");
        let after = before.replace("const s7 = 7;", "const s7 = 700;");

        let response = diff(
            &differ(None),
            json!({
                "status": "modified",
                "lhs": {"path": "src/a.ts", "text": before},
                "rhs": {"path": "src/a.ts", "text": after},
            }),
        );
        let event = &response["event"];
        let before_visible = visible_lines(&event["diff"]["rhs"]["root"]);
        // Initially `first`'s body (including line 8: `const f7 = 7;`) is folded away.
        assert!(
            !before_visible.contains(&8),
            "expected line 8 folded: {before_visible:?}"
        );

        // Highlight line 8 (`const f7 = 7;`) inside unchanged function `first`.
        let reshaped: Value = serde_json::from_str(
            &shape_json(
                &event.to_string(),
                Some(r#"{"lhs": [[8, 9]], "rhs": [[8, 9]]}"#),
                Some(r#"{"contextLines": 1}"#),
            )
            .expect("shape succeeds"),
        )
        .unwrap();
        let rhs_root = &reshaped["diff"]["rhs"]["root"];
        let after_visible = visible_lines(rhs_root);
        // `first` header (0), highlighted line (8) + context (7, 9), closer (15) are all visible.
        for line in [0, 7, 8, 9, 15] {
            assert!(
                after_visible.contains(&line),
                "expected line {line} visible, got {after_visible:?}"
            );
        }
        // The real change in `second` (header 17, changed line 25, closer 32) stays visible too.
        for line in [17, 25, 32] {
            assert!(
                after_visible.contains(&line),
                "expected real change line {line} to remain visible, got {after_visible:?}"
            );
        }
        // Highlighted span is preserved on the output leaves after cut().
        assert_eq!(highlighted_lines(rhs_root), vec![8]);
    }

    #[test]
    fn diff_on_unchanged_file_with_highlights_frames_only_highlighted_scope() {
        let mut src = String::from("export function alpha() {\n");
        for i in 0..14 {
            src.push_str(&format!("  const a{i} = {i};\n"));
        }
        src.push_str("}\n\nexport function beta() {\n");
        for i in 0..14 {
            src.push_str(&format!("  const b{i} = {i};\n"));
        }
        src.push_str("}\n");

        let response = diff(
            &differ(None),
            json!({
                "status": "modified",
                "lhs": {"path": "src/a.ts", "text": src},
                "rhs": {"path": "src/a.ts", "text": src},
                "highlights": {"lhs": [[25, 26]], "rhs": [[25, 26]]},
                "contextLines": 0,
            }),
        );
        let rhs_root = &response["event"]["diff"]["rhs"]["root"];
        let visible = visible_lines(rhs_root);
        // `beta` header (17), highlighted line (25), and closer (32) are visible; `alpha` body is folded.
        for line in [17, 25, 32] {
            assert!(
                visible.contains(&line),
                "expected line {line} visible, got {visible:?}"
            );
        }
        assert!(
            !visible.contains(&8),
            "unchanged alpha body should stay folded: {visible:?}"
        );
        assert_eq!(highlighted_lines(rhs_root), vec![25]);
    }

    #[test]
    fn shape_frames_highlighted_range_inside_pg_table_with_braces() {
        let mut src =
            String::from("export const boardComment = pgTable(\n  \"board_comment\",\n  {\n");
        for i in 0..20 {
            src.push_str(&format!("    col{i}: text(\"col_{i}\"),\n"));
        }
        src.push_str("  },\n  (table) => [index(\"idx\").on(table.col0)],\n);\n");

        // Highlight `col18` (line 21, 0-based) inside an unchanged pgTable call.
        let response = diff(
            &differ(None),
            json!({
                "status": "modified",
                "lhs": {"path": "packages/db/src/schema.ts", "text": src},
                "rhs": {"path": "packages/db/src/schema.ts", "text": src},
                "highlights": {"lhs": [[21, 22]], "rhs": [[21, 22]]},
                "contextLines": 0,
            }),
        );
        let rhs_root = &response["event"]["diff"]["rhs"]["root"];
        let visible = visible_lines(rhs_root);
        // Keeps `pgTable(` (0), `"board_comment",` (1), `{` (2), highlighted col18 (21),
        // `},` (23), `(table) => ...` (24), and `);` (25); folds col0..col17.
        for line in [0, 1, 2, 21, 23, 24, 25] {
            assert!(
                visible.contains(&line),
                "expected line {line} visible, got {visible:?}"
            );
        }
        assert!(
            !visible.contains(&10),
            "expected middle columns folded: {visible:?}"
        );
        assert_eq!(highlighted_lines(rhs_root), vec![21]);
    }
}
