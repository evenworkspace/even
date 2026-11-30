import { generateKeyPairSync } from "node:crypto";

const { privateKey, publicKey } = generateKeyPairSync("ed25519");
const pkcs8 = privateKey.export({ format: "der", type: "pkcs8" });
const spki = publicKey.export({ format: "der", type: "spki" });
// An Ed25519 SubjectPublicKeyInfo DER value ends with the raw 32-byte public key.
const rawPublicKey = spki.subarray(spki.length - 32);

process.stdout.write(`EVEN_POLICY_SIGNING_KEY=${pkcs8.toString("base64")}\n`);
process.stdout.write(`EVEN_POLICY_SIGNING_PUBLIC_KEY_HEX=${rawPublicKey.toString("hex")}\n`);
