# OAuth-only connectors coverage

## Added (17 connectors)

All use `auth.kind: "oauth2"` with the standard pattern (Bearer token, oauth block, key_guide explaining no key to paste, connect_prompt).

### Google family (6)
- **google-docs** - Google Docs API v1 (docs.googleapis.com). Tools: get_document, create_document, append_text. Verify requires a real doc id so stubbed.
- **google-tasks** - Google Tasks API v1 (tasks.googleapis.com). Tools: list_task_lists, create_task_list, list_tasks, create_task, update_task. Verify: list_task_lists (zero-arg free GET).
- **google-contacts** - Google People API v1 (people.googleapis.com). Tools: get_my_profile, list_connections, search_contacts, create_contact. Verify requires personFields param.
- **google-forms** - Google Forms API v1 (forms.googleapis.com). Tools: get_form, create_form, list_responses, get_response, batch_update_form. Verify requires a real form id.
- **zoom** - Zoom API v2 (api.zoom.us). Tools: get_current_user, list_meetings, create_meeting, list_recordings. Verify: get_current_user.
- **youtube** - YouTube Data API v3 (www.googleapis.com/youtube/v3). Tools: search, get_channel_info, list_playlists, list_playlist_items, get_video_details. Verify: get_channel_info with mine=true.

### Microsoft Graph family (3)
- **microsoft-outlook** - Microsoft Graph v1.0. Tools: get_my_profile, list_messages, get_message, send_email, list_mail_folders, list_calendar_events. Verify: get_my_profile.
- **microsoft-onedrive** - Microsoft Graph v1.0. Tools: get_drive_root, list_children, get_item, search_items, create_folder, upload_small_file. Verify: get_drive_root.
- **microsoft-teams** - Microsoft Graph v1.0. Tools: list_joined_teams, list_channels, get_channel_messages, list_chats, get_chat_messages, send_channel_message. Verify: list_joined_teams.

### Media & Social (5)
- **spotify** - Spotify Web API v1 (api.spotify.com). Tools: get_current_user_profile, search, get_playlist, get_current_user_playlists, create_playlist, add_items_to_playlist. Verify: get_current_user_profile.
- **pinterest** - Pinterest API v5 (api.pinterest.com). Tools: get_user_account, list_boards, get_board, list_board_pins, create_pin, search_pins. Verify: get_user_account.
- **twitch** - Twitch Helix API (api.twitch.tv). Uses extra Client-Id header from CONNECT_TWITCH_CLIENT_ID vault secret. Tools: get_users, get_streams, get_followed_streams, get_channel_info, search_channels. Verify: get_users (no params returns authed user).
- **strava** - Strava API v3 (www.strava.com/api/v3). Tools: get_authenticated_athlete, list_athlete_activities, get_activity, get_athlete_stats, get_athlete_clubs. Verify: get_authenticated_athlete.
- **reddit** - Reddit OAuth API (oauth.reddit.com). Tools: get_my_identity, list_my_subreddits, get_hot_posts, search_subreddits, get_post_comments. Verify: get_my_identity.

### Business & Events (3)
- **eventbrite** - Eventbrite API v3 (www.eventbriteapi.com). Tools: get_current_user, list_events, get_event, list_event_attendees, create_event. Verify: get_current_user.
- **miro** - Miro REST API v2 (api.miro.com). Tools: get_current_user, list_boards, get_board, create_board, create_sticky_note. Verify: get_current_user (uses /v1/oauth-token).
- **canva** - Canva Connect API v1 (api.canva.com/rest/v1). Tools: get_current_user, list_designs, get_design, create_design, export_design, list_assets. Verify: get_current_user.

## Skipped

### Intentionally excluded from the candidate list (already exist as non-OAuth connectors)
- slack, notion, discord, hubspot, asana, figma, calendly, monday, mailchimp, xero, quickbooks, freshbooks, todoist, trello

### Evaluated and skipped
- **salesforce** - Requires a per-instance base URL (mydomain.my.salesforce.com) that changes per org. The OAuth response returns the instance URL, but modeling this cleanly with base_url_secret (like Jira) is possible but would need a different UX pattern. Skipping for this oauth-only batch since it adds complexity.
- **linkedin** - Heavily approval-walled Personal API. Most endpoints require V2 special access or partner program approval. No reliable standard-read API for an individual user.
- **twitter (X)** - Free tier (Basic) offers read-only access; write/posting requires a paid Pro tier at $100-200/mo. Not suitable for an OOTB connector.
- **facebook / instagram** - The Graph API requires app review and page management permissions. No simple user-as-self API that works without review.
- **tiktok** - Requires business account and approval. Not usable as a standard OOTB connector.

## Endpoint confidence notes

- All Google endpoints verified against official Google API documentation at developers.google.com.
- All Microsoft Graph endpoints verified against official Microsoft Learn documentation.
- All other endpoints verified against each service's official API reference (links in `docs` field).
- **microsoft-teams list_channels** - The path uses `/v1.0/teams/{team_id}/channels`. The `/v1.0/me/chats` endpoint for list_chats is correct per Microsoft Graph docs.
- **canva** endpoints verified against canva.dev/docs/connect/api-reference. The base_url is `https://api.canva.com/rest/v1`. The `/rest/v1/users/me` endpoint is confirmed; design and asset endpoints inferred from the OpenAPI spec and starter kit.
- **reddit** endpoints verified against reddit.com/dev/api (OAuth-only endpoints). Uses oauth.reddit.com as base_url for authenticated API calls.
- **twitch** requires a `Client-Id` header alongside the Bearer token. The manifest uses `headers` to inject it from the vault secret `CONNECT_TWITCH_CLIENT_ID`.
- **miro** /v1/oauth-token for get_current_user is the documented verify/id endpoint.
- **strava** /api/v3/athlete is the correct auth check endpoint.
