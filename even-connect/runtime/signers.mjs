// Named signers for the "signed" auth kind. Each receives
// { manifest, tool, method, url (URL), headers (obj), bodyParams (obj),
//   secrets (resolved secret obj), connectParams (obj) }
// and may mutate url, headers, bodyParams in place.
// Returns optional { bodyOverride (string), contentType (string) }
// to completely replace the serialized body.

import { createHmac, createHash } from "node:crypto";

// ---------- token / host cache (in-memory, shared across calls) ----------
const cache = new Map(); // key -> { value, expiresAt }
function cached(key) {
  const e = cache.get(key);
  if (!e) return null;
  if (e.expiresAt && Date.now() >= e.expiresAt) { cache.delete(key); return null; }
  return e.value;
}
function setCache(key, value, ttlMs) {
  cache.set(key, { value, expiresAt: ttlMs ? Date.now() + ttlMs : 0 });
}
function cacheKey(manifestId, ...parts) {
  return [manifestId, ...parts].join(":");
}

// ---------- pusher ----------
// https://pusher.com/docs/channels/library_auth_reference/rest-api/
// POST /apps/{app_id}/events on https://api-{cluster}.pusher.com
// Query: auth_key, auth_timestamp (unix), auth_version=1.0, body_md5 (hex)
// Signature: HMAC-SHA256("POST\n/apps/{app_id}/events\n<sorted query string without auth_signature>")

export async function signPusher({ method, url, headers, bodyParams, secrets, connectParams }) {
  const key = secrets.PUSHER_KEY;
  const secret = secrets.PUSHER_SECRET;
  if (!key || !secret) throw new Error("pusher: PUSHER_KEY and PUSHER_SECRET required");

  // Derive host from cluster connect_param (default "us2")
  const cluster = connectParams?.cluster || "us2";
  url.hostname = `api-${cluster}.pusher.com`;

  const timestamp = String(Math.floor(Date.now() / 1000));

  url.searchParams.set("auth_key", key);
  url.searchParams.set("auth_timestamp", timestamp);
  url.searchParams.set("auth_version", "1.0");

  let bodyStr = null;
  if (bodyParams && Object.keys(bodyParams).length) {
    bodyStr = JSON.stringify(bodyParams);
    const md5 = createHash("md5").update(bodyStr).digest("hex");
    url.searchParams.set("body_md5", md5);
  }

  // Build canonical query string (keys sorted, no auth_signature)
  const pairs = [...url.searchParams.entries()]
    .filter(([k]) => k !== "auth_signature")
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`);

  const queryStr = pairs.join("&");
  const signStr = `${method}\n${url.pathname}\n${queryStr}`;
  const sig = createHmac("sha256", secret).update(signStr).digest("hex");
  url.searchParams.set("auth_signature", sig);

  if (bodyStr) return { bodyOverride: bodyStr };
}

// ---------- transloadit ----------
// POST https://api2.transloadit.com/assemblies
// JSON body: { params: "<JSON string of {auth:{key,expires},...}>",
//              signature: "sha384:<HMAC-SHA384 hex>" }
// Expires: ISO UTC "+5 minutes"

export async function signTransloadit({ bodyParams, secrets }) {
  const key = secrets.TRANSLOADIT_KEY;
  const secret = secrets.TRANSLOADIT_SECRET;
  if (!key || !secret) throw new Error("transloadit: TRANSLOADIT_KEY and TRANSLOADIT_SECRET required");

  const expires = new Date(Date.now() + 5 * 60 * 1000).toISOString().replace(/\.\d{3}Z$/, "Z");
  const authPayload = { auth: { key, expires } };
  const paramsStr = JSON.stringify({ ...authPayload, ...bodyParams });
  const hmac = createHmac("sha384", secret).update(paramsStr).digest("hex");
  const signature = `sha384:${hmac}`;

  // Clear and replace bodyParams
  for (const k of Object.keys(bodyParams)) delete bodyParams[k];
  bodyParams.params = paramsStr;
  bodyParams.signature = signature;
}

// ---------- tuya ----------
// https://developer.tuya.com/en/docs/cloud/api-overview
// Headers: client_id, sign, t (unix ms), sign_method=HMAC-SHA256, access_token ("" or token)
// Token: GET /v1.0/token?grant_type=1
// sign = uppercase hex(HMAC-SHA256(secret, client_id + access_token + t + stringToSign))
// stringToSign = method + "\n" + sha256(body) + "\n" + headersStr + "\n" + path
// headersStr = sorted lowercase header keys: "client_id:t\nsign_method:HMAC-SHA256\nt:<t>\n"

// Tuya v2 signing (docs "Sign requests"): the HMAC input is
//   client_id + access_token(optional) + t + nonce + stringToSign
// where stringToSign = METHOD \n sha256(body) \n <signature-headers> \n <path+sorted query>.
// We send no Signature-Headers, so the headers block is EMPTY, we use an empty
// nonce (allowed), and access_token is concatenated into the prefix, never
// signed as a header. The url part must keep the query string (sorted).
function tuyaSign(secret, clientId, accessToken, t, method, bodySha256, urlPart) {
  const stringToSign = `${method}\n${bodySha256}\n\n${urlPart}`;
  const signStr = `${clientId}${accessToken || ""}${t}${stringToSign}`;
  return createHmac("sha256", secret).update(signStr).digest("hex").toUpperCase();
}

function tuyaSortedUrl(pathname, searchParams) {
  const pairs = [...searchParams.entries()].sort(([a], [b]) => a.localeCompare(b));
  if (!pairs.length) return pathname;
  return `${pathname}?${pairs.map(([k, v]) => `${k}=${v}`).join("&")}`;
}

async function tuyaFetchToken(clientId, secret, baseHost, protocol) {
  const path = "/v1.0/token?grant_type=1";
  const t = String(Date.now());
  const bodySha256 = createHash("sha256").update("").digest("hex");
  const sign = tuyaSign(secret, clientId, "", t, "GET", bodySha256, path);

  const url = `${protocol}//${baseHost}${path}`;
  const res = await fetch(url, {
    headers: {
      client_id: clientId,
      sign,
      sign_method: "HMAC-SHA256",
      t,
      access_token: "",
    },
  });
  const data = await res.json();
  if (!data.success || !data.result) throw new Error(`tuya token error: ${JSON.stringify(data)}`);
  const accessToken = data.result.access_token;
  const expire = (data.result.expire || 7200) * 1000;
  return { accessToken, expire };
}

export async function signTuya({ method, url, headers, bodyParams, secrets, connectParams }) {
  const clientId = secrets.TUYA_CLIENT_ID;
  const secret = secrets.TUYA_CLIENT_SECRET;
  if (!clientId || !secret) throw new Error("tuya: TUYA_CLIENT_ID and TUYA_CLIENT_SECRET required");

  // Derive host from connect_param region or base
  const region = connectParams?.region || connectParams?.base || "tuyaeu";
  const hostMap = {
    tuyaeu: "openapi.tuyaeu.com",
    tuyaus: "openapi.tuyaus.com",
    tuyacn: "openapi.tuyacn.com",
    tuyain: "openapi.tuyain.com",
    eu: "openapi.tuyaeu.com",
    us: "openapi.tuyaus.com",
    cn: "openapi.tuyacn.com",
    in: "openapi.tuyain.com",
  };
  const baseHost = hostMap[region] || region; // allow raw host override
  if (baseHost.includes(":")) {
    url.hostname = baseHost.split(":")[0];
    url.port = baseHost.split(":")[1];
  } else {
    url.hostname = baseHost;
  }

  // Cache key: service id + client id fingerprint
  const ckey = cacheKey("tuya", clientId.slice(0, 8));
  let accessToken = cached(ckey);

  // Token request or cached token
  if (!accessToken) {
    const tok = await tuyaFetchToken(clientId, secret, baseHost, url.protocol);
    accessToken = tok.accessToken;
    setCache(ckey, accessToken, tok.expire);
  }

  let body = "";
  if (bodyParams && Object.keys(bodyParams).length) {
    body = JSON.stringify(bodyParams);
  }

  const t = String(Date.now());
  const bodySha256 = createHash("sha256").update(body).digest("hex");
  const urlPart = tuyaSortedUrl(url.pathname, url.searchParams);
  const sign = tuyaSign(secret, clientId, accessToken, t, method, bodySha256, urlPart);

  headers["client_id"] = clientId;
  headers["sign"] = sign;
  headers["sign_method"] = "HMAC-SHA256";
  headers["t"] = t;
  headers["access_token"] = accessToken;

  if (body) return { bodyOverride: body };
}

// ---------- uptimerobot ----------
// v2 API: all POST, form-encoded, with api_key in body + format=json

export async function signUptimeRobot({ bodyParams, secrets }) {
  const apiKey = secrets.UPTIMEROBOT_API_KEY;
  if (!apiKey) throw new Error("uptimerobot: UPTIMEROBOT_API_KEY required");

  bodyParams.api_key = apiKey;
  bodyParams.format = "json";
}

// ---------- pinecone ----------
// Control-plane: https://api.pinecone.io (list_indexes, get_index, etc.)
// Data-plane: https://{index_host} (describe_index_stats, query, etc.)
// Host lookup: GET https://api.pinecone.io/indexes/{index_name} (Api-Key header)
// Cached per index name.

export async function signPinecone({ url, headers, bodyParams, secrets, connectParams }) {
  const apiKey = secrets.PINECONE_API_KEY;
  if (!apiKey) throw new Error("pinecone: PINECONE_API_KEY required");

  headers["Api-Key"] = apiKey;

  // Control-plane paths: /indexes, /collections (stay on api.pinecone.io)
  const path = url.pathname;
  const controlPlane = path.startsWith("/indexes") || path.startsWith("/collections");

  if (!controlPlane) {
    // Data-plane: resolve index host
    const indexName = bodyParams?.index_name || connectParams?.index_name;
    if (!indexName) throw new Error("pinecone: data-plane calls need index_name param or connect_param");

    let host = cached(cacheKey("pinecone-host", indexName));
    if (!host) {
      const ctrlOrigin = url.origin;
      const lookupUrl = `${ctrlOrigin}/indexes/${encodeURIComponent(indexName)}`;
      const res = await fetch(lookupUrl, { headers: { "Api-Key": apiKey } });
      if (!res.ok) {
        const text = await res.text();
        throw new Error(`pinecone: index lookup failed for ${indexName}: HTTP ${res.status} ${text}`);
      }
      const data = await res.json();
      host = data.host;
      if (!host) throw new Error(`pinecone: no host field in index response for ${indexName}`);
      setCache(cacheKey("pinecone-host", indexName), host, 300_000); // 5 min TTL
    }
    if (host.includes(":")) {
      url.hostname = host.split(":")[0];
      url.port = host.split(":")[1];
    } else {
      url.hostname = host;
    }

    // Remove index_name from bodyParams (not sent to data-plane API)
    delete bodyParams.index_name;
  }
}
