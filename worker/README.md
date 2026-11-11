# Upload gateway (Cloudflare Worker) for Vioros

This Worker sits between the desktop app and the R2 bucket. Users hold personal tokens only;
the Worker looks up the token, stamps the uploader name, and performs every read and write.

## Endpoints

All requests need `Authorization: Bearer <personal token>`.

| Method | Path | Purpose |
|---|---|---|
| GET | `/whoami` | Returns the name and admin flag for the token. |
| GET | `/list?prefix=ads/&cursor=...` | Folders and videos under a prefix, with uploader, title, duration. |
| PUT | `/upload/<key>` | Body is the video. Headers: `Content-Length` (required), optional `X-Original-Title`, `X-Source-Url`, `X-Duration`. Add `?overwrite=1` to replace an existing key. |
| HEAD | `/object/<key>` | Returns `Content-Length` only (used to check whether the local cache is current). |
| GET | `/object/<key>` | Streams the video (used for local playback cache and download). |
| PATCH | `/object/<key>` | JSON body with any of `original-title`, `language`, `description`. Uploader or admin only. |
| DELETE | `/object/<key>` | Deletes a video. Only the uploader or an admin may do this. |

`uploaded-by` is always set from the token on the server side.

## One-time setup

1. Install Wrangler and log in (run in `worker/`):

   ```bash
   npm install
   npx wrangler login
   ```

2. Create the KV namespace and put its id into `wrangler.toml`:

   ```bash
   npx wrangler kv namespace create TOKENS
   ```

3. Set the R2 bucket name in `wrangler.toml` (already set to `quizbuks-staing-bucket`).

4. Create a personal token for each person. Generate it, store only its SHA-256 hash in KV:

   ```bash
   TOKEN=$(openssl rand -hex 24)
   echo "$TOKEN"                                   # give this to the person, once
   HASH=$(printf %s "$TOKEN" | shasum -a 256 | cut -d' ' -f1)
   npx wrangler kv key put --binding=TOKENS "$HASH" '{"name":"张三"}'
   ```

   Use `"admin": true` in the JSON for administrators. To revoke access, delete the key:

   ```bash
   npx wrangler kv key delete --binding=TOKENS "$HASH"
   ```

5. Local test:

   ```bash
   npx wrangler dev
   curl -H "Authorization: Bearer $TOKEN" http://localhost:8787/whoami
   ```

6. Deploy:

   ```bash
   npx wrangler deploy
   ```

   Optionally attach a custom domain such as `api.quizbuks.com` in the Cloudflare dashboard
   (Workers & Pages → the Worker → Settings → Domains & Routes).

## Security notes

- Only the Worker has write access to the bucket. Do not give people R2 S3 keys with write permission.
- Tokens are stored as SHA-256 hashes in KV. The plain token is shown only once, when created.
- Rotating a token: create a new one, update the person's app, then delete the old KV key.

## Limits to verify before relying on them

- The Worker request body size limit and the size check in `src/index.ts` (`MAX_UPLOAD_BYTES`).
  Larger videos need R2 multipart upload; that is not implemented yet.
- Whether the R2 `put` call accepts the streamed request body with the declared length in your
  account; test with a real video of a few hundred MB before rollout.



https://github.com/staunch0515/videos-download-tool/actions/runs/42989044029/artifacts/13841014727
