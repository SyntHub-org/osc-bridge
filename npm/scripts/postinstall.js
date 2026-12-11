#!/usr/bin/env node
// Downloads the platform-native `osc-bridge` binary from the project's download server
// (https://synthub.org/downloads/osc-bridge/v<version>/), checks it against the SHA256SUMS published
// in the same folder, and installs it into vendor/. Runs automatically on `npm install`.
//
// File names must stay in sync with .github/workflows/deposit-release.sh. The binary is written to a
// temporary file, then renamed: no partial file ever bears the binary's name.
// OSC_BRIDGE_DOWNLOAD_BASE overrides the base address (tests, mirrors).
"use strict";

const { writeFileSync, mkdirSync, chmodSync, existsSync, rmSync, renameSync } = require("node:fs");
const { join } = require("node:path");
const { createHash } = require("node:crypto");

const pkg = require("../package.json");
const VERSION = pkg.version;
const DEFAULT_BASE = "https://synthub.org/downloads/osc-bridge";
const BASE = (process.env.OSC_BRIDGE_DOWNLOAD_BASE || DEFAULT_BASE).replace(/\/+$/, "");
const ALLOWED_REDIRECT_HOST = "synthub.org";

// `${process.platform}-${process.arch}` -> published file name.
const ASSETS = {
  "linux-x64": "osc-bridge-linux-x86_64",
  "win32-x64": "osc-bridge-windows-x86_64.exe",
};

const FALLBACK =
  "\nFallback, which needs no download server: build from the sources with cargo:\n" +
  "  git clone <the repository> && cd osc-bridge && cargo build --release";

function fail(msg) {
  console.error("[osc-bridge] " + msg);
  process.exit(1);
}

function failDownload(url, cause) {
  fail("download failed for:\n  " + url + "\ncause: " + cause + FALLBACK);
}

if (process.platform === "darwin") {
  fail(
    "macOS is not supported: no binary is published for it.\n" +
      "See the downloads page: https://synthub.org/downloads/osc-bridge" + FALLBACK
  );
}

const key = process.platform + "-" + process.arch;
const asset = ASSETS[key];
if (!asset) {
  fail(
    "no prebuilt binary for platform '" + key + "'.\n" +
      "Covered: linux-x64, win32-x64." + FALLBACK
  );
}

const dir = BASE + "/v" + VERSION + "/";
const ext = process.platform === "win32" ? ".exe" : "";
const vendorDir = join(__dirname, "..", "vendor");
const dest = join(vendorDir, "osc-bridge" + ext);

if (existsSync(dest)) {
  // Already present (e.g. a repeat install) — keep it.
  process.exit(0);
}

function get(url, redirectsLeft) {
  const mod = url.startsWith("http:") ? require("node:http") : require("node:https");
  return new Promise((resolve, reject) => {
    mod
      .get(url, { headers: { "User-Agent": "osc-bridge-npm-postinstall" } }, (res) => {
        if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location) {
          res.resume();
          let next;
          try {
            next = new URL(res.headers.location, url);
          } catch (_) {
            return reject(new Error("redirect to an invalid address: " + res.headers.location));
          }
          if (next.protocol !== "https:" || next.hostname !== ALLOWED_REDIRECT_HOST) {
            return reject(
              new Error("redirect refused (only https://" + ALLOWED_REDIRECT_HOST + " is followed) to " + res.headers.location)
            );
          }
          if (redirectsLeft <= 0) return reject(new Error("too many redirects"));
          return get(next.href, redirectsLeft - 1).then(resolve, reject);
        }
        if (res.statusCode !== 200) {
          res.resume();
          return reject(new Error("HTTP " + res.statusCode));
        }
        const chunks = [];
        res.on("data", (c) => chunks.push(c));
        res.on("end", () => resolve(Buffer.concat(chunks)));
        res.on("error", reject);
      })
      .on("error", reject);
  });
}

function cause(e) {
  const parts = [];
  if (e.code) parts.push(e.code);
  if (e.message) parts.push(e.message);
  return parts.join(" ") || String(e);
}

async function fetchOrFail(url) {
  try {
    return await get(url, 5);
  } catch (e) {
    return failDownload(url, cause(e));
  }
}

async function main() {
  const sumsUrl = dir + "SHA256SUMS";
  const sumsText = (await fetchOrFail(sumsUrl)).toString("utf8");
  let expected = null;
  for (const line of sumsText.split(/\r?\n/)) {
    const m = /^([0-9a-fA-F]{64}) [ *](.+)$/.exec(line);
    if (m && m[2] === asset) expected = m[1].toLowerCase();
  }
  if (!expected) {
    fail("SHA256SUMS at " + sumsUrl + " does not list " + asset + " (or is unreadable); nothing installed." + FALLBACK);
  }

  const binUrl = dir + asset;
  const body = await fetchOrFail(binUrl);
  const actual = createHash("sha256").update(body).digest("hex");
  if (actual !== expected) {
    fail(
      "checksum mismatch for " + binUrl + "\n  published: " + expected + "\n  downloaded: " + actual +
        "\nThe file was discarded; nothing installed." + FALLBACK
    );
  }

  mkdirSync(vendorDir, { recursive: true });
  const part = dest + ".part";
  try {
    writeFileSync(part, body, { mode: 0o755 });
    chmodSync(part, 0o755);
    renameSync(part, dest);
  } catch (e) {
    rmSync(part, { force: true });
    fail("write error: " + e.message);
  }
  console.log("[osc-bridge] installed " + asset + " -> " + dest);
}

main();
