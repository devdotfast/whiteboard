import { AgentSelectionProvider } from "@canvas/agent-selection";
import { TestCanvasQuery } from "@canvas/canvas-query-test-utils";
import { ReviewSessionProvider } from "@canvas/host/review-session";
import { ReviewPanelProvider } from "@canvas/review-panel";
import {
  testApiDocumentData,
  testReviewSession,
} from "@canvas/review-session-test-utils";
import { ReviewApiClient } from "@review/review-api/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { userEvent } from "vitest/browser";

import { BoardEditor, BoardEditorHostContext } from "./BoardEditor";

const client = new ReviewApiClient(
  { serverUrl: "http://review.test", token: "t" },
  async () => Response.json({}),
);

const host = { client, setHeadings: () => {} };

it("offers whole-block reference actions for the editor selection, and clears both on Escape or deletion", async () => {
  const page = document.createElement("div");
  page.className = "review-canvas-root review-document";
  document.body.append(page);
  const root = createRoot(page);

  const data = testApiDocumentData([
    {
      id: "code",
      type: "code",
      language: "ts",
      text: "run();",
      caption: "Start the job",
    },
    { id: "after", type: "markdown", markdown: "After.\n" },
  ]);

  const session = testReviewSession();

  const listeners = new Set<Parameters<typeof session.surface.subscribe>[0]>();

  vi.spyOn(session.surface, "subscribe").mockImplementation((listener) => {
    listeners.add(listener);

    return () => {
      listeners.delete(listener);
    };
  });

  const request = vi
    .spyOn(session, "fetch")
    .mockImplementation(async () =>
      Response.json({ text: "Selected block: run();" }),
    );

  const write = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue();

  try {
    await act(async () =>
      root.render(
        <TestCanvasQuery>
          <ReviewSessionProvider session={session}>
            <ReviewPanelProvider>
              <AgentSelectionProvider revision="v1">
                <BoardEditorHostContext.Provider value={host}>
                  <BoardEditor data={data} softwareMapEnabled={false} />
                </BoardEditorHostContext.Provider>
              </AgentSelectionProvider>
            </ReviewPanelProvider>
          </ReviewSessionProvider>
        </TestCanvasQuery>,
      ),
    );

    const block = await vi.waitFor(() => {
      const element = page.querySelector<HTMLElement>(".review-board-atom");

      if (!element) throw new Error("No block");

      return element;
    });

    const copy = () =>
      page.querySelector<HTMLButtonElement>('[aria-label="Copy ref"]');

    await userEvent.click(block);
    await vi.waitFor(() => expect(copy()).not.toBeNull());
    expect(page.querySelector("[data-board-selected]")).not.toBeNull();
    await userEvent.click(copy()!);
    expect(JSON.parse(String(request.mock.lastCall?.[1]?.body))).toMatchObject({
      target: { kind: "block", blockId: "code" },
      title: "Start the job",
    });
    expect(write).toHaveBeenCalledWith("Selected block: run();");
    await userEvent.click(block);
    await vi.waitFor(() => expect(copy()).not.toBeNull());
    await act(async () => {
      for (const report of listeners)
        report({
          event: "editorSelectionChanged",
          reviewId: session.config.reviewId,
          path: "job.ts",
          sideContext: "head",
          isEmpty: false,
          range: { fromLine: 1, toLine: 2 },
        });
    });
    expect(page.querySelector("[data-board-selected]")).toBeNull();
    expect(copy()).not.toBeNull();
    await userEvent.keyboard("{Escape}");
    expect(copy()).toBeNull();
    expect(page.querySelector("[data-board-selected]")).toBeNull();
    await userEvent.click(block);
    await vi.waitFor(() => expect(copy()).not.toBeNull());
    copy()!.focus();
    await userEvent.keyboard("{Escape}");
    expect(document.activeElement).toBe(page.querySelector(".ProseMirror"));
    await userEvent.click(block);
    await vi.waitFor(() => expect(copy()).not.toBeNull());
    page.querySelector<HTMLElement>(".ProseMirror")!.focus();
    await userEvent.keyboard("{Backspace}");
    await vi.waitFor(() =>
      expect(page.querySelector("[data-review-node-id=code]")).toBeNull(),
    );
    expect(copy()).toBeNull();
    await userEvent.keyboard("{Meta>}z{/Meta}");
    await vi.waitFor(() =>
      expect(page.querySelector("[data-review-node-id=code]")).not.toBeNull(),
    );
  } finally {
    await act(async () => root.unmount());
    page.remove();
    request.mockRestore();
    write.mockRestore();
  }
});
