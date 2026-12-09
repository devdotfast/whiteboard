# `@dev.fast/diffr-web`

Browser and Web Worker bindings for `diffr-web`.

The compiled `diffr_web_bg.wasm` engine and tree-sitter grammar `.wasm` files are hosted separately (e.g. on R2 under `https://diffr-web.whiteboard.build/<version>/`) so this npm package stays lightweight.

## Entrypoints

- `@dev.fast/diffr-web`: `DiffrWeb`, `DiffrWebWorkerClient`, `attachDiffrWebWorker`, and TypeScript types.
- `@dev.fast/diffr-web/worker`: dedicated Web Worker entrypoint (e.g. `import("@dev.fast/diffr-web/worker?worker")` in Vite, or `attachDiffrWebWorker` in Node).
- `@dev.fast/diffr-web/bindings`: raw `wasm-bindgen` JS bindings (`init`, `Differ`, `shape`).
