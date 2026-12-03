/*---------------------------------------------------------------------------------------------
 *  Copyright (c) dev.fast. All rights reserved.
 *  Licensed under the MIT License. See LICENSE in the repository root for license information.
 *--------------------------------------------------------------------------------------------*/

import { FileAccess } from "../../base/common/network.js";
import type { ReviewDiffLens } from "../common/reviewProtocol.js";
import type { StructuralRegion, StructuralTextDiff } from "../common/reviewStructuralDiff.js";

/** Collect the `fold_state_id`s marked `visibility.collapsed === true` on either side of `diff`. */
export function collapsedFoldStates(diff: StructuralTextDiff): Set<number> {
	const collapsed = new Set<number>();
	const visit = (region: StructuralRegion | undefined) => {
		if (!region) return;
		if (region.visibility?.collapsed) collapsed.add(region.fold_state_id);
		if (region.kind === "fold") {
			for (const child of region.children) visit(child);
		}
	};
	visit(diff.lhs?.root);
	visit(diff.rhs?.root);
	return collapsed;
}

export interface DiffrWebModule {
	readonly Differ: new (config?: string, overrides?: string) => {
		diff(request: string): string;
	};
	readonly shape: (
		fileRecord: string,
		highlights?: string,
		options?: string,
	) => string;
}

type DiffHighlights = {
	lhs: [number, number][];
	rhs: [number, number][];
};

let modulePromise: Promise<DiffrWebModule | undefined> | undefined;
let differInstance: { diff(request: string): string } | undefined;

/** Override the loaded `diffr-web` module (for tests). */
export function setDiffrWebModule(mod: DiffrWebModule | undefined): void {
	differInstance = undefined;
	modulePromise = mod ? Promise.resolve(mod) : undefined;
}

async function loadDiffrWeb(): Promise<DiffrWebModule | undefined> {
	if (modulePromise) {
		return modulePromise;
	}
	modulePromise = (async () => {
		try {
			const jsUrl = FileAccess.asBrowserUri("vs/review/diffr-web/diffr_web.js").toString(true);
			const wasmUrl = FileAccess.asBrowserUri("vs/review/diffr-web/diffr_web_bg.wasm").toString(true);
			const mod = await import(/* webpackIgnore: true */ jsUrl) as {
				default: (input?: unknown) => Promise<unknown>;
				Differ: DiffrWebModule["Differ"];
				shape: DiffrWebModule["shape"];
			};
			await mod.default({ module_or_path: wasmUrl });
			return { Differ: mod.Differ, shape: mod.shape };
		} catch {
			return undefined;
		}
	})();
	return modulePromise;
}

/** Convert 1-based inclusive lens ranges to 0-based half-open `{ lhs, rhs }` line intervals. */
export function lensRangesToHighlights(ranges: ReviewDiffLens["ranges"]): DiffHighlights {
	const lhs: [number, number][] = [];
	const rhs: [number, number][] = [];
	for (const range of ranges) {
		const start = Math.max(0, range.fromLine - 1);
		const end = Math.max(start + 1, range.toLine);
		if (range.side === "base") {
			lhs.push([start, end]);
		} else {
			rhs.push([start, end]);
		}
	}
	return { lhs, rhs };
}

/**
 * Re-run diffr's `context` plugin on an already-computed `StructuralTextDiff`
 * with `ranges` marked as highlighted (showable alongside real changes).
 */
export async function shapeTextDiff(
	path: string,
	previousPath: string | undefined,
	diff: StructuralTextDiff,
	ranges: ReviewDiffLens["ranges"],
	contextLines = 3,
): Promise<StructuralTextDiff | undefined> {
	const mod = await loadDiffrWeb();
	if (!mod) {
		return undefined;
	}
	const file = diff.lhs && diff.rhs
		? {
			lhs: { path: previousPath ?? path, oid: "", mode: "100644" },
			rhs: { path, oid: "", mode: "100644" },
		}
		: diff.lhs
			? { lhs: { path: previousPath ?? path, oid: "", mode: "100644" } }
			: { rhs: { path, oid: "", mode: "100644" } };
	const record = JSON.stringify({ type: "file", file, diff });
	const highlights = JSON.stringify(lensRangesToHighlights(ranges));
	const options = JSON.stringify({ contextLines });
	const shaped = JSON.parse(mod.shape(record, highlights, options)) as {
		diff?: { type?: string };
	};
	return shaped.diff?.type === "text" ? (shaped.diff as StructuralTextDiff) : undefined;
}

/**
 * Parse and frame an unchanged file (linked code not in the PR diff) using
 * `diffr-web`'s `Differ.diff` with identical `lhs`/`rhs` and `highlights`.
 */
export async function shapeUnchangedFile(
	path: string,
	text: string,
	ranges: ReviewDiffLens["ranges"],
	contextLines = 3,
): Promise<StructuralTextDiff | undefined> {
	const mod = await loadDiffrWeb();
	if (!mod) {
		return undefined;
	}
	differInstance ??= new mod.Differ();
	const highlights = lensRangesToHighlights(ranges);
	const side = { path, text };
	const response = JSON.parse(
		differInstance.diff(
			JSON.stringify({
				status: "modified",
				lhs: side,
				rhs: side,
				highlights,
				contextLines,
			}),
		),
	) as { event?: { diff?: { type?: string } } };
	return response.event?.diff?.type === "text"
		? (response.event.diff as StructuralTextDiff)
		: undefined;
}
