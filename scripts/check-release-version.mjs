import { readFileSync } from "node:fs";

const root = new URL("../", import.meta.url);
const read = (path) => readFileSync(new URL(path, root), "utf8");
const pkg = JSON.parse(read("package.json"));
const packageLock = JSON.parse(read("package-lock.json"));
const tauri = JSON.parse(read("src-tauri/tauri.conf.json"));
const cargo = read("src-tauri/Cargo.toml");
const cargoLock = read("src-tauri/Cargo.lock");
const cargoVersion = cargo.match(/^version\s*=\s*"([^"]+)"/m)?.[1];
const cargoLockVersion = cargoLock.match(
  /\[\[package\]\]\s+name = "app"\s+version = "([^"]+)"/m,
)?.[1];
const versions = {
  package: pkg.version,
  packageLock: packageLock.version,
  packageLockRoot: packageLock.packages?.[""]?.version,
  tauri: tauri.version,
  cargo: cargoVersion,
  cargoLock: cargoLockVersion,
};

if (!versions.package || !versions.tauri || !versions.cargo) {
  throw new Error(`Could not read every release version: ${JSON.stringify(versions)}`);
}
if (new Set(Object.values(versions)).size !== 1) {
  throw new Error(`Release versions differ: ${JSON.stringify(versions)}`);
}
if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(versions.package)) {
  throw new Error(`Invalid release version: ${versions.package}`);
}

const tag = process.argv[2] || process.env.GITHUB_REF_NAME || "";
const isTag = process.env.GITHUB_REF_TYPE === "tag" || process.argv[2];
if (isTag && tag !== `v${versions.package}`) {
  throw new Error(`Tag ${tag} does not match application version v${versions.package}`);
}

const rootKey = read("config/even-policy-root.txt").trim();
if (!/^ed25519:[0-9a-f]{64}$/.test(rootKey)) {
  throw new Error("The compiled policy root is missing or malformed.");
}

console.log(`release inputs consistent: v${versions.package}`);
