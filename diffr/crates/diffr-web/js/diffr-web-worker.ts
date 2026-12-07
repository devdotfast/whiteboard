// Worker-side entrypoint for diffr-web: runs WASM diffing, shaping, and
// web-tree-sitter parsing off the browser's main thread.
import { type DiffRequest, DiffrWeb } from "./diffr-web.ts";

export type WorkerRequest =
  | Readonly<{
      id: number;
      type: "init";
      assetBaseUrl: string;
      assetOverrides?: Readonly<Record<string, string>>;
    }>
  | Readonly<{ id: number; type: "load" }>
  | Readonly<{ id: number; type: "fetchGrammars"; grammars: readonly string[] }>
  | Readonly<{
      id: number;
      type: "shape";
      record: string;
      highlights?: string;
      options?: string;
    }>
  | Readonly<{ id: number; type: "diff"; request: DiffRequest }>;

export type WorkerResponse =
  | Readonly<{ id: number; ok: true; result?: string }>
  | Readonly<{ id: number; ok: false; error: string }>;

interface WorkerScopeLike {
  postMessage(message: WorkerResponse): void;
  addEventListener(
    type: "message",
    listener: (event: { data: WorkerRequest }) => void,
  ): void;
}

function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}

/**
 * Attaches the diffr-web RPC handler to a Web Worker global scope.
 * Called automatically when this module is loaded as a dedicated Worker.
 */
export function attachDiffrWebWorker(scope: WorkerScopeLike): void {
  let instance: DiffrWeb | undefined;

  const engine = (): DiffrWeb => {
    if (!instance)
      throw new Error("diffr-web worker is not initialized: send init first");
    return instance;
  };

  scope.addEventListener("message", (event) => {
    const msg = event.data;
    void handle(msg).then(
      (result) => {
        scope.postMessage(
          result === undefined
            ? { id: msg.id, ok: true }
            : { id: msg.id, ok: true, result },
        );
      },
      (error: unknown) => {
        scope.postMessage({
          id: msg.id,
          ok: false,
          error: errorMessage(error),
        });
      },
    );
  });

  async function handle(msg: WorkerRequest): Promise<string | undefined> {
    switch (msg.type) {
      case "init": {
        const base = msg.assetBaseUrl.replace(/\/+$/, "");
        const overrides = msg.assetOverrides ?? {};
        instance = new DiffrWeb(async (name) => {
          const override = overrides[name];
          if (override !== undefined) return override;
          return `${base}/${name}`;
        });
        return undefined;
      }
      case "load": {
        await engine().load();
        return undefined;
      }
      case "fetchGrammars": {
        await engine().fetchGrammars(msg.grammars);
        return undefined;
      }
      case "shape": {
        const diffr = engine();
        await diffr.load();
        return diffr.shape(msg.record, msg.highlights, msg.options);
      }
      case "diff": {
        const diffr = engine();
        await diffr.load();
        const file = msg.request.rhs ?? msg.request.lhs;
        if (file) {
          const sample = msg.request.rhs?.text || msg.request.lhs?.text || "";
          await diffr.loadGrammar(file.path, sample);
        }
        return diffr.diff(msg.request);
      }
    }
  }
}

// Auto-attach when executed as a DedicatedWorker entrypoint.
const maybeScope = globalThis as unknown as Partial<WorkerScopeLike> & {
  document?: unknown;
};
if (
  typeof maybeScope.postMessage === "function" &&
  typeof maybeScope.addEventListener === "function" &&
  maybeScope.document === undefined
) {
  attachDiffrWebWorker(maybeScope as WorkerScopeLike);
}
