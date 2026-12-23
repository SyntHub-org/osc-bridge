# Fabricated inputs of the tests of synth-mboot

No file here holds anything of a maker or of a firmware: the bytes are computed by a formula.

- `memory-v15.sparse`: a 1 MiB memory whose app names `FM-1_015`. Each non-blank sector is `address u32, length u32, bytes` (little-endian); the rest is 0xFF.
- `*.fwsc`: packages with a `flash.bin` of 0x6000 bytes, some with resources. `other-key.fwsc` is built for the chip key 0x1234.

## How the reference images were produced

The generator below ran under node, beside `lib/formats.js` and `lib/unit.js` of the web page of M-Flasher at 500cb94 (MIT) and the two stage packages of its `web/assets/`: `node gen.mjs <this folder>`. It writes these files and prints, for each job, the length and SHA-256 of `packageImage(plan.target, max(plan.size, 0x5000))`, the plan being that of `planFirmware` (or `planRestore` for the return, on the memory the install of `plain.fwsc` leaves). The printed sums are the constants of `src/tests/mod.rs`.

```js
import { writeFileSync, readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { BOOT_AREA, crc16, enc, packageImage, parsePackage } from "./lib/formats.js";
import { CHIP_KEY, FM1, analyse, planFirmware, planRestore } from "./lib/unit.js";

const out = process.argv[2];
const sha = (d) => createHash("sha256").update(d).digest("hex");
const le = (b, at, v, n) => { for (let i = 0; i < n; i++) b[at + i] = (v >>> (8 * i)) & 0xff; };
const text = (b, at, s) => b.set(new TextEncoder().encode(s), at);
// deterministic filler: no content of any maker or firmware
const noise = (n, seed) => Uint8Array.from({ length: n }, (_, i) => (i * 31 + seed * 7 + (i >> 8)) % 251);

function record({ addr, len, attr, name, data }) {
  const e = new Uint8Array(32);
  le(e, 2, data ? crc16(data) : 0, 2); le(e, 4, addr, 4); le(e, 8, len, 4); e[12] = attr; text(e, 16, name);
  le(e, 0, crc16(e.subarray(2)), 2);
  return e;
}

/** A flash image of `size` bytes: a boot area with its table, and an app area whose app.bin names `identity`. */
function flashImage({ size, identity, regions, key = CHIP_KEY, seed }) {
  const f = new Uint8Array(size).fill(0xff);
  const boot = noise(0x100, seed);
  f.set(noise(0x1000, 99), 0x1000);
  const head = new Uint8Array(32); text(head, 4, "0.01"); text(head, 16, "FABRICATED");
  le(head, 0, crc16(head.subarray(2)), 2);
  f.set(enc(head, 0xffff), 0);
  f.set(enc(record({ addr: 0xa0, len: boot.length, attr: 0x82, name: "uboot.boot", data: boot }), 0xffff), 0x20);
  f.set(enc(boot.subarray(0, 16), 0xffff), 0xa0);
  f.set(enc(boot.subarray(16), 0xffff), 0xb0);
  const app = noise(0x800, seed + 1);
  text(app, 0x100, identity + "\0");
  const area = new Uint8Array(0x1000).fill(0xff);
  const table = [record({ addr: 0x200, len: app.length, attr: 0x82, name: "app.bin", data: app }),
    ...regions.map(([name, addr, len]) => record({ addr, len, attr: 0x12, name }))];
  table.forEach((e, i) => area.set(e, 32 * i));
  area.set(app, 0x200);
  for (let a = 0; a < area.length; a += 32) f.set(enc(area.subarray(a, a + 32), key ^ ((a >>> 2) & 0xffff)), BOOT_AREA + a);
  return f;
}

/** A .fwsc: its identity in the 48th bytes of the first 20 blocks, flash.bin of type 0, resources of type 101. */
function pack(identity, flash, resources = []) {
  const files = [{ type: 0, name: "flash.bin", data: flash, addr: 0 },
    ...resources.map(([name, addr, data]) => ({ type: 101, name, addr, data }))];
  let at = 0x400;
  for (const f of files) { f.at = at; at += f.data.length; }
  const image = new Uint8Array(at).fill(0xff, 0, 0x400);
  const list = new Uint8Array(0x50 * files.length);
  files.forEach((f, i) => {
    const e = new Uint8Array(0x50);
    le(e, 0, f.type, 2); le(e, 4, crc16(f.data), 2); le(e, 8, f.at, 4); le(e, 12, f.data.length, 4);
    le(e, 0x14, f.addr, 4); text(e, 0x40, f.name);
    list.set(enc(e, 0xffff), 0x50 * i);
    image.set(f.data, f.at);
  });
  const head = new Uint8Array(0x40);
  le(head, 2, crc16(list), 2); le(head, 4, at, 4); le(head, 8, files.length, 2); le(head, 0, crc16(head.subarray(2)), 2);
  image.set(enc(head, 0xffff), 0);
  image.set(list, 0x40);
  const blocks = 20;
  const raw = new Uint8Array(image.length + blocks);
  for (let i = 0; i < blocks; i++) {
    raw.set(image.subarray(i * 47, (i + 1) * 47), i * 48);
    raw[i * 48 + 47] = i < identity.length ? (identity.charCodeAt(i) + i + 1) & 0xff : 0x7d;
  }
  raw.set(image.subarray(blocks * 47), blocks * 48);
  const back = parsePackage(raw);
  if (back.identity !== identity || sha(back.image) !== sha(image)) throw new Error("bad package " + identity);
  return raw;
}

const REGIONS = [["VM", 0x93000, 0x4000], ["BTIF", 0xe9000, 0x1000], ["USR", 0xea000, 0x12000]];
const firmware = (identity, more = {}) => flashImage({ size: 0x6000, identity, regions: REGIONS, seed: 5, ...more });

const memory = new Uint8Array(0x100000).fill(0xff);
memory.set(flashImage({ size: 0xa000, identity: "FM-1_015", regions: REGIONS, seed: 1 }));
memory.set(noise(0x1800, 11), 0x8000);
memory.set(noise(0x3000, 13), 0x93000);
memory.set(noise(0x800, 17), 0xea000);
memory.set(noise(6, 19), 0xff000);

const bank = noise(0x2000, 23);
const packages = {
  plain: pack("FM-1_016", firmware("FM-1_016")),
  mini: pack("MiniFM_016", firmware("MiniFM_016")),
  elsewhere: pack("FM-1_017", firmware("FM-1_017", { regions: [["VM", 0xba000, 0x4000], REGIONS[1], REGIONS[2]] })),
  "resource-unplaced": pack("FM-1_018", firmware("FM-1_018"), [["wave", 0, noise(0x1000, 29)]]),
  "resource-inside": pack("FM-1_019", firmware("FM-1_019"), [["wave", 0x5000, noise(0x1000, 29)]]),
  "resource-replaces": pack("FM-1_020", firmware("FM-1_020"), [["bank", 0x93000, bank]]),
  "other-key": pack("FM-1_021", firmware("FM-1_021", { key: 0x1234 })),
};

/** Non-blank sectors, each as address u32, length u32, bytes (little-endian); the rest is 0xFF. */
function sparse(d) {
  const parts = [];
  for (let a = 0; a < d.length; a += 0x1000) {
    const s = d.subarray(a, a + 0x1000);
    if (s.every((b) => b === 0xff)) continue;
    const h = new Uint8Array(8); le(h, 0, a, 4); le(h, 4, s.length, 4);
    parts.push(h, s);
  }
  return Buffer.concat(parts);
}

const session = (flash) => ({ flash, key: CHIP_KEY, unitId: "0102030405060708", analysis: analyse(flash, FM1.flashId, CHIP_KEY) });
const image = (plan) => packageImage(plan.target, Math.max(plan.size, BOOT_AREA + 0x1000));
const report = (name, plan) => console.log(name, image(plan).length, sha(image(plan)), JSON.stringify(plan.warnings));

writeFileSync(out + "/memory-v15.sparse", sparse(memory));
for (const [name, raw] of Object.entries(packages)) {
  writeFileSync(out + "/" + name + ".fwsc", raw);
  console.log(name, "sha256", sha(raw));
  if (name !== "other-key") report(name, planFirmware(session(memory), raw));
}
const installed = planFirmware(session(memory), packages.plain).target;
report("return", planRestore(session(installed), memory, null));
for (const k of ["stage-fm1", "stage-fm1-listed"]) {
  const i = parsePackage(new Uint8Array(readFileSync("./" + k + ".fwsc"))).image;
  const h = enc(i.subarray(0, 0x40), 0xffff);
  console.log(k, i.length, sha(i), "header size", h[4] | (h[5] << 8) | (h[6] << 16));
}
```
