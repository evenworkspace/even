# Community / Platforms coverage

Connectors added in this work session.

## Community (3 new)

| Connector | Auth | Category |
|-----------|------|----------|
| discourse | Multi (api_key + base_url) | community |
| circle-so | Bearer token | community |
| mighty-networks | Bearer token | community |

## Product Analytics / Session Replay (7 new)

| Connector | Auth | Category |
|-----------|------|----------|
| pendo | X-Pendo-Integration-Key header | analytics |
| fullstory | Basic auth (API key) | analytics |
| logrocket | token <key> header | analytics |
| smartlook | Bearer token | analytics |
| mouseflow | Basic auth (email + API key) | analytics |
| goatcounter | Bearer token | analytics |
| openpanel | Multi (two custom headers) | analytics |
| jitsu | X-Auth-Token header | analytics |

## Databases / Cloud DB (5 new)

| Connector | Auth | Category |
|-----------|------|----------|
| aiven | Bearer token (aivenv1 prefix) | databases |
| singlestore | Basic auth (email + API key) | databases |
| timescale-cloud | Bearer token | databases |
| influxdb-cloud | Bearer token (Token prefix) | databases |
| xata | Bearer token | databases |
| fauna | Bearer token (FQL + GraphQL) | databases |

## Storage / CDN / Media (5 new)

| Connector | Auth | Category |
|-----------|------|----------|
| imagekit | Basic auth (empty user + private key) | storage |
| uploadcare | Basic auth (public key + secret key) | storage |
| filestack | Query key auth (?key=) | storage |
| transloadit | Bearer token | storage |
| gumlet | Bearer token | storage |

## Voice AI / Telephony (5 new)

| Connector | Auth | Category |
|-----------|------|----------|
| vapi | Bearer token | voice-ai |
| bland-ai | Authorization header (raw token) | voice-ai |
| retell-ai | Bearer token | voice-ai |
| play-ai | Bearer token | voice-ai |
| synthflow | Bearer token | voice-ai |

## Video / Meeting (2 new)

| Connector | Auth | Category |
|-----------|------|----------|
| bunny-stream | AccessKey header (per-library URL) | video |
| tldv | X-API-Key header | video |

## Services evaluated but skipped

| Service | Reason |
|---------|--------|
| MotherDuck | SQL-only (DuckDB connection). No REST API. |
| SQLite Cloud | WebSocket protocol. No standard REST. |
| EdgeDB Cloud | CLI-based. No clean REST API. |
| Backblaze B2 | Application key ID + key (two creds). |
| Tigris | S3-compatible, HMAC SigV4 signing. |
| Sirv | OAuth-like (POST /v2/token to get bearer). |
| Fireflies | GraphQL-only (POST /graphql). No GET tool for verify. |

## Total

22 new connectors added across 6 categories.
