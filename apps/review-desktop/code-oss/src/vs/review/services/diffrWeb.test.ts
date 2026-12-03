/*---------------------------------------------------------------------------------------------
 *  Copyright (c) dev.fast. All rights reserved.
 *  Licensed under the MIT License. See LICENSE in the repository root for license information.
 *--------------------------------------------------------------------------------------------*/

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { after, before, describe, it } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { structuralContextGaps, type StructuralTextDiff } from "../common/reviewStructuralDiff.js";
import {
	collapsedFoldStates,
	setDiffrWebModule,
	shapeTextDiff,
	shapeUnchangedFile,
	type DiffrWebModule,
} from "./diffrWeb.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const diffrWebDir = path.resolve(here, "../../../../../../../diffr/target/diffr-web");
const jsPath = path.join(diffrWebDir, "diffr_web.js");
const wasmPath = path.join(diffrWebDir, "diffr_web_bg.wasm");
const hasWasm = fs.existsSync(jsPath) && fs.existsSync(wasmPath);

function visibleLines(lineCount: number, gaps: ReturnType<typeof structuralContextGaps>): number[] {
	const hidden = new Set<number>();
	for (const gap of gaps) {
		if (gap.collapsed === false) continue;
		for (let line = gap.modifiedStart; line < gap.modifiedStart + gap.modifiedCount; line++) {
			hidden.add(line);
		}
	}
	const visible: number[] = [];
	for (let line = 1; line <= lineCount; line++) {
		if (!hidden.has(line)) visible.push(line);
	}
	return visible;
}

describe("diffrWeb e2e", { skip: !hasWasm && "diffr/target/diffr-web not built" }, () => {
	let mod: DiffrWebModule;

	before(async () => {
		const loaded = await import(pathToFileURL(jsPath).href) as {
			default: (input?: unknown) => Promise<unknown>;
			Differ: DiffrWebModule["Differ"];
			shape: DiffrWebModule["shape"];
		};
		await loaded.default({ module_or_path: fs.readFileSync(wasmPath) });
		mod = { Differ: loaded.Differ, shape: loaded.shape };
		setDiffrWebModule(mod);
	});

	after(() => {
		setDiffrWebModule(undefined);
	});

	it("re-shapes an already-diffed file to frame a highlighted unchanged region alongside real changes", async () => {
		const beforeText = [
			"export function first() {",
			...Array.from({ length: 14 }, (_, i) => `  const f${i} = ${i};`),
			"}",
			"",
			"export function second() {",
			...Array.from({ length: 14 }, (_, i) => `  const s${i} = ${i};`),
			"}",
			"",
		].join("\n");
		const afterText = beforeText.replace("const s7 = 7;", "const s7 = 700;");
		const differ = new mod.Differ();
		const diffed = JSON.parse(
			differ.diff(
				JSON.stringify({
					status: "modified",
					lhs: { path: "src/a.ts", text: beforeText },
					rhs: { path: "src/a.ts", text: afterText },
				}),
			),
		) as { event: { diff: StructuralTextDiff } };

		// Highlight line 9 (`const f7 = 7;`, 1-based) inside unchanged `first()`.
		const shaped = await shapeTextDiff(
			"src/a.ts",
			"src/a.ts",
			diffed.event.diff,
			[{ file: "src/a.ts", side: "head", fromLine: 9, toLine: 9 }],
			1,
		);
		assert.ok(shaped, "expected shaped diff");
		const collapsed = collapsedFoldStates(shaped);
		const gaps = structuralContextGaps(shaped, (id) => collapsed.has(id));
		const visible = visibleLines(33, gaps);
		// `first` header (1), context + highlight (8, 9, 10), closer (16) AND `second`'s real change (18, 26, 33) stay open.
		for (const line of [1, 8, 9, 10, 16, 18, 26, 33]) {
			assert.ok(visible.includes(line), `expected line ${line} visible, got ${JSON.stringify(visible)}`);
		}
		// Unrelated unchanged lines inside `first` (e.g. line 4) and `second` (e.g. line 21) are folded.
		assert.ok(!visible.includes(4), `expected line 4 folded, got ${JSON.stringify(visible)}`);
		assert.ok(!visible.includes(21), `expected line 21 folded, got ${JSON.stringify(visible)}`);
	});

	it("parses and frames a highlighted range inside an unchanged linked-code file", async () => {
		const src = [
			"export function alpha() {",
			...Array.from({ length: 14 }, (_, i) => `  const a${i} = ${i};`),
			"}",
			"",
			"export function beta() {",
			...Array.from({ length: 14 }, (_, i) => `  const b${i} = ${i};`),
			"}",
			"",
		].join("\n");

		// Highlight line 26 (`const b7 = 7;`, 1-based) inside `beta()`.
		const shaped = await shapeUnchangedFile(
			"src/unchanged.ts",
			src,
			[{ file: "src/unchanged.ts", side: "head", fromLine: 26, toLine: 26 }],
			1,
		);
		assert.ok(shaped, "expected shaped unchanged file");
		const collapsed = collapsedFoldStates(shaped);
		const gaps = structuralContextGaps(shaped, (id) => collapsed.has(id));
		const visible = visibleLines(33, gaps);
		// `beta` header (18), context + highlight (25, 26, 27), closer (33) are visible; `alpha` body (9) is folded.
		for (const line of [18, 25, 26, 27, 33]) {
			assert.ok(visible.includes(line), `expected line ${line} visible, got ${JSON.stringify(visible)}`);
		}
		assert.ok(!visible.includes(9), `expected alpha body folded, got ${JSON.stringify(visible)}`);
	});
});
