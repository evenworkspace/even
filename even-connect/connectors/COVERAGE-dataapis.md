# Even Connect Connector Coverage: Data APIs

*Generated: July 14, 2026*

## Summary

41 new connector manifests added across 8 batches, covering 6 categories:

| Category | Count | Services |
|---|---|---|
| Crypto / Blockchain | 10 | coinmarketcap, coinapi, cryptocompare, messari, etherscan, blockcypher, blockchair, covalent, moralis, alchemy |
| Sports | 4 | thesportsdb, football-data-org, api-football, sportmonks |
| Entertainment | 7 | tmdb, omdb, lastfm, discogs, genius, ticketmaster, seatgeek |
| Aviation | 5 | aviationstack, aerodatabox, flightaware-aeroapi, amadeus, duffel |
| Environment / Weather | 5 | waqi, openaq, iqair-airvisual, ambeedata, weatherstack |
| Developer / Observability | 10 | axiom, honeybadger, airbrake, appsignal, sematext, baselime, postman, readme-io, uptime-kuma, healthchecks-io |

## Batch Breakdown

| Batch | Files | Commit |
|---|---|---|
| 1 (Crypto) | coinmarketcap, coinapi, cryptocompare, messari, etherscan | f53c3aa |
| 2 (Crypto on-chain) | blockcypher, blockchair, covalent, moralis, alchemy | 0996851 |
| 3 (Sports) | thesportsdb, football-data-org, api-football, sportmonks | 52774ce |
| 4 (Entertainment) | tmdb, omdb, lastfm, discogs, genius, ticketmaster, seatgeek | 1629466 |
| 5 (Aviation) | aviationstack, aerodatabox, flightaware-aeroapi, amadeus, duffel | 292fd80 |
| 6 (Environment) | waqi, openaq, iqair-airvisual, ambeedata, weatherstack | b254666 |
| 7 (Dev/Observability) | axiom, honeybadger, airbrake, appsignal, sematext | 233f881 |
| 8 (Dev/Observability) | baselime, postman, readme-io, uptime-kuma, healthchecks-io | 3d240dd |

## Auth Patterns Used

- **api_key (header, Bearer)**: messari, blockchair, covalent, moralis, alchemy, thesportsdb, api-football, sportmonks, tmdb, lastfm, ticketmaster, seatgeek, aviationstack, aerodatabox, flightaware-aeroapi, amadeus, openaq, iqair-airvisual, ambeedata, axiom, appsignal, readme-io, baselime
- **api_key (header, plain)**: coinmarketcap, etherscan, duffel, waqi, weatherstack
- **api_key (header, custom)**: coinapi, blockcypher, discogs, sematext (apiKey prefix), postman (X-API-Key), healthchecks-io (X-Api-Key)
- **api_key (query)**: cryptocompare, omdb, genius, football-data-org, airbrake
- **basic**: honeybadger, uptime-kuma

## Services Skipped

| Service | Reason |
|---|---|
| coinmarketcap | verify removed because the free-tier API requires a `symbol` or `slug` param on all endpoints |
| coingecko | Already in existing catalog |
| alphavantage | Already in existing catalog |
| finnhub | Already in existing catalog |
| twelvedata | Already in existing catalog |
| polygon-io | Already in existing catalog |
| currencyapi | Already in existing catalog |
| news-api | Already in existing catalog |
| gnews | Already in existing catalog |
| mediastack | Already in existing catalog |
| sentry | Already in existing catalog |
| datadog | Already in existing catalog |
| grafana | Already in existing catalog |
| new-relic | Already in existing catalog |
| rollbar | Already in existing catalog |
| bugsnag | Already in existing catalog |
| honeycomb | Already in existing catalog |
| betterstack | Already in existing catalog |
| pagerduty | Already in existing catalog |
| highlight-io | GraphQL-only API with Firebase session auth; no simple API key pattern fits the schema |
| checkly | Already in existing catalog |
| pingdom | Already in existing catalog |
| cronitor | Already in existing catalog |
| logtail | Now part of Better Stack (already covered) |
| coinbase / kraken / binance | HMAC-signing exchange APIs with no plain key auth; require request signing |
