import { copyFile, mkdir, stat } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const appDirectory = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);

const monorepoRoot = path.resolve(appDirectory, "../..");

const sourceDir = path.join(monorepoRoot, "diffr/target/diffr-web");

const targetDir = path.join(appDirectory, "code-oss/out/vs/review/diffr-web");

async function exists(filePath) {
  try {
    await stat(filePath);

    return true;
  } catch {
    return false;
  }
}

export async function copyDiffrWeb() {
  const wasmPath = path.join(sourceDir, "diffr_web_bg.wasm");
  const jsPath = path.join(sourceDir, "diffr_web.js");

  if (!(await exists(wasmPath)) || !(await exists(jsPath))) {
    return false;
  }

  await mkdir(targetDir, { recursive: true });
  await Promise.all([
    copyFile(jsPath, path.join(targetDir, "diffr_web.js")),
    copyFile(wasmPath, path.join(targetDir, "diffr_web_bg.wasm")),
  ]);

  return true;
}

if (
  process.argv[1] &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)
) {
  await copyDiffrWeb();
}
