/**
 * Upload gateway for Vioros.
 *
 * The desktop app never holds R2 credentials. It sends a personal token; this Worker looks the
 * token up in KV and stamps the uploader name itself, so a client cannot choose or forge it.
 *
 * Bindings (see wrangler.toml):
 *   BUCKET  - R2 bucket
 *   TOKENS  - KV namespace; key = sha256(token) in hex, value = JSON { name, admin? }
 *
 * Metadata values are stored exactly as the client sends them. The client percent-encodes
 * values (so non-ASCII text survives S3 metadata rules) and decodes them when reading.
 */

export interface Env {
  BUCKET: R2Bucket;
  TOKENS: KVNamespace;
}

interface Identity {
  name: string;
  admin: boolean;
}

const MAX_UPLOAD_BYTES = 100 * 1024 * 1024;
const VIDEO_EXTENSIONS = new Set(["mp4", "webm", "mkv", "mov", "m4v", "avi"]);
const CONTENT_TYPES: Record<string, string> = {
  mp4: "video/mp4",
  m4v: "video/mp4",
  webm: "video/webm",
  mkv: "video/x-matroska",
  mov: "video/quicktime",
  avi: "video/x-msvideo",
};
const EDITABLE = ["original-title", "language", "description"] as const;

// ---------- helpers ----------

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8" },
  });
}

function fail(status: number, message: string): Response {
  return json({ error: message }, status);
}

async function sha256Hex(text: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

async function authenticate(request: Request, env: Env): Promise<Identity | null> {
  const match = /^Bearer\s+(\S+)$/i.exec(request.headers.get("authorization") ?? "");
  if (!match) return null;
  const record = await env.TOKENS.get<Identity>(await sha256Hex(match[1]), "json");
  if (!record || !record.name) return null;
  return { name: record.name, admin: !!record.admin };
}

/** Keys must be plain relative paths: no leading slash, no "..", bounded length. */
function cleanKey(raw: string): string | null {
  const key = decodeURIComponent(raw);
  if (!key || key.length > 1024 || key.startsWith("/") || key.split("/").includes("..")) return null;
  return key;
}

function extensionOf(key: string): string {
  return (key.split(".").pop() ?? "").toLowerCase();
}

function header(request: Request, name: string, max = 512): string | undefined {
  const value = request.headers.get(name);
  if (value === null || value.length > max) return undefined;
  return value;
}

// ---------- handlers ----------

function handleWhoami(identity: Identity): Response {
  return json({ name: identity.name, admin: identity.admin });
}

async function handleList(url: URL, env: Env): Promise<Response> {
  const prefix = url.searchParams.get("prefix") ?? "";
  if (prefix.includes("..") || prefix.startsWith("/")) return fail(400, "invalid prefix");

  const listing = await env.BUCKET.list({
    prefix,
    delimiter: "/",
    cursor: url.searchParams.get("cursor") ?? undefined,
    limit: 500,
    include: ["customMetadata"],
  });

  const videos = listing.objects
    .filter((o) => VIDEO_EXTENSIONS.has(extensionOf(o.key)))
    .map((o) => {
      const m = o.customMetadata ?? {};
      return {
        key: o.key,
        size: o.size,
        uploaded_at: o.uploaded.toISOString(),
        original_title: m["original-title"] ?? null,
        uploaded_by: m["uploaded-by"] ?? null,
        language: m["language"] ?? null,
        orientation: m["orientation"] ?? null,
        description: m["description"] ?? null,
        duration: m["duration"] ? Number(m["duration"]) : null,
      };
    });

  return json({
    folders: listing.delimitedPrefixes,
    videos,
    cursor: listing.truncated ? listing.cursor : null,
  });
}

async function handleUpload(request: Request, identity: Identity, key: string, env: Env): Promise<Response> {
  const ext = extensionOf(key);
  if (!VIDEO_EXTENSIONS.has(ext)) return fail(415, "unsupported file type");

  const declared = Number(request.headers.get("content-length") ?? "0");
  if (!declared) return fail(411, "content-length is required");
  if (declared > MAX_UPLOAD_BYTES) return fail(413, "file is larger than the upload limit");

  const overwrite = new URL(request.url).searchParams.get("overwrite") === "1";
  if (!overwrite && (await env.BUCKET.head(key))) return fail(409, "an object with this key already exists");

  const customMetadata: Record<string, string> = {
    "uploaded-by": identity.name, // always set by the server, never by the client
  };
  const title = header(request, "x-original-title");
  const sourceUrl = header(request, "x-source-url", 2048);
  const duration = header(request, "x-duration", 32);
  const language = header(request, "x-language", 128);
  const orientation = header(request, "x-orientation", 32);
  const description = header(request, "x-description", 2048);
  if (title) customMetadata["original-title"] = title;
  if (sourceUrl) customMetadata["source-url"] = sourceUrl;
  if (duration && Number.isFinite(Number(duration))) customMetadata["duration"] = duration;
  if (language) customMetadata["language"] = language;
  if (orientation === "landscape" || orientation === "portrait") customMetadata["orientation"] = orientation;
  if (description) customMetadata["description"] = description;

  const object = await env.BUCKET.put(key, request.body, {
    httpMetadata: { contentType: CONTENT_TYPES[ext] ?? "application/octet-stream" },
    customMetadata,
  });
  return json({ key: object.key, size: object.size, uploaded_by: identity.name }, 201);
}

async function handleHead(key: string, env: Env): Promise<Response> {
  const head = await env.BUCKET.head(key);
  if (!head) return new Response(null, { status: 404 });
  return new Response(null, { status: 200, headers: { "content-length": String(head.size) } });
}

async function handleDownload(key: string, env: Env): Promise<Response> {
  const object = await env.BUCKET.get(key);
  if (!object) return fail(404, "not found");
  const headers = new Headers();
  object.writeHttpMetadata(headers);
  headers.set("content-length", String(object.size));
  headers.set("etag", object.httpEtag);
  return new Response(object.body, { headers });
}

async function handleDelete(identity: Identity, key: string, env: Env): Promise<Response> {
  const head = await env.BUCKET.head(key);
  if (!head) return fail(404, "not found");
  const owner = head.customMetadata?.["uploaded-by"];
  if (!identity.admin && owner !== identity.name) {
    return fail(403, "only the uploader or an admin can delete this video");
  }
  await env.BUCKET.delete(key);
  return json({ deleted: key });
}

/**
 * Updates the editable metadata (title, language, description) of an object.
 * R2 has no in-place metadata update, so the object is streamed back with new metadata.
 * "uploaded-by" and the other server-set fields are kept as they are.
 */
async function handleUpdate(request: Request, identity: Identity, key: string, env: Env): Promise<Response> {
  const current = await env.BUCKET.get(key);
  if (!current) return fail(404, "not found");
  const owner = current.customMetadata?.["uploaded-by"];
  if (!identity.admin && owner !== identity.name) {
    return fail(403, "only the uploader or an admin can edit this video");
  }

  let body: Record<string, unknown>;
  try {
    body = (await request.json()) as Record<string, unknown>;
  } catch {
    return fail(400, "body must be JSON");
  }

  const merged: Record<string, string> = { ...(current.customMetadata ?? {}) };
  for (const field of EDITABLE) {
    if (!(field in body)) continue;
    const value = body[field];
    if (typeof value !== "string") return fail(400, `${field} must be a string`);
    if (value.length > 2048) return fail(400, `${field} is too long`);
    if (field === "original-title" && value.trim() === "") return fail(400, "original-title cannot be empty");
    merged[field] = value;
  }
  merged["uploaded-by"] = owner ?? identity.name;

  await env.BUCKET.put(key, current.body, {
    httpMetadata: current.httpMetadata,
    customMetadata: merged,
  });
  return json({ key, updated: EDITABLE.filter((f) => f in body) });
}

// ---------- router ----------

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    const identity = await authenticate(request, env);
    if (!identity) return fail(401, "missing or unknown token");

    if (request.method === "GET" && url.pathname === "/whoami") return handleWhoami(identity);
    if (request.method === "GET" && url.pathname === "/list") return handleList(url, env);

    const match = /^\/(upload|object)\/(.+)$/.exec(url.pathname);
    if (match) {
      const key = cleanKey(match[2]);
      if (!key) return fail(400, "invalid key");
      const action = match[1];

      if (action === "upload" && request.method === "PUT") return handleUpload(request, identity, key, env);
      if (action === "object" && request.method === "HEAD") return handleHead(key, env);
      if (action === "object" && request.method === "GET") return handleDownload(key, env);
      if (action === "object" && request.method === "DELETE") return handleDelete(identity, key, env);
      if (action === "object" && request.method === "PATCH") return handleUpdate(request, identity, key, env);
    }

    return fail(404, "no such route");
  },
};
