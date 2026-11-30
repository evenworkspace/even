# Skipped services


_Update 2: the interactive OAuth authorization-code flow (PKCE + loopback + stateless broker) is now built. OAuth-only services (Google, Dropbox, Box, Miro, Canva, etc.) become connectable once an admin registers the provider app and configures the broker. Google Calendar ships as the reference oauth2 connector._

_Update: the `basic` auth kind + per-instance `base_url_secret` now support two-credential + per-site services. Jira, Confluence, Zendesk, and Twilio are now shipped connectors and removed from this list._

Services evaluated but not added as connectors, with reasons.

| Service | Reason |
|---------|--------|
| GitHub | Handled natively by Even (not a connector) |
| WhatsApp Business | OAuth via Meta. No simple API token path. |
| Mixpanel | Uses basic auth with API key + Service account secret (two credentials). |
| Amplitude | Dashboard REST API requires basic auth with API key + secret key (two credentials). The HTTP Analytics API is write-only for tracking events, not useful for agent queries. |
| Customer.io | App API uses basic auth with site ID + API key (two credentials). |
| Dropbox | OAuth-only. No API token / PAT path. |
| Box | OAuth-only for the REST API. |
| Miro | OAuth-only for the REST API v2. No simple PAT path. |
| Canva | OAuth-only. No API token path. |
| Craft (docs) | OAuth-only for API access. |
| Firebase / Google services | OAuth-only or service account (JWT) auth. Not supported. |
| AWS / GCP / Azure | Signature-based auth (AWS SigV4, GCP service accounts, Azure AD). Not supported. |
| App Store Connect | JWT-based auth. Not supported. |
| Play Store (Google) | OAuth-only. Not supported. |
| Reddit | OAuth (script apps). No simple token path for read/write. |
| Mastodon | Access token per-instance with variable base_url. Schema has no clean way to handle per-user base URLs. |
| Bluesky | Auth is POST session-based (password to create session). No static token. |
| YouTube / Google APIs | OAuth-only. Not supported. |
| Calendly | OAuth-only per Composio catalog. PATs do not appear to be available. |
| Typeform | OAuth-only per Composio catalog. PATs do not appear to be available. |
| Mailchimp | OAuth-only per Composio catalog (API key with datacenter prefix path exists but OAuth is the documented primary auth). |
| Segment | Public API uses workspace tokens, auth varies by resource. Not cleanly mappable to single-secret API key. |
| Ntfy | Public topics need no auth. Schema requires auth. Skip. |
| Copper | OAuth-only. |
| Close CRM | Basic auth with API key. Single secret as password works but Close expects username as part of auth. |
| Opsgenie | Uses `GenieKey` header which is a single API key. (Could be added in a future batch.) |
| Bitbucket | OAuth-only for the REST API. Basic auth was deprecated. |
| Travis CI | Uses basic auth with GitHub token. Auth pattern unclear. |
| Backblaze B2 | Requires application key ID + application key (two credentials). |
| Uploadthing | Auth via bearer token, but the API surface is minimal (file upload only). |
| Expo | OAuth or JWT-based. No simple PAT. |
