# Work Comms coverage

## PRODUCTIVITY
- calendly    — Scheduling (Calendly)
- doodle      — Scheduling (Doodle)
- savvycal    — Scheduling (SavvyCal)
- harvest     — Time tracking (Harvest)
- toggl       — Time tracking (Toggl Track)
- clockify    — Time tracking (Clockify)
- pandadoc    — Document workflow (PandaDoc)
- hellosign   — E-signature (Dropbox Sign / HelloSign)
- signwell    — E-signature (SignWell)
- productboard — Product management / roadmaps

## PROJECT MANAGEMENT
- asana       — Asana
- clickup     — ClickUp
- height      — Height
- jira        — Jira (per-instance, basic auth)
- linear      — Linear
- monday      — Monday.com
- shortcut    — Shortcut / Clubhouse
- teamwork    — Teamwork.com
- wrike       — Wrike
- smartsheet  — Smartsheet
- trello      — Trello
- todoist     — Todoist
- airtable    — Airtable
- redmine     — Redmine (per-instance, API key)
- youtrack    — YouTrack (per-instance, token)
- openproject — OpenProject (per-instance, token)
- plane       — Plane (API key)
- meistertask — MeisterTask (personal access token)
- kanbantool  — Kanban Tool (per-instance, token)

## DOCS / KNOWLEDGE
- confluence  — Confluence (per-instance, basic)
- notion      — Notion (internal integration token)
- coda        — Coda
- quip        — Quip / Salesforce
- nuclino     — Nuclino
- slite       — Slite
- slab        — Slab (GraphQL API, token)
- guru        — Guru (basic auth)

## SUPPORT / HELPDESK
- zendesk     — Zendesk (per-instance, basic)
- intercom    — Intercom
- front       — Front
- gorgias     — Gorgias
- freshdesk   — Freshdesk
- freshservice — Freshservice
- helpscout   — Help Scout
- crisp       — Crisp
- drift       — Drift
- tidio       — Tidio
- kustomer    — Kustomer (per-instance, token)
- livechat    — LiveChat / Text Platform (basic PAT)
- gladly      — Gladly (per-instance, basic)
- canny       — Canny (feature-feedback, API key)
- hubspot     — HubSpot

## COMMUNICATION / CHAT / VOICE
- slack       — Slack
- discord     — Discord
- telegram    — Telegram (bot token in path)
- rocketchat  — Rocket.Chat
- zulip       — Zulip
- chatwoot    — Chatwoot
- twist       — Twist
- missive     — Missive (team inbox)
- mastodon    — Mastodon (per-instance, token)
- mattermost  — Mattermost (per-instance, token)
- aircall     — Aircall (API key)
- openphone   — OpenPhone (API key)
- dialpad     — Dialpad (token)
- whereby     — Whereby (video, bearer token)

## BY AUTH STYLE

### api_key (header)
- signwell, clockify, plane, canny, aircall, openphone, drift, tidio, mastodon
### api_key (Bearer)
- slab, missive, savvycal, kustomer, whereby, productboard, meistertask, kanbantool, openproject, mattermost, dialpad, gorgias, front, crisp, height, linear, shortcut, teamwork, wrike, smartsheet, clickup, quip, nuclino, slite, chatwoot, twist
### api_key (path)
- telegram
### api_key (query)
- matomo
### basic
- livechat, gladly, guru, toggl, zendesk, freshdesk, helpscout, jira, confluence, redmine, youtrack, freshservice
### multi
- trello, pushover, harvest, datadog
### oauth2
- (all handled via Even broker; not listed here)

## NOT COVERED (researched, skipped)

| Service | Reason |
|---------|--------|
| Basecamp | OAuth-only |
| Kayako | Complex/legacy auth |
| Miro | OAuth-only |
| Mural | OAuth-only |
| ServiceNow | Complex auth |
| Zoho Desk | OAuth-only |
| Docusign | OAuth/JWT |
| Whereby (token) | Token by request only (now supported — added) |
| Webex | Short-lived token (12h) |
| RingCentral | JWT |
| Yammer | OAuth / Entra only |
| TickTick | OAuth-only |
| Remember The Milk | Complex API key + signing |
| Evernote | Developer token deprecated, OAuth preferred |
| Google Chat | Service account / OAuth only |
| Wire | 15-min token expiry, complex refresh |
| Nextcloud | OAuth2 only |
| Microsoft Teams | OAuth only |
| Zoom | OAuth (server-to-server) |
| Dropbox Paper | OAuth only |
| Element/Matrix | Complex auth |
| Taiga | Complex token flow (JWE) |
| Groove | OAuth-only |
| Tettra | Non-standard auth (API key in request body) |
