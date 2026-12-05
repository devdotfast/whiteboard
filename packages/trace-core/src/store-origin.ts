// A store origin names the destination of every trace. Consent records,
// cache directories, and provenance records all key on it, so one origin must
// always print the same way and can never carry a path, a query, or a login.

const LOCAL_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]"]);

// The service moved hosts; files and links saved before the move still name the old one.
const RENAMED_ORIGINS = new Map([
  ["https://app.dev.fast", "https://app.whiteboard.build"],
  ["https://stg.dev.fast", "https://stg.whiteboard.build"],
]);

/**
 * The canonical form of one store origin: `https://host[:port]`, or
 * `http://` for a local development store. Any other URL is an error.
 */
export function normalizeStoreOrigin(value: string): string {
  let url: URL;

  try {
    url = new URL(value.trim());
  } catch {
    throw new Error(`The trace store origin is not a URL: ${value}`);
  }

  const local = LOCAL_HOSTS.has(url.hostname);
  const secure = url.protocol === "https:";

  if (!secure && !(local && url.protocol === "http:")) {
    throw new Error(
      `The trace store origin must use https (http is allowed for localhost): ${value}`,
    );
  }

  if (
    url.username ||
    url.password ||
    url.search ||
    url.hash ||
    url.pathname !== "/"
  ) {
    throw new Error(
      `The trace store origin must be a bare origin without a path, query, or login: ${value}`,
    );
  }

  return RENAMED_ORIGINS.get(url.origin) ?? url.origin;
}

/**
 * The name local keys hash for one store origin: a renamed origin keeps its
 * old name, so caches, provenance and imported shares made before the move
 * still match.
 */
export function storeOriginKey(value: string): string {
  const origin = normalizeStoreOrigin(value);

  for (const [old, renamed] of RENAMED_ORIGINS) {
    if (renamed === origin) return old;
  }

  return origin;
}
