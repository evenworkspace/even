# Signed-auth connectors (now supported)

These 5 connectors require request-level signing or per-resource dynamic hosts
that the runtime now supports via the "signed" auth kind and named signers in
even-connect/runtime/signers.mjs.

## Supported connectors

### pusher
- **Auth scheme**: HMAC-SHA256 query-signature (Pusher Channels HTTP API)
- **Manifest auth**: `{kind: "signed", signer: "signPusher"}`
- **Secrets**: PUSHER_KEY, PUSHER_SECRET
- **Connect params**: cluster (e.g. us2, eu, ap1), app_id
- **How it works**: The runtime signer constructs the per-cluster hostname
  (`api-{cluster}.pusher.com`), adds `auth_key`, `auth_timestamp`,
  `auth_version=1.0`, and `body_md5` (MD5 hex of JSON body) to the query
  string, then computes `auth_signature` as hex HMAC-SHA256 of
  `"METHOD\n/path\n<sorted query string>"` with the app secret.
  The secret never appears in the URL.

### transloadit
- **Auth scheme**: Smart signature (HMAC-SHA384 in JSON body)
- **Manifest auth**: `{kind: "signed", signer: "signTransloadit"}`
- **Secrets**: TRANSLOADIT_KEY, TRANSLOADIT_SECRET
- **How it works**: For POST /assemblies, the signer wraps all body params
  inside a `params` JSON string that includes `{auth: {key, expires}}` (expires
  is UTC "+5 minutes"). It then computes `signature` as
  `sha384:<HMAC-SHA384 hex>` of the params string using the auth secret.
  GET calls pass through unmodified (no auth required for reads).
  Note: Transloadit currently prescribes SHA-384 with a "sha384:" prefix.

### tuya
- **Auth scheme**: HMAC-SHA256 signed headers with token caching
- **Manifest auth**: `{kind: "signed", signer: "signTuya"}`
- **Secrets**: TUYA_CLIENT_ID, TUYA_CLIENT_SECRET
- **Connect params**: region (tuyaeu, tuyaus, tuyacn, or tuyain; also accepts
  raw host:port for custom endpoints)
- **How it works**: On first call, the signer obtains an access token from the
  Tuya token endpoint (`GET /v1.0/token?grant_type=1`) signed with
  HMAC-SHA256 using a string of `client_id + t + nonce + stringToSign` where
  stringToSign is `method\n<body_sha256>\n<sorted headers>\n<path>`. The token
  is cached in memory until expiry. Subsequent requests include `client_id`,
  `sign`, `t`, `sign_method=HMAC-SHA256`, and `access_token` headers, all
  recomputed fresh per request. The secret never appears in headers.

### uptimerobot
- **Auth scheme**: API key in POST form body (all endpoints POST)
- **Manifest auth**: `{kind: "signed", signer: "signUptimeRobot"}`
- **Secrets**: UPTIMEROBOT_API_KEY
- **How it works**: All tools are POST with `body: "form"`. The runtime signer
  injects `api_key` (from the secret) and `format=json` into every request
  body. The secret never appears in the URL.

### pinecone
- **Auth scheme**: Per-index data-plane host resolution + Api-Key header
- **Manifest auth**: `{kind: "signed", signer: "signPinecone"}`
- **Secrets**: PINECONE_API_KEY
- **How it works**: Control-plane operations (list_indexes, get_index,
  create/delete/configure index, list/create/delete collections) stay on
  `api.pinecone.io` with `Api-Key` header. Data-plane operations
  (describe_index_stats, query_vectors, upsert_vectors, delete_vectors) first
  resolve the per-index host via `GET /indexes/{index_name}` (cached 5 min,
  keyed by index name), then redirect the request to the resolved host.
  Data-plane tools require `index_name` as a parameter, which is stripped
  from the body before sending to the resolved data-plane host.

## Implementation

- **Signers**: `even-connect/runtime/signers.mjs` exports named async functions
  (`signPusher`, `signTransloadit`, `signTuya`, `signUptimeRobot`,
  `signPinecone`).
- **Contract**: Each signer receives
  `{manifest, tool, method, url, headers, bodyParams, secrets, connectParams}`
  and may mutate `url`, `headers`, and `bodyParams` in place. Returns optional
  `{bodyOverride, contentType}` to replace the serialized body.
- **Caching**: In-memory cache (module-level Map) for Tuya tokens and
  Pinecone hosts, keyed by service id + credential fingerprint. Respects
  expiry for tokens; 5-minute TTL for Pinecone hosts.
