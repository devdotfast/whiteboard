/*---------------------------------------------------------------------------------------------
 *  Copyright (c) dev.fast. All rights reserved.
 *  Licensed under the MIT License. See LICENSE in the repository root for license information.
 *--------------------------------------------------------------------------------------------*/

import { boardIconKind, boardTitle, type ReviewApiSummary } from "./reviewProtocol.js";

export const REVIEW_GO_TO_WHITEBOARD_COMMAND_ID = "review.goToWhiteboard";

/** What the ⌘K bar reads of a board. */
export type JumpBoard = Pick<
	ReviewApiSummary,
	| "reviewId"
	| "title"
	| "target"
	| "origin"
	| "pullRequestState"
	| "project"
	| "repositoryName"
	| "repositoryPath"
	| "parentId"
	| "changed"
	| "viewedAt"
	| "createdAt"
	| "trashedAt"
>;

/** A board as one row of the bar: the title is matched with the description. */
export interface JumpRow {
	readonly reviewId: string;
	readonly label: string;
	readonly description: string;
	/** "board" or "code", or the board's PR state. */
	readonly icon: "board" | "code" | NonNullable<ReviewApiSummary["pullRequestState"]>;
	readonly unread: boolean;
}

const lastSeen = (board: JumpBoard) => board.viewedAt ?? board.createdAt;

/**
 * Every board the bar can open, in the order it lists them before anything
 * is typed: unread first, then the ones viewed last. The board on screen is
 * left out, so Enter on the first row always goes somewhere.
 */
export function jumpRows(boards: readonly JumpBoard[], current?: string): JumpRow[] {
	const live = boards.filter((board) => !board.trashedAt);
	const byId = new Map(live.map((board) => [board.reviewId, board]));
	// A checkout is named only when its project has boards in another one too.
	const checkouts = new Map<string, Set<string | undefined>>();
	for (const board of live) {
		const key = board.project?.id ?? board.repositoryName;
		checkouts.set(key, (checkouts.get(key) ?? new Set()).add(board.repositoryPath));
	}

	return live
		.filter((board) => board.reviewId !== current)
		.sort((a, b) => Number(Boolean(b.changed)) - Number(Boolean(a.changed)) || lastSeen(b).localeCompare(lastSeen(a)))
		.map((board) => {
			const pullRequest = board.origin?.pullRequestNumber;
			const parent = board.parentId ? byId.get(board.parentId) : undefined;
			const repository = board.project?.name.split("/").pop() || board.repositoryName;
			const label = boardTitle(board.title);
			const pullRequestTitle = board.origin?.pullRequestTitle;
			const description = [
				(checkouts.get(board.project?.id ?? board.repositoryName)?.size ?? 0) > 1 && board.repositoryName !== repository
					? `${repository} (${board.repositoryName})`
					: repository,
				pullRequest &&
				(pullRequestTitle && pullRequestTitle.trim().toLowerCase() !== label.trim().toLowerCase()
					? `#${pullRequest} ${pullRequestTitle}`
					: `#${pullRequest}`),
				board.origin?.branch,
				parent && `in ${boardTitle(parent.title)}`,
			].filter(Boolean).join(" · ");

			return {
				reviewId: board.reviewId,
				label,
				description,
				icon: pullRequest ? (board.pullRequestState ?? "open") : boardIconKind(board.target),
				unread: Boolean(board.changed),
			};
		});
}

/** A pasted github.com pull request link. */
export interface PullRequestLink {
	/** owner/repo, as GitHub spells it. */
	readonly slug: string;
	readonly number: number;
	/** The PR's canonical URL, without a tab or query. */
	readonly url: string;
}

/** The PR a pasted link names; undefined for anything else. */
export function parsePullRequestLink(text: string): PullRequestLink | undefined {
	const match = /^\s*(?:https?:\/\/)?(?:www\.)?github\.com\/([\w.-]+)\/([\w.-]+)\/pull\/(\d+)(?:[/?#]\S*)?\s*$/i.exec(text);
	if (!match) return undefined;
	const [, owner, repo, number] = match;
	const slug = `${owner}/${repo}`;
	return { slug, number: Number(number), url: `https://github.com/${slug}/pull/${number}` };
}

/** Where a pasted PR link leads. */
export type PullRequestDestination =
	| { readonly kind: "open"; readonly reviewId: string; readonly title: string }
	| { readonly kind: "create"; readonly repositoryPath: string }
	| { readonly kind: "none" };

/**
 * The PR's own board when one is listed; else a checkout of the PR's
 * repository to create one in, the one used last first. A checkout belongs
 * to the repository when its project is named for it, as a GitHub remote
 * names it, or when it already holds a board of one of the repository's PRs.
 */
export function pullRequestDestination(link: PullRequestLink, boards: readonly JumpBoard[]): PullRequestDestination {
	const live = boards.filter((board) => !board.trashedAt);
	const sameUrl = (url: string | undefined) => url !== undefined && parsePullRequestLink(url)?.url.toLowerCase() === link.url.toLowerCase();
	const existing = live.find((board) => sameUrl(board.origin?.pullRequestUrl));
	if (existing) return { kind: "open", reviewId: existing.reviewId, title: existing.title };

	const slug = link.slug.toLowerCase();
	const ofRepository = (board: JumpBoard) =>
		board.project?.name.toLowerCase() === slug ||
		(board.origin?.pullRequestUrl !== undefined && parsePullRequestLink(board.origin.pullRequestUrl)?.slug.toLowerCase() === slug);
	const checkout = live
		.filter((board) => board.repositoryPath && ofRepository(board))
		.sort((a, b) => lastSeen(b).localeCompare(lastSeen(a)))[0]?.repositoryPath;
	return checkout ? { kind: "create", repositoryPath: checkout } : { kind: "none" };
}
