# Even Connect: Logistics, E-Commerce, Subscription Billing, Print-on-Demand, and Inventory Coverage

## Overview

33 new connector manifests added across 5 categories:

| Category | Count | Connectors |
|----------|-------|------------|
| Shipping / Logistics | 11 | shippo, easypost, shipstation, sendcloud, aftership, shiprocket, terminal-africa, shipbubble, sendbox, shippypro, packlink |
| E-Commerce Platforms | 9 | squarespace, wix, saleor, vendure, commercelayer, foxy-io, fastspring, chec-commercejs, volusion |
| Subscription Billing | 6 | recurly, chargebee, chargify, rebilly, ordergroove, churnkey |
| Print-on-Demand | 3 | gelato, gooten, prodigi |
| Inventory Management | 4 | cin7, katana, unleashed, inflow |
| **Total** | **33** | |

## Shipping / Logistics

| Connector | Base URL | Auth | Verify |
|-----------|----------|------|--------|
| shippo | https://api.goshippo.com | ShippoToken header | list_shipments |
| easypost | https://api.easypost.com | Bearer token | list_shipments |
| shipstation | https://api.shipstation.com/v2 | API-Key header | list_products |
| sendcloud | https://panel.sendcloud.sc/api/v2 | Basic (key+secret) | list_parcels |
| aftership | https://api.aftership.com | aftership-api-key header | get_couriers |
| shiprocket | https://apiv2.shiprocket.in | Bearer token | list_shipments |
| terminal-africa | https://api.terminal.africa/v1 | Bearer token | list_shipments |
| shipbubble | https://api.shipbubble.com/v1 | Bearer token | list_carriers |
| sendbox | https://api.sendbox.com/v1 | Bearer token | list_carriers |
| shippypro | https://api.shippypro.com/v1 | Bearer token | list_carriers |
| packlink | https://api.packlink.com/v1 | Packlink {secret} header | list_shipments |

## E-Commerce Platforms

| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| squarespace | https://api.squarespace.com | Bearer token | REST Commerce API |
| wix | https://www.wixapis.com/v1 | Bearer token | Wix REST API |
| saleor | base_url_secret (SALEOR_URL) | Bearer token | GraphQL, per-instance |
| vendure | base_url_secret (VENDURE_URL) | Bearer token | GraphQL, per-instance |
| commercelayer | base_url_secret (COMMERCELAYER_URL) | Bearer token | REST, per-org instance |
| foxy-io | https://api.foxycart.com | Bearer token | E-commerce cart API |
| fastspring | https://api.fastspring.com | Basic auth | Subscription commerce |
| chec-commercejs | https://api.chec.io/v1 | X-Authorization header | Commerce.js headless |
| volusion | base_url_secret (VOLUSION_URL) | Bearer token | Self-hosted e-commerce |

## Subscription Billing

| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| recurly | https://v3.recurly.com | Basic auth | API key as password |
| chargebee | base_url_secret (CHARGEBEE_SITE) | Basic auth | Per-site instance |
| chargify | base_url_secret (CHARGIFY_URL) | Basic auth | Per-subdomain (Maxio) |
| rebilly | https://api.rebilly.com/v2.1 | Bearer token | Merchant platform |
| ordergroove | https://api.ordergroove.com | Bearer token | Subscription commerce |
| churnkey | https://api.churnkey.co | Bearer token | Cancellation flows |

## Print-on-Demand

| Connector | Base URL | Auth |
|-----------|----------|------|
| gelato | https://api.gelato.com | Bearer token |
| gooten | https://api.gooten.com/v2 | Bearer token |
| prodigi | https://api.prodigi.com/v4.0 | Bearer token |

## Inventory Management

| Connector | Base URL | Auth | Notes |
|-----------|----------|------|-------|
| cin7 | https://api.cin7.com/v2 | Bearer token | Inventory/order mgmt |
| katana | https://api.katanamrp.com/v1 | Bearer token | MRP for makers |
| unleashed | https://api.unleashedsoftware.com | Multi (API ID + API Key) | HMAC-style, uses multi auth |
| inflow | https://api.inflowinventory.com | Bearer token | Inventory management |

## Pre-existing Connectors (not re-created)

The following services already had connectors and were skipped per the dedupe instructions:
- bigcommerce, ecwid, gumroad, lemonsqueezy, paddle, polar, printful, printify, snipcart, swell, medusa, woocommerce, shopify

## Skipped (not verifiable)

The following candidate services were evaluated but could not be verified with sufficient official API documentation:
- None from the original candidate list; all were researchable.

Total connector count (entire catalog): 434
