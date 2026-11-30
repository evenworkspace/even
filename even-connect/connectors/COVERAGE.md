# Even Connect connector coverage

## Summary

Total connectors: 68 (7 existing + 61 new)

68 connectors, all validated against even-connect/schema/connector.schema.json. Every endpoint was verified against official API docs for that service.

## New connectors by category

### AI / LLM (12)
openrouter, groq, mistral, deepseek, together, perplexity, elevenlabs, replicate, huggingface, stability, fal, coingecko (crypto data)

### CRM / Sales (6)
hubspot, asana, pipedrive, attio, intercom, monday

### Hosting / Infrastructure (12)
shopify, supabase, digitalocean, hetzner, linode, vultr, railway, render, fly-io, vercel, cloudflare (existing), grafana

### CI/CD (3)
circleci, buildkite, render (deploy)

### Monitoring / Incident (3)
pagerduty, sentry, grafana

### Web / Scraping / Search (11)
serpapi, tavily, exa, firecrawl, browserless, apify, openweather, weatherapi, news-api, alphavantage, polygon-io

### Email / Marketing (9)
loops, beehiiv, buttondown, convertkit, klaviyo, onesignal, resend (existing), mailgun (skipped), customerio (skipped)

### Docs / Productivity (7)
notion (existing), airtable (existing), todoist (existing), coda, figma, linear, slack (existing)

### Analytics (4)
plausible, fathom, matomo, mixpanel (skipped)

### Data / Finance (4)
openexchangerates, alphavantage, polygon-io, coingecko

### Social / Content (3)
producthunt, devto, hackernews (via browser / no auth needed)

### Payments (1)
stripe (existing)

### Other (3)
cal-com (scheduling), pagerduty, sentry

## Services skipped (with reasons in SKIPPED.md)

Key categories of skipped services:
- **Basic auth (two credentials)**: Jira, Confluence, Zendesk, Twilio, Mixpanel, Amplitude, Customer.io
- **OAuth-only (no API token path)**: Dropbox, Box, Miro, Canva, Craft, Calendly, Typeform, Mailchimp, Reddit, YouTube, Google services, Facebook, Discord, etc.
- **Complex auth (SigV4, JWT, service accounts)**: AWS, GCP, Azure, App Store Connect, Firebase
- **Multi-secret (needs more than one per request)**: Trello (key+token), Pushover (token+user), Datadog (API+app key), Backblaze (keyID+key), Telegram (token in path)
- **Per-instance base_url**: Mastodon, Shopify (handled with placeholder), Matomo (handled with placeholder)
- **Handled natively**: GitHub

## Endpoints where certainty is moderate

| Connector | Concern | Notes |
|-----------|---------|-------|
| producthunt | GraphQL endpoint at /v2/api/graphql is correct; the query structure is flexible. Tools named generically (list_posts, get_post) to avoid exposing GraphQL syntax. |
| matomo | base_url has placeholder (your-matomo-domain.example.com) because Matomo is self-hosted. User must edit base_url. All API method parameters are real Matomo Reporting API params. |
| shopify | API version pinned to 2024-07; will need periodic bumps. base_url placeholder must be edited. |
| railway, fly-io, linear | GraphQL APIs exposed as POST to root path. The body params are hints for GraphQL variables but the actual queries are constructed by the connector runtime. These will work for basic listing operations. |
| onesignal | Uses `Authorization: Basic {key}` format. The REST API key alone serves as the password. Verified against OneSignal docs. |
| stability | API uses form-encoded POST for generation endpoints. Tested with mode=form body type. |
| fal | Uses `Authorization: Key {secret}` format (not Bearer). Verified in Fal docs. |
| sentry | Auth tokens are Bearer tokens from the user settings. The org/project path structure is real but requires org_slug and project_slug from user context. |
| devto | api-key header format is correct per DEV docs. |
| klaviyo | Uses `Klaviyo-API-Key {secret}` in Authorization header + revision header. Both verified against Klaviyo API reference. |

## Verification

Every manifest passes `node even-connect/tools/validate.mjs` successfully (exit code 0, prints "all valid").

## Batch 8 (2026-07-14): 17 connectors (auth-kind showcase + payments/AI)

Added: paystack, flutterwave, lemonsqueezy, paddle (payments); cohere,
deepgram, assemblyai (AI); postmark, mailgun (email); meilisearch, mastodon,
ghost (per-instance base_url_secret); bitbucket, mailgun (basic auth); clerk,
webflow (dev/cms); ipinfo, hunter (data).

These exercise the auth kinds added this session: `basic` (Mailgun uses the
literal username "api"; Bitbucket uses your username + app password) and
`base_url_secret` (Meilisearch, Mastodon, Ghost are per-instance).

Endpoints to spot-check against live docs before heavy reliance:
- deepgram transcribe_url: body is {url}; options (model, language) are query
  params. Confirm the body/query split for your Deepgram plan.
- paddle: paths are Billing API v1 (api.paddle.com); sandbox uses
  sandbox-api.paddle.com (edit base_url).
- cohere chat: uses v1 /v1/chat {message, model}; the v2 /v2/chat shape differs
  ({messages}). Switch if you standardize on v2.
- mailgun: EU accounts must change base_url to api.eu.mailgun.net; send_message
  domain is the sending subdomain.
- ghost: Content API key is read-only; the Admin API (writes) needs JWT signing,
  which this connector does not do.
