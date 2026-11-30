# Even Connect Connector Coverage: Fingrowth

*Generated: July 14, 2026*

## Summary

56 new connector manifests added across 7 batches, covering 7 categories:

| Category | Count | Services |
|---|---|---|
| Payments / Fintech | 10 | adyen, braintree, checkout-com, authorize-net, mono, okra, korapay, monnify, budpay, chimoney |
| Data Enrichment | 8 | clearbit, apollo, lusha, peopledatalabs, fullcontact, dropcontact, rocketreach, veriphone |
| Email / Phone Validation | 8 | zerobounce, neverbounce, emailable, kickbox, debounce, mailboxlayer, numverify, veriphone |
| SMS / Voice / Communication | 12 | vonage, plivo, messagebird, telnyx, sinch, infobip, clicksend, textmagic, africastalking, termii, knock, pusher |
| Real-time / Push | 3 | ably, pubnub, pusher |
| Maps / Geocoding | 8 | mapbox, here, tomtom, opencage, geoapify, locationiq, radar, positionstack |
| Weather | 4 | tomorrow-io, visual-crossing, weatherbit, stormglass |
| E-Commerce | 5 | printful, printify, swell, medusa, snipcart |

## Batch Breakdown

| Batch | Files | Commit |
|---|---|---|
| 1 (Payments) | adyen, braintree, checkout-com, authorize-net | 807dff8 |
| 2 (Payments African + Data) | mono, okra, korapay, monnify, budpay, chimoney, clearbit, apollo, lusha | 9598c70 |
| 3 (Data Enrichment + Email) | peopledatalabs, fullcontact, zerobounce, neverbounce, emailable, kickbox, debounce, mailboxlayer | 12fb578 |
| 4 (SMS/Voice) | vonage, plivo, messagebird, telnyx, sinch, infobip, clicksend, textmagic | 70f9642 |
| 5 (African SMS + Maps) | africastalking, termii, pusher, mapbox, here, tomtom, opencage, geoapify | 4f82ace |
| 6 (Maps/Weather/E-com) | locationiq, radar, positionstack, tomorrow-io, visual-crossing, weatherbit, printful, printify | b911bf5 |
| 7 (Final misc) | ably, pubnub, stormglass, swell, dropcontact, rocketreach, knock, medusa, numverify, veriphone, snipcart | 798bf3d |

## Auth Patterns Used

- **api_key (header, Bearer)**: clearbit, apollo, lusha, peopledatalabs, fullcontact, mono, okra, korapay, budpay, chimoney, telnyx, infobip, africa talking, knock, printful, printify, swell, medusa, snipcart, dropcontact, rocketreach
- **api_key (header, plain)**: checkout-com, radar, stormglass
- **api_key (header, custom)**: kickbox, snov, messagebird (AccessKey), abstractapi
- **api_key (query)**: openweather-style: zerobounce, neverbounce, emailable, debounce, mailboxlayer, mapbox, here, tomtom, opencage, geoapify, locationiq, positionstack, tomorrow-io, visual-crossing, weatherbit, numverify, veriphone, termii
- **api_key (path, telegram-style)**: pusher, pubnub
- **basic**: braintree, mailgun-style: plivo, sinch, clicksend, textmagic, africastalking, ably, swell
- **multi**: authorize-net, vonage, monnify, pusher, pubnub, trello-style

## Services Skipped

| Service | Reason |
|---|---|
| dwolla | OAuth2 client_credentials flow; does not fit api_key/basic/multi patterns without a token exchange step |
| plaid | Every API call is POST with client_id+secret in request body; no cheap GET verify possible |
| snov | Uses User ID + Secret exchanged via token endpoint; does not fit auth patterns |
| truelayer | Complex OAuth2 for open banking; needs interactive redirect flow |
| abstractapi | Multiple base URLs per service (emailvalidation. vs phonevalidation.) not supported by single base_url |
| Authorize.Net | Requires XML/SOAP-style request bodies; API surface is POST-only |
| adyen | verify removed because all cheap GET endpoints require merchant account context |
