import { mkdtemp, rm, stat } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";

import type { JsonValue } from "@dev.fast/json";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { readStoreAuth, runStoreLogin, writeStoreAuth } from "./store-auth";

function json(body: JsonValue, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function outputStream(): PassThrough {
  return new PassThrough();
}

describe("store-auth", () => {
  let tmp: string;

  beforeEach(async () => {
    tmp = await mkdtemp(path.join(os.tmpdir(), "review-store-auth-"));
  });

  afterEach(async () => {
    vi.unstubAllEnvs();
    await rm(tmp, { recursive: true, force: true });
  });

  it("writes auth.json under DEV_REVIEW_HOME with mode 0600", async () => {
    vi.stubEnv("DEV_REVIEW_HOME", tmp);
    await writeStoreAuth({
      origin: "https://app.whiteboard.build",
      token: "t",
      login: "dev",
      savedAt: "2026-09-02T00:00:00Z",
    });
    const fileStat = await stat(path.join(tmp, "auth.json"));
    expect(fileStat.mode & 0o777).toBe(0o600);
    expect(await readStoreAuth()).toMatchObject({ token: "t" });
  });

  it("treats a login for an invalid origin as no login", async () => {
    vi.stubEnv("DEV_REVIEW_HOME", tmp);
    await writeStoreAuth({
      origin: "https://App.whiteboard.build/",
      token: "t",
      login: "dev",
      savedAt: "2026-09-02T00:00:00Z",
    });
    expect((await readStoreAuth())?.origin).toBe(
      "https://app.whiteboard.build",
    );
    await expect(
      writeStoreAuth({
        origin: "https://app.whiteboard.build/api",
        token: "t",
        login: "dev",
        savedAt: "2026-09-02T00:00:00Z",
      }),
    ).rejects.toThrow("origin");

    const stdout = outputStream();
    const stderr = outputStream();
    let errors = "";
    stderr.on("data", (chunk) => {
      errors += chunk.toString();
    });

    const code = await runStoreLogin({
      origin: "http://store.example.com",
      stdout,
      stderr,
      fetch: vi.fn<typeof globalThis.fetch>(),
      sleep: async () => {},
    });

    expect(code).toBe(1);
    expect(errors).toContain("https");
  });

  it.each([false, true])(
    "completes device login even with an expired saved token: %s",
    async (expired) => {
      vi.stubEnv("DEV_REVIEW_HOME", tmp);
      const stdout = outputStream();
      const stderr = outputStream();

      if (expired)
        await writeStoreAuth({
          origin: "https://app.whiteboard.build",
          token: "expired",
          login: "old",
          savedAt: "2026-09-02T00:00:00Z",
        });

      const responses = [
        ...(expired
          ? [json({ error: { code: "unauthorized", message: "expired" } }, 401)]
          : []),
        json({
          device_code: "dc",
          user_code: "ABCD-1234",
          verification_uri_complete:
            "https://app.whiteboard.build/device?user_code=ABCD-1234",
          expires_in: 900,
          interval: 1,
        }),
        json({ error: "authorization_pending" }, 400),
        json({ access_token: "tok", token_type: "Bearer" }),
        json({
          user: {
            id: "user-1",
            name: "dev",
            email: "dev@example.com",
            githubLogin: null,
          },
        }),
      ];

      const fetch = vi.fn<typeof globalThis.fetch>(
        async () => responses.shift()!,
      );

      const opened: string[] = [];
      const codes: string[] = [];

      const code = await runStoreLogin({
        traces: true,
        stdout,
        stderr,
        fetch,
        openUrl: async (u) => {
          opened.push(u);
        },
        onDeviceCode: ({ userCode }) => codes.push(userCode),
        sleep: async () => {},
      });

      expect(code).toBe(0);
      expect(opened[0]).toContain("user_code=ABCD-1234");
      expect(codes).toEqual(["ABCD-1234"]);
      expect(await readStoreAuth()).toMatchObject({
        token: "tok",
        login: "dev",
        email: "dev@example.com",
      });
    },
  );
});
