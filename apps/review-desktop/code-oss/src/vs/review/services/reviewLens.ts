/*---------------------------------------------------------------------------------------------
 * Copyright (c) dev.fast. All rights reserved.
 * Licensed under the MIT License. See LICENSE in the repository root for license information.
 *--------------------------------------------------------------------------------------------*/
import { DisposableMap, DisposableStore, isDisposable } from '../../base/common/lifecycle.js';
import type { ICodeEditor } from '../../editor/browser/editorBrowser.js';
import { ICodeEditorService } from '../../editor/browser/services/codeEditorService.js';
import { IDiffProviderFactoryService } from '../../editor/browser/widget/diffEditor/diffProviderFactoryService.js';
import { Range } from '../../editor/common/core/range.js';
import type { IModelDeltaDecoration } from '../../editor/common/model.js';
import { IInstantiationService } from '../../platform/instantiation/common/instantiation.js';
import { ServiceCollection } from '../../platform/instantiation/common/serviceCollection.js';
import { Event } from '../../base/common/event.js';
import { alignmentRows, lensContextGaps, viewedContextGaps } from '../common/reviewLens.js';
import type { ReviewDiffLens, ReviewDiffProgress } from '../common/reviewProtocol.js';
import type { ReviewFilesEditorEntry } from './reviewFilesDiffView.js';
import { StructuralDiffProvider } from './reviewStructuralDiff.js';

export function lensRanges(lens: ReviewDiffLens, entry: ReviewFilesEditorEntry): ReviewDiffLens['ranges'] {
	return lens.ranges.filter(range => range.file === (range.side === 'base' ? entry.file.previousPath ?? entry.file.path : entry.file.path));
}

export function withLens(instantiation: IInstantiationService, entries: readonly ReviewFilesEditorEntry[], lens: ReviewDiffLens | undefined, lifetime: DisposableStore, progress: () => ReviewDiffProgress | undefined, onProgress: Event<void>, structuralViewed = false, snippet = false, decorate = true): IInstantiationService {
	const delegate = instantiation.invokeFunction(a => a.get(IDiffProviderFactoryService));
	const factory: IDiffProviderFactoryService = {
		_serviceBrand: undefined,
		createDiffProvider(options) {
			const provider = delegate.createDiffProvider(options);
			if (isDisposable(provider)) lifetime.add(provider);
			let activeEntry: ReviewFilesEditorEntry | undefined;
			let previousScope: string | undefined;
			const scope = () => {
				if (!activeEntry) return undefined;
				const snapshot = progress();
				const file = snapshot?.files.find(file => file.path === activeEntry!.file.path);
				const section = snapshot?.sections?.find(section => section.id === activeEntry!.sectionId);
				return JSON.stringify([file?.viewedRanges, file?.changedRanges, file?.unfoldRanges, section?.sources]);
			};
			const relevantProgress = Event.filter(onProgress, () => {
				const next = scope();
				if (next === previousScope) return false;
				previousScope = next;
				return true;
			});
			return {
				onDidChange: Event.any(provider.onDidChange, Event.debounce(relevantProgress, () => undefined, 16)),
				async computeDiff(original, modified, options, token) {
					let diff = await provider.computeDiff(original, modified, options, token);
					if (lens && !lens.wholeFiles && provider instanceof StructuralDiffProvider) {
						diff = { ...diff, contextGaps: provider.contextGapsForLens() };
					}
					const entry = entries.find(entry => entry.original?.toString() === original.uri.toString() || entry.modified?.toString() === modified.uri.toString());
					if (!entry) return diff;
					activeEntry = entry;
					previousScope = scope();
					// Both filtering and layout must use the same correspondence. Without diffr,
					// project Monaco's existing mappings once; do not run a second matching algorithm.
					if (!diff.sourceLineAlignment) diff = { ...diff, sourceLineAlignment: alignmentRows(diff, original.getLineCount(), modified.getLineCount()) };
					const file = progress()?.files.find(file => file.path === entry.file.path);
					if (file && (!lens || lens.wholeFiles) && !diff.contextGaps) diff = { ...diff, contextGaps: lensContextGaps(diff, original.getLineCount(), modified.getLineCount(), file.changedRanges).map(gap => ({ ...gap, label: 'Unchanged' })) };
					if (file && !structuralViewed) diff = { ...diff, contextGaps: viewedContextGaps(diff, original.getLineCount(), modified.getLineCount(), file.viewedRanges, file.changedRanges) };
					// StructuralViewedState opens newly unviewed scopes once. Reapplying the
					// legacy range override here would prevent subsequent user folds.
					if (!structuralViewed && file?.unfoldRanges?.length) diff = {
						...diff, contextGaps: diff.contextGaps?.map(gap => file.unfoldRanges!.some(range => {
							const start = range.side === 'base' ? gap.originalStart : gap.modifiedStart;
							const count = range.side === 'base' ? gap.originalCount : gap.modifiedCount;
							return count > 0 && range.fromLine < start + count && range.toLine >= start;
						}) ? { ...gap, collapsed: false } : gap)
					};
					const section = progress()?.sections?.find(section => section.id === entry.sectionId);
					if (!lens || lens.wholeFiles) return diff;
					const ranges = lensRanges(section ? { ...lens, ranges: section.sources } : lens, entry);
					if (provider instanceof StructuralDiffProvider) {
						const shapedGaps = await provider.shapeForLens(ranges, entry.file.previousPath, modified.getValue());
						if (shapedGaps) {
							return { ...diff, contextGaps: shapedGaps };
						}
					}
					const gaps = lensContextGaps(diff, original.getLineCount(), modified.getLineCount(), ranges);
					// A document snippet's folds are hidden lines, not lines outside a lens.
					return { ...diff, contextGaps: snippet ? gaps.map(gap => gap.label === 'Outside lens' ? { ...gap, label: undefined } : gap) : gaps };
				},
			};
		},
	};
	if (decorate && lens && !lens.wholeFiles) {
		attachLensHighlights(instantiation, entries, lens, lifetime, progress, onProgress);
	}
	return lifetime.add(instantiation.createChild(new ServiceCollection([IDiffProviderFactoryService, factory])));
}

/** Paint static text-only highlights + gutter bar on highlighted lens lines in mounted diff editors. */
function attachLensHighlights(
	instantiation: IInstantiationService,
	entries: readonly ReviewFilesEditorEntry[],
	lens: ReviewDiffLens,
	lifetime: DisposableStore,
	progress: () => ReviewDiffProgress | undefined,
	onProgress: Event<void>,
): void {
	let editors: ICodeEditorService | undefined;
	try {
		editors = instantiation.invokeFunction(a => a.get(ICodeEditorService));
	} catch {
		return;
	}
	if (!editors) return;

	const buildTargets = () => {
		const byUri = new Map<string, { fromLine: number; toLine: number }[]>();
		const snapshot = progress();
		for (const entry of entries) {
			const section = snapshot?.sections?.find(s => s.id === entry.sectionId);
			const ranges = lensRanges(section ? { ...lens, ranges: section.sources } : lens, entry);
			for (const range of ranges) {
				const uri = (range.side === 'base' ? entry.original : entry.modified)?.toString();
				if (!uri) continue;
				let list = byUri.get(uri);
				if (!list) byUri.set(uri, list = []);
				list.push({ fromLine: range.fromLine, toLine: range.toLine });
			}
		}
		return byUri;
	};

	let byUri = buildTargets();
	const watched = lifetime.add(new DisposableMap<ICodeEditor, DisposableStore>());
	const painted = new Map<ICodeEditor, { clear(): void }>();
	const paint = (editor: ICodeEditor) => {
		painted.get(editor)?.clear();
		painted.delete(editor);
		const model = editor.getModel();
		if (!model) return;
		const ranges = byUri.get(model.uri.toString());
		if (!ranges?.length) return;
		const lineCount = model.getLineCount();
		const decorations: IModelDeltaDecoration[] = [];
		const seen = new Set<number>();
		for (const { fromLine, toLine } of ranges) {
			const start = Math.max(1, fromLine);
			const end = Math.min(lineCount, toLine);
			for (let line = start; line <= end; line++) {
				if (seen.has(line)) continue;
				seen.add(line);
				decorations.push({
					range: new Range(line, 1, line, 1),
					options: {
						description: 'review-lens-highlight-line',
						isWholeLine: true,
						className: 'review-lens-highlight-line',
					},
				});
			}
		}
		if (decorations.length) {
			painted.set(editor, editor.createDecorationsCollection(decorations));
		}
	};

	const watch = (editor: ICodeEditor) => {
		const store = new DisposableStore();
		let modelListener: { dispose(): void } | undefined;
		const bindModel = () => {
			modelListener?.dispose();
			const model = editor.getModel();
			modelListener = model ? model.onDidChangeContent(() => paint(editor)) : undefined;
			paint(editor);
		};
		store.add({ dispose: () => modelListener?.dispose() });
		store.add(editor.onDidChangeModel(bindModel));
		watched.set(editor, store);
		bindModel();
	};

	lifetime.add({
		dispose: () => {
			for (const collection of painted.values()) collection.clear();
			painted.clear();
		},
	});
	lifetime.add(editors.onCodeEditorAdd(watch));
	lifetime.add(editors.onCodeEditorRemove(editor => {
		painted.get(editor)?.clear();
		painted.delete(editor);
		watched.deleteAndDispose(editor);
	}));
	lifetime.add(onProgress(() => {
		byUri = buildTargets();
		for (const editor of watched.keys()) paint(editor);
	}));
	for (const editor of editors.listCodeEditors()) watch(editor);
}
