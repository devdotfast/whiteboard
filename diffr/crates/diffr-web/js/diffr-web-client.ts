// Main-thread async client for diffr-web running inside a Web Worker.
// Keeps web-tree-sitter parsing and diffr WASM shaping off the UI thread.
import type { DiffRequest } from "./diffr-web.ts";
import type { WorkerRequest, WorkerResponse } from "./diffr-web-worker.ts";

export interface WorkerLike {
  postMessage(message: WorkerRequest): void;
  addEventListener(
    type: "message",
    listener: (event: { data: WorkerResponse }) => void,
  ): void;
  addEventListener(
    type: "error",
    listener: (event: { message?: string; error?: unknown }) => void,
  ): void;
  terminate(): void;
}

export interface DiffrWebWorkerClientOptions {
  /** Bundler-specific factory that spawns `diffr-web-worker.ts` as a module Worker. */
  workerFactory: () => WorkerLike;
  /** Base URL for `diffr_web_bg.wasm` and `grammars/<name>.wasm`. */
  assetBaseUrl: string;
  /** Optional exact URL overrides by asset name (e.g. `web-tree-sitter.wasm`). */
  assetOverrides?: Readonly<Record<string, string>>;
}

interface Pending {
  resolve: (value: string | undefined) => void;
  reject: (error: Error) => void;
}

export class DiffrWebWorkerClient {
  readonly #worker: WorkerLike;
  readonly #pending = new Map<number, Pending>();
  readonly #init: Promise<void>;
  #nextId = 1;
  #load: Promise<void> | undefined;
  #terminated = false;

  constructor(options: DiffrWebWorkerClientOptions) {
    this.#worker = options.workerFactory();
    this.#worker.addEventListener("message", (event) => {
      const msg = event.data;
      const entry = this.#pending.get(msg.id);
      if (!entry) return;
      this.#pending.delete(msg.id);
      if (msg.ok) entry.resolve(msg.result);
      else entry.reject(new Error(msg.error));
    });
    this.#worker.addEventListener("error", (event) => {
      const error = new Error(event.message || "diffr-web worker crashed");
      this.#failAll(error);
    });
    this.#init = this.#call({
      type: "init",
      assetBaseUrl: options.assetBaseUrl,
      assetOverrides: options.assetOverrides,
    }).then(() => undefined);
  }

  /** Loads diffr-web's WASM and web-tree-sitter inside the worker, once. */
  load(): Promise<void> {
    this.#load ??= this.#init.then(() =>
      this.#call({ type: "load" }).then(() => undefined),
    );
    return this.#load;
  }

  /** Prefetches grammar WASM files inside the worker. */
  async fetchGrammars(grammars: Iterable<string>): Promise<void> {
    await this.#init;
    await this.#call({ type: "fetchGrammars", grammars: [...grammars] });
  }

  /** Shapes one diffr file record with `highlights` off the main thread. */
  async shape(
    record: string,
    highlights?: string,
    options?: string,
  ): Promise<string> {
    await this.load();
    const result = await this.#call({
      type: "shape",
      record,
      highlights,
      options,
    });
    if (result === undefined)
      throw new Error("diffr-web worker returned no shaped diff");
    return result;
  }

  /** Diffs one file (auto-loading its tree-sitter grammar) off the main thread. */
  async diff(request: DiffRequest): Promise<string> {
    await this.load();
    const result = await this.#call({ type: "diff", request });
    if (result === undefined)
      throw new Error("diffr-web worker returned no diff");
    return result;
  }

  terminate(): void {
    if (this.#terminated) return;
    this.#terminated = true;
    this.#worker.terminate();
    this.#failAll(new Error("diffr-web worker terminated"));
  }

  #call(
    payload:
      | {
          type: "init";
          assetBaseUrl: string;
          assetOverrides?: Readonly<Record<string, string>>;
        }
      | { type: "load" }
      | { type: "fetchGrammars"; grammars: readonly string[] }
      | {
          type: "shape";
          record: string;
          highlights?: string;
          options?: string;
        }
      | { type: "diff"; request: DiffRequest },
  ): Promise<string | undefined> {
    if (this.#terminated)
      return Promise.reject(new Error("diffr-web worker terminated"));
    const id = this.#nextId++;
    return new Promise((resolve, reject) => {
      this.#pending.set(id, { resolve, reject });
      this.#worker.postMessage({ id, ...payload });
    });
  }

  #failAll(error: Error): void {
    for (const entry of this.#pending.values()) entry.reject(error);
    this.#pending.clear();
  }
}
