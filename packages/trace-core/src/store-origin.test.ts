import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { readStoreAuth } from "./store-auth";
import { normalizeStoreOrigin, storeOriginKey } from "./store-origin";
import { readTraceUserConfig } from "./trace-consent";
import { traceTargetKey } from "./trace-repository-target";
import {
  DEFAULT_HOSTED_ORIGIN,
  hostedOrigin,
  readTraceConfigFile,
  traceConfigPath,
} from "./trace-storage/config";

const OLD = "https://app.dev.fast";

const NEW = "https://app.whiteboard.build";

describe("renamed store origins", () => {
  let home: string;

  beforeEach(async () => {
    home = await mkdtemp(path.join(os.tmpdir(), "store-origin-"));
  });

  afterEach(async () => {
    vi.unstubAllEnvs();
    await rm(home, { recursive: true, force: true });
  });

  it("reads the old hosts as the new ones and keeps their key names", () => {
    expect(DEFAULT_HOSTED_ORIGIN).toBe(NEW);
    expect(normalizeStoreOrigin(`${OLD}/`)).toBe(NEW);
    expect(normalizeStoreOrigin("https://stg.dev.fast")).toBe(
      "https://stg.whiteboard.build",
    );
    expect(normalizeStoreOrigin("https://other.dev.fast")).toBe(
      "https://other.dev.fast",
    );
    expect(storeOriginKey(NEW)).toBe(OLD);
    expect(storeOriginKey("https://stg.whiteboard.build")).toBe(
      "https://stg.dev.fast",
    );
    expect(traceTargetKey({ origin: NEW, repositoryId: 7 })).toBe(
      traceTargetKey({ origin: OLD, repositoryId: 7 }),
    );
  });

  it("reads a saved login for the old host as the new host", async () => {
    vi.stubEnv("DEV_REVIEW_HOME", home);
    await writeFile(
      path.join(home, "auth.json"),
      JSON.stringify({
        origin: OLD,
        token: "t",
        login: "dev",
        savedAt: "2026-09-02T00:00:00Z",
      }),
    );
    expect((await readStoreAuth())?.origin).toBe(NEW);
  });

  it("resolves a config written for the old host like one for the new", async () => {
    const write = async (origin: string) => {
      const filePath = traceConfigPath({ devHome: home });
      await mkdir(path.dirname(filePath), { recursive: true });
      await writeFile(
        filePath,
        JSON.stringify({
          version: 2,
          "current-store": "hosted",
          stores: { hosted: { origin } },
          repositories: [
            { repositoryId: 1, name: "acme/a", enabledOrigins: [origin] },
          ],
        }),
      );

      return {
        hosted: hostedOrigin(readTraceConfigFile({ devHome: home }).config),
        consent: await readTraceUserConfig(home),
      };
    };

    const old = await write(OLD);
    expect(old.hosted).toBe(NEW);
    expect(old.consent.repositories[0]?.enabledOrigins).toEqual([NEW]);
    expect(old).toEqual(await write(NEW));
  });
});
