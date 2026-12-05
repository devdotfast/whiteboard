// diffr in a page: diffr-web's WASM and the web-tree-sitter grammars it
// parses with. A client says where the files are; diffr-web loads them,
// parses, and diffs. `xtask build-web` puts this file beside the bindings.
import {
  Language,
  type Node,
  Parser,
  Query,
  type Tree,
} from "web-tree-sitter";

import init, { Differ, shape as shapeRecord } from "./diffr_web.js";

/**
 * Gives a file diffr-web loads, by its name: `diffr_web_bg.wasm`,
 * `web-tree-sitter.wasm` or `grammars/<grammar>.wasm`. A page gives its URL;
 * a test, which cannot fetch, gives its bytes.
 */
export type ReadFile = (name: string) => Promise<string | Uint8Array>;

/** One side of a changed file. */
export interface Side {
  path: string;
  oid?: string;
  mode?: string;
  text: string;
}

/** 0-based half-open line ranges to highlight on each side of a file. */
export interface Highlights {
  lhs: Array<[number, number]>;
  rhs: Array<[number, number]>;
}

/** What `diff` takes: diffr-web's request, without syntax trees. */
export interface DiffRequest {
  status:
    | "added"
    | "deleted"
    | "modified"
    | "renamed"
    | "copied"
    | "type_changed";
  lhs?: Side;
  rhs?: Side;
  syntax?: boolean;
  highlights?: Highlights;
  contextLines?: number;
}

/** Where a file's grammar stands: `none` when diffr reads its language as plain text. */
export type GrammarState = "none" | "loading" | "ready" | "failed";

interface LanguageSpec {
  grammar: string;
  highlightQuery: string;
  foldQueries: Array<{ name: string; text: string }>;
}

interface LoadedGrammar {
  language: Language;
  highlights: Query;
  folds: Array<{ name: string; query: Query }>;
}

type GrammarLoad =
  | Readonly<{ kind: "loading"; done: Promise<LoadedGrammar> }>
  | Readonly<{ kind: "ready"; grammar: LoadedGrammar }>
  | Readonly<{ kind: "failed"; error: unknown }>;

/** A file's bytes: `Language.load` cannot take a URL in a page whose
 * `process` has no `versions`, as it reads `process.versions.node`. */
async function bytesOf(file: string | Uint8Array): Promise<Uint8Array> {
  if (typeof file !== "string") return file;
  const response = await fetch(file);
  if (!response.ok)
    throw new Error(`diffr-web could not fetch ${file}: ${response.status}`);
  return new Uint8Array(await response.arrayBuffer());
}

export class DiffrWeb {
  readonly #read: ReadFile;
  #loading: Promise<void> | undefined;
  #differ: Differ | undefined;
  readonly #files = new Map<string, Promise<Uint8Array>>();
  readonly #grammars = new Map<string, GrammarLoad>();
  readonly #settled = new Set<() => void>();

  constructor(read: ReadFile) {
    this.#read = read;
  }

  /** Loads diffr-web's WASM and web-tree-sitter, once. */
  load(): Promise<void> {
    this.#loading ??= (async () => {
      const [engine, runtime] = await Promise.all([
        this.#read("diffr_web_bg.wasm"),
        this.#read("web-tree-sitter.wasm"),
      ]);
      await Promise.all([
        init({ module_or_path: engine }),
        Parser.init(
          typeof runtime === "string"
            ? { locateFile: () => runtime }
            : { wasmBinary: runtime },
        ),
      ]);
      this.#differ = new Differ();
    })();
    return this.#loading;
  }

  /**
   * Starts fetching the files of `grammars`, such as the ones a diff's start
   * record names, before diffr-web loads. Rejects with the first that fails;
   * that grammar's load fails with the same error.
   */
  async fetchGrammars(grammars: Iterable<string>): Promise<void> {
    await Promise.all([...new Set(grammars)].map((name) => this.#file(name)));
  }

  /** Where the grammar of `path` stands, its language picked from its path and `sample`. */
  grammarOf(path: string, sample = ""): GrammarState {
    const spec = this.#spec(path, sample);
    if (!spec) return "none";
    return this.#grammars.get(spec.grammar)?.kind ?? "loading";
  }

  /** Loads the grammar of `path`, once per grammar: at once when it has none. */
  async loadGrammar(path: string, sample = ""): Promise<void> {
    const spec = this.#spec(path, sample);
    if (spec) await this.#grammar(spec);
  }

  /** Calls `listener` whenever a grammar's load settles. Returns how to stop. */
  onGrammarSettled(listener: () => void): () => void {
    this.#settled.add(listener);
    return () => {
      this.#settled.delete(listener);
    };
  }

  /**
   * Diffs one file and returns diffr-web's response, `{entry, hidden?, event}`.
   * Its language is the one the engine picks: from the head's path (the
   * base's without a head) and the head's text, or the base's text when the
   * head's is empty. Its grammar must be loaded (`loadGrammar`); one that
   * failed throws its error.
   */
  diff(request: DiffRequest): string {
    const file = request.rhs ?? request.lhs;
    if (!file) throw new Error("diffr-web diffs a file with at least one side");
    const sample = request.rhs?.text || request.lhs?.text || "";
    const spec = this.#spec(file.path, sample);
    if (!spec) return this.#engine().diff(JSON.stringify(request));
    const load = this.#grammars.get(spec.grammar);
    if (load?.kind === "failed") throw load.error;
    if (load?.kind !== "ready")
      throw new Error(`${spec.grammar} is not loaded to parse ${file.path}`);
    const parse = (side: Side | undefined) =>
      side && { ...side, parsed: treeOf(side.text, load.grammar) };
    const lhs = parse(request.lhs);
    const rhs =
      request.rhs && request.lhs && request.rhs.text === request.lhs.text
        ? { ...request.rhs, parsed: lhs!.parsed }
        : parse(request.rhs);
    return this.#engine().diff(JSON.stringify({ ...request, lhs, rhs }));
  }

  /** diffr-web's `shape`: one file record shaped again, with `highlights`. */
  shape(record: string, highlights?: string, options?: string): string {
    this.#engine();
    return shapeRecord(record, highlights, options);
  }

  #engine(): Differ {
    if (!this.#differ) throw new Error("diffr-web has not loaded: call load");
    return this.#differ;
  }

  #spec(path: string, sample: string): LanguageSpec | null {
    return JSON.parse(
      this.#engine().languageSpec(path, sample),
    ) as LanguageSpec | null;
  }

  #file(grammar: string): Promise<Uint8Array> {
    let file = this.#files.get(grammar);
    if (!file) {
      file = this.#read(`grammars/${grammar}.wasm`).then(bytesOf);
      this.#files.set(grammar, file);
    }
    return file;
  }

  #grammar(spec: LanguageSpec): Promise<LoadedGrammar> {
    const known = this.#grammars.get(spec.grammar);
    if (known?.kind === "ready") return Promise.resolve(known.grammar);
    if (known?.kind === "failed") return Promise.reject(known.error);
    if (known) return known.done;
    const done = this.#file(spec.grammar).then(async (bytes) => {
      const language = await Language.load(bytes);
      return {
        language,
        highlights: new Query(language, spec.highlightQuery),
        folds: spec.foldQueries.map(({ name, text }) => ({
          name,
          query: new Query(language, text),
        })),
      };
    });
    this.#grammars.set(spec.grammar, { kind: "loading", done });
    done.then(
      (grammar) => {
        this.#grammars.set(spec.grammar, { kind: "ready", grammar });
        for (const listener of this.#settled) listener();
      },
      (error: unknown) => {
        this.#grammars.set(spec.grammar, { kind: "failed", error });
        for (const listener of this.#settled) listener();
      },
    );
    return done;
  }
}

const NO_NODE = 0xffffffff;

/** The tree diffr-web takes for one side: web-tree-sitter's parse, flattened. */
function treeOf(text: string, grammar: LoadedGrammar) {
  const parser = new Parser();
  parser.setLanguage(grammar.language);
  const tree = parser.parse(text);
  if (!tree) {
    parser.delete();
    throw new Error("web-tree-sitter gave no tree: its parse was cancelled");
  }
  const highlights = grammar.highlights
    .matches(tree.rootNode)
    .flatMap((match) =>
      match.captures.map(({ node, name }) => ({
        node_id: node.id,
        start_byte: node.startIndex,
        end_byte: node.endIndex,
        name,
      })),
    );
  const fold_matches = grammar.folds.flatMap(({ name, query }) =>
    query.matches(tree.rootNode).map((match) => {
      const tag = match.setProperties?.tag;
      return {
        tags: typeof tag === "string" ? [tag] : [],
        source_name: name,
        captures: match.captures.map(({ node, name }) => ({
          name,
          node_id: node.id,
          kind: node.type,
          start_byte: node.startIndex,
          end_byte: node.endIndex,
          start_row: node.startPosition.row,
          start_col: node.startPosition.column,
          end_row: node.endPosition.row,
          end_col: node.endPosition.column,
          depth: depthOf(node),
        })),
      };
    }),
  );
  const flat = flatten(tree);
  tree.delete();
  parser.delete();
  return { tree: flat, highlights, fold_matches, subtrees: [] };
}

function flatten(tree: Tree) {
  const nodes: Array<{
    id: number;
    kind: string;
    start_byte: number;
    end_byte: number;
    start_row: number;
    start_col: number;
    end_row: number;
    end_col: number;
    is_error: boolean;
    is_extra: boolean;
    parent: number;
    first_child: number;
    next_sibling: number;
    child_count: number;
  }> = [];
  const cursor = tree.walk();
  const walk = (parent: number): number => {
    const node = cursor.currentNode;
    const index = nodes.length;
    nodes.push({
      id: node.id,
      kind: node.type,
      start_byte: node.startIndex,
      end_byte: node.endIndex,
      start_row: node.startPosition.row,
      start_col: node.startPosition.column,
      end_row: node.endPosition.row,
      end_col: node.endPosition.column,
      is_error: node.isError,
      is_extra: node.isExtra,
      parent,
      first_child: NO_NODE,
      next_sibling: NO_NODE,
      child_count: node.childCount,
    });
    if (!cursor.gotoFirstChild()) return index;
    let previous = -1;
    do {
      const child = walk(index);
      if (previous >= 0) nodes[previous]!.next_sibling = child;
      else nodes[index]!.first_child = child;
      previous = child;
    } while (cursor.gotoNextSibling());
    cursor.gotoParent();
    return index;
  };
  walk(NO_NODE);
  cursor.delete();
  return { nodes };
}

function depthOf(node: Node): number {
  let depth = 0;
  for (let up = node.parent; up; up = up.parent) depth++;
  return depth;
}
