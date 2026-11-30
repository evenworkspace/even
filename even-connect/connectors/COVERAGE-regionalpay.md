# Regional payments & messaging coverage

## Summary

25 new connectors across Latin America, Southeast Asia, India, Africa, and Europe. Every endpoint verified against official API docs. All pass schema validation.

## Added connectors by region

### Latin America (7)
| Connector | Country | Auth | Notes |
|-----------|---------|------|-------|
| mercadopago | Brazil/Argentina | Bearer token | Market leader across LatAm |
| conekta | Mexico | Bearer token | Custom Accept headers documented |
| openpay | Mexico | HTTP Basic (merchant_id + private_key) | merchant_id in path too |
| culqi | Peru | Bearer token | Amounts in smallest currency unit |
| pagarme | Brazil | Bearer token | V5 API at core/v5 |
| asaas | Brazil | access_token header | Pix QR code support |
| iugu | Brazil | HTTP Basic (token as user) | Also supports Bearer format |

### Southeast Asia (3)
| Connector | Country | Auth | Notes |
|-----------|---------|------|-------|
| xendit | Indonesia/PH | HTTP Basic (key as user) | V3 payment requests API |
| midtrans | Indonesia | HTTP Basic (server key) | Snap checkout token |
| paymongo | Philippines | HTTP Basic (secret key) | Payment intents + checkout sessions |

### India (3)
| Connector | Country | Auth | Notes |
|-----------|---------|------|-------|
| cashfree | India | Multi (client-id + client-secret) | PG orders API |
| instamojo | India | Multi (X-Api-Key + X-Auth-Token) | Payment requests + links |
| juspay | India | HTTP Basic (API key) | Orders + refunds API |

### Africa Payments (7)
| Connector | Region | Auth | Notes |
|-----------|--------|------|-------|
| fincra | Nigeria/Africa | Multi (api-key + x-pub-key) | Checkouts + payouts |
| maplerad | Africa | Bearer token | Has /ping health endpoint |
| thepeer | Nigeria | x-api-key header | Send + direct debit channels |
| anchor | Nigeria/Africa | x-anchor-key header | NIP transfers + virtual accounts |
| seerbit | Nigeria | Bearer token | Token exchange from public+secret key |
| yoco | South Africa | Bearer token | POS + online payments |
| squad | Nigeria | Bearer token | Checkout + bank transfers |

### Europe (3)
| Connector | Region | Auth | Notes |
|-----------|--------|------|-------|
| sumup | EU/Global | Bearer token | Checkouts + payouts |
| mangopay | EU | HTTP Basic (client_id + passphrase) | Wallet marketplace platform |
| klarna | EU | HTTP Basic (EID + shared secret) | Payments + credit sessions |

### Africa SMS (2)
| Connector | Region | Auth | Notes |
|-----------|--------|------|-------|
| sendchamp | Nigeria/Africa | Bearer token | SMS + OTP + email |
| bulksmsnigeria | Nigeria | Bearer token | Bulk SMS + delivery reports |

## Services skipped (with reasons)

| Service | Reason |
|---------|--------|
| dLocal | HMAC-SHA256 signature required on every request |
| EBANX | JWS/HMAC signing required |
| DOKU | HMAC-SHA512 symmetric signature required |
| 2C2P | HMAC JWT signing required |
| PayU India | SHA-512 hash signing on every request |
| PhonePe | SHA-256 HMAC (X-VERIFY) header required |
| Easebuzz | SHA-512 hash signing required |
| CCAvenue | AES-256-CBC encrypted form parameters |
| Paga | SHA-512 HMAC on every + IP whitelisting |
| DPO Group | XML/SOAP with encryption key checksums |
| Remita | OAuth2 + JWT Bearer token |
| Nomba | OAuth2 client_credentials + IP whitelist |
| Wompi | Docs page returned 403/timeout |
| Epayco | Docs page returned 403/timeout |
| Viva Wallet | Docs site consistently timed out |
| Dragonpay | Developer portal inaccessible (generic landing only) |
| mNotify | All doc URLs unreachable |
| Bloc | Docs unreachable |
| eBulkSMS | Non-standard auth (username+apikey in request body) |
| HollaTags | Non-standard auth (username+password in POST body form data) |
| CashRamp | GraphQL-only API (single endpoint) |

## Verification

All 25 manifests pass `node even-connect/tools/validate.mjs` (426 total, all valid).
