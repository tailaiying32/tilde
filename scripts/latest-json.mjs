// Writes `latest.json`, what installed apps read to learn of a new version
// (the Tauri updater's format), with one platform's update in it. The Mac and
// Windows builds are made on different machines and each adds its own entry:
// given the release's current `latest.json` for the same version, its other
// platforms and notes are kept.
//
//   node scripts/latest-json.mjs <out> <version> <notes> <platform> <signature file> <url> [current latest.json]
import fs from "node:fs";

const [out, version, notes, platform, sigFile, url, current] = process.argv.slice(2);
if (!url) {
  console.error("usage: latest-json.mjs <out> <version> <notes> <platform> <signature file> <url> [current]");
  process.exit(2);
}

// The update must be signed with the key whose public half installed apps
// hold (tauri.conf.json), or no app will install it. Both carry the key's id:
// bytes 2..10 of the inner minisign data.
const keyId = (text) => {
  const lines = Buffer.from(text.trim(), "base64").toString("utf8").split("\n");
  return Buffer.from(lines[1].trim(), "base64").subarray(2, 10).toString("hex");
};
const conf = JSON.parse(fs.readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
const signature = fs.readFileSync(sigFile, "utf8").trim();
const expected = keyId(conf.plugins.updater.pubkey);
let signedBy = "unreadable";
try {
  signedBy = keyId(signature);
} catch {
  // Not a signature at all: refused below.
}
if (signedBy !== expected) {
  console.error(`latest-json: ${sigFile} is signed by key ${signedBy}, but apps expect key ${expected} (tauri.conf.json). Wrong update key?`);
  process.exit(1);
}

let kept = null;
if (current && fs.existsSync(current)) {
  try {
    const old = JSON.parse(fs.readFileSync(current, "utf8"));
    if (old.version === version) kept = old;
  } catch {
    // Unreadable: start again with only this platform.
  }
}

const platforms = { ...(kept?.platforms ?? {}) };
platforms[platform] = { signature, url };
const latest = { version, notes: kept?.notes ?? notes, pub_date: new Date().toISOString(), platforms };
fs.writeFileSync(out, JSON.stringify(latest, null, 2) + "\n");
console.log(`latest.json: ${Object.keys(platforms).sort().join(", ")}`);
