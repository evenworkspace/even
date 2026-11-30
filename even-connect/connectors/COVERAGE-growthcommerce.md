# Growth & Commerce Connector Coverage

## Summary

- **Started from:** 72 existing manifests
- **Current total:** 126 manifests (54 new)
- **Categories covered:**
  - MARKETING/EMAIL/CRM: 10 connectors (mailchimp, activecampaign, brevo, mailjet, sparkpost, drip, iterable, braze, customerio, mixpanel)
  - ANALYTICS: 6 connectors (mixpanel, amplitude, heap, june, umami, pirsch)
  - COMMERCE: 6 connectors (woocommerce, bigcommerce, ecwid, gumroad, square, paypal)
  - FINANCE/ACCOUNTING: 4 connectors (xero, quickbooks, freshbooks, paypal)
  - AI: 1 connector (openai - updated from existing)

## New connectors by batch

### Batch 1 — Marketing/Email
- mailchimp (api_key header, datacenter base_url)
- activecampaign (api_key header)
- brevo (api_key header)
- mailjet (basic auth)
- sparkpost (api_key header)

### Batch 2 — Marketing/Email + Analytics
- drip (api_key header)
- iterable (api_key header)
- braze (multi: api_key header + base_url_secret)
- customerio (api_key header)
- mixpanel (basic auth, service account)

### Batch 3 — Analytics
- amplitude (basic auth, api+secret key)
- heap (api_key header Bearer)
- june (api_key header Basic)
- umami (api_key header x-umami-api-key)
- pirsch (api_key header Bearer)

### Batch 4 — Commerce
- woocommerce (basic auth + base_url_secret)
- bigcommerce (api_key header X-Auth-Token + base_url_secret)
- ecwid (api_key header Bearer + base_url_secret)
- gumroad (api_key header Bearer)
- square (api_key header Bearer)

### Batch 5 — Finance + AI
- xero (oauth2)
- quickbooks (oauth2 + base_url_secret)
- freshbooks (oauth2)
- paypal (oauth2)
- openai (api_key header Bearer - updated existing)

## Auth style distribution (new)
- api_key header: 18
- basic auth: 3
- multi (combo): 1
- oauth2: 4
- base_url_secret: 5

## Notable patterns established
- `base_url_secret` with `base_url_hint` for per-instance SaaS (bigcommerce, ecwid, woocommerce, quickbooks)
- `oauth` top-level key for OAuth-only services (xero, quickbooks, freshbooks, paypal)
- `multi` auth for services needing 2+ credentials in different locations (braze)
- `verify.tool` must reference a GET endpoint with no required params
