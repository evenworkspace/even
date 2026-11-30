# Coverage: devinfra connectors

## Added (55 connectors)

### Developer Tools (16)
- gitea (self-hosted Git service, base_url_secret)
- dockerhub (container registry, basic auth with username + PAT)
- npm-registry (npm package registry, api_key Bearer)
- rubygems (Ruby gem registry, api_key header)
- packagist (PHP package registry, api_key Bearer)
- sonarcloud (code quality, api_key Bearer)
- snyk (security scanning, api_key token header)
- codecov (code coverage, api_key Bearer)
- semgrep (static analysis, api_key Bearer)
- jfrog-artifactory (binary repository, api_key Bearer + base_url_secret)
- terraform-cloud (IaC, api_key Bearer)
- launchdarkly (feature flags, api_key header)
- statsig (feature flags + experimentation, api_key header)
- flagsmith (feature flags, api_key header)
- unleash (feature flags, api_key header + base_url_secret)
- jenkins (CI/CD, basic auth + base_url_secret)
- droneci (CI/CD, api_key Bearer + base_url_secret)
- sourcehut (code hosting, basic auth)

### Infrastructure & Search (6)
- elastic-cloud (Elastic cloud, api_key ApiKey header)
- algolia (search, multi: app_id + api_key in headers + base_url_secret)
- typesense (search, api_key X-Typesense-API-Key + base_url_secret)
- pinecone (vector database, api_key Api-Key header)
- weaviate (vector database, api_key Bearer + base_url_secret)
- qdrant (vector database, api_key header + base_url_secret)

### Databases (10)
- planetscale (serverless MySQL, api_key Bearer)
- neon (serverless PostgreSQL, api_key Bearer)
- turso (edge SQLite, api_key Bearer)
- cockroachdb (distributed SQL, api_key Bearer)
- mongodb-atlas (MongoDB cloud, basic auth with public + private key)
- upstash (serverless Redis, api_key Bearer)
- clickhouse (analytics columnar DB, basic auth with key_id + secret)
- tinybird (serverless ClickHouse, api_key Bearer)

### Observability / Monitoring (12)
- bugsnag (error tracking, api_key token header)
- rollbar (error tracking, api_key X-Rollbar-Access-Token header)
- honeycomb (observability, api_key X-Honeycomb-Team header)
- new-relic (APM, api_key Api-Key header)
- betterstack (uptime + logging, api_key Bearer)
- uptimerobot (uptime monitoring, api_key in query param)
- pingdom (uptime monitoring, api_key Bearer)
- checkly (synthetic monitoring, api_key Bearer)
- cronitor (cron + uptime monitoring, api_key Bearer)
- statuspage (status pages, api_key OAuth header)
- opsgenie (alerting + on-call, api_key GenieKey header)

### Security / Auth / Identity (11)
- doppler (secrets management, api_key Bearer)
- infisical (secrets management, api_key Bearer)
- okta (identity + SSO, api_key SSWS header + base_url_secret)
- workos (identity + user management, api_key Bearer)
- stytch (auth, basic auth with project_id + secret)
- kinde (auth, api_key Bearer + base_url_secret)
- auth0 (identity, api_key Bearer + base_url_secret)
- keycloak (identity + SSO, basic auth + base_url_secret)
- hashicorp-vault (secrets management, api_key X-Vault-Token + base_url_secret)
- bitwarden (password management, basic auth with client_id + secret)
- supertokens (auth, api_key header + base_url_secret)
- ory (identity + auth, api_key Bearer + base_url_secret)

## Skipped services and why

- **Zilliz**: OAuth-only flow (cloud tokens require Zilliz Cloud API key exchange). Also close to Milvus which uses a more complex auth pattern. Skipped to avoid an inaccurate manifest.
- **Quay**: Uses OAuth2 token flow. While Quay does support API tokens, the primary auth path is OAuth2 and the API surface is very close to Docker Hub already covered.
- **TeamCity**: Has a REST API but auth is session-cookie based (uses a CSRF token + session cookie combo), which does not fit the schema's auth patterns well.
- **SquadCast / Incident.io**: These are newer/niche and I could not verify their API endpoints against official docs with confidence.
- **Logtail**: Now part of Better Stack (already covered). Logtail's APIs are the BetterStack logging APIs.
- **PagerDuty**: Already in the existing catalog (pagerduty).
- **Grafana**: Already in the existing catalog (grafana).

## Endpoints I am less than 100% sure about

- **semgrep**: The `list_projects` endpoint uses `/api/cli/projects` which I believe is correct for the Semgrep App, but the Semgrep API surface has changed between versions. The verify tool `list_deployments` (`/api/cli/deployments`) is well-documented.
- **elastic-cloud**: The `/api/v1/deployments/{deployment_id}/instances` path may differ slightly between ECE (Elastic Cloud Enterprise) and ESS (Elastic Cloud SaaS). I used the SaaS path.
- **cronitor**: Used `/api/v1/monitors` which is the v1 path. Cronitor has been iterating on their API; the v1 path should be stable.
- **statsig**: The endpoints `/api/v1/gates`, `/api/v1/experiments`, `/api/v1/dynamic_configs` are from the docs but Statsig's API has both console and server key types with different endpoints. The console API key uses these paths.
- **uptimerobot**: Uses `/v2/getMonitors` etc. which is their v2 API. All endpoints are POST-based (they accept parameters via POST body even on "GET" conceptually). The manifest uses query params which may not match their expected POST-only format.
- **flagsmith**: The `/api/v1/environments/{env_key}/featurestates` and identity endpoints use environment API keys (not the master API key). The manifest documents this correctly but the auth flow needs the master API key for project listing.
- **packagist**: Public API does not require auth for GET/search. Auth is needed for user-specific endpoints. The list_packages endpoint requires auth.
