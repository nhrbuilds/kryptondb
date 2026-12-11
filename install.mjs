// KryptonDB cross-platform installer written in Node.js with no dependencies.
// Run with any runtime: node install.mjs | bun install.mjs | yarn node install.mjs
// Usage: node install.mjs [--version v1.1.0] [--dir ~/.local/bin]
// The version defaults to this package's own version; "latest" is explicit.
import { promises as fs, existsSync, readFileSync } from "node:fs";
import path from "node:path";
import os from "node:os";
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";

const REPO = "nhrbuilds/kryptondb";
const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, cur, i, arr) => {
    if (cur.startsWith("--")) acc.push([cur.slice(2), arr[i + 1]]);
    return acc;
  }, []),
);
const plat = process.platform;
const archRaw = process.arch;
const arch = archRaw === "x64" ? "x86_64" : archRaw === "arm64" ? "aarch64" : archRaw;
const osMap = { linux: "linux", darwin: "darwin", win32: "windows" };
const target = `${osMap[plat] || plat}-${arch}`;
if (!osMap[plat]) {
  console.error(`unsupported OS: ${plat}`);
  process.exit(1);
}

const api = `https://api.github.com/repos/${REPO}/releases/latest`;
console.log(`KryptonDB installer (${plat}/${arch} -> ${target})`);

// Default to THIS package's version: `npm i @kryptondb/cli@1.1.0` must install the
// matching binary, not whatever release happens to be newest. "latest" stays
// available explicitly (--version latest).
let tag = args.version || process.env.VERSION;
if (!tag) {
  tag = JSON.parse(readFileSync(new URL("./package.json", import.meta.url))).version;
}
if (tag === "latest") {
  const r = await fetch(api, { headers: { Accept: "application/vnd.github+json" } });
  if (!r.ok) throw new Error(`GitHub API ${r.status}: ${await r.text()}`);
  tag = (await r.json()).tag_name;
}

const asset =
  plat === "win32"
    ? `kryptondb-${tag.replace(/^v/, "")}-${target}.zip`
    : `kryptondb-${tag.replace(/^v/, "")}-${target}.tar.gz`;
const url = `https://github.com/${REPO}/releases/download/${tag}/${asset}`;

const installBin = args.dir || process.env.INSTALL_BIN || path.join(os.homedir(), ".local", "bin");
await fs.mkdir(installBin, { recursive: true });

const tmp = await fs.mkdtemp(path.join(os.tmpdir(), "kryptondb-"));
const archive = path.join(tmp, asset);
console.log(`fetch ${url}`);
const dl = await fetch(url);
if (!dl.ok) throw new Error(`download ${dl.status}: ${await dl.text()}`);
const bytes = new Uint8Array(await dl.arrayBuffer());

// Verify the release checksum before executing anything from the archive.
console.log(`fetch ${url}.sha256`);
const sum = await fetch(`${url}.sha256`);
if (!sum.ok) {
  throw new Error(
    `checksum download ${sum.status}: refusing to install an unverified binary`,
  );
}
const expected = (await sum.text()).trim().split(/\s+/)[0].toLowerCase();
if (!/^[0-9a-f]{64}$/.test(expected)) {
  throw new Error(`malformed checksum file for ${asset}`);
}
const actual = createHash("sha256").update(bytes).digest("hex");
if (actual !== expected) {
  throw new Error(`checksum mismatch for ${asset}: expected ${expected}, got ${actual}`);
}
console.log(`checksum ok (${expected})`);
await fs.writeFile(archive, bytes);

const run = (cmd, argsList) =>
  new Promise((resolve, reject) =>
    execFile(cmd, argsList, (err, stdout) => (err ? reject(err) : resolve(stdout))),
  );

if (plat === "win32") {
  await run("powershell", [
    "-NoProfile",
    "-Command",
    `Expand-Archive -Path '${archive}' -DestinationPath '${tmp}' -Force`,
  ]);
} else {
  await run("tar", ["-xzf", archive, "-C", tmp]);
}

const found = [];
async function find(targetDir) {
  for (const e of await fs.readdir(targetDir, { withFileTypes: true })) {
    const p = path.join(targetDir, e.name);
    if (e.isDirectory()) await find(p);
    if (e.isFile() && (e.name === "kryptondb" || e.name === "kryptondb.exe")) found.push(p);
  }
}
await find(tmp);
if (!found.length) throw new Error("binary not found in archive");

const dest = path.join(installBin, plat === "win32" ? "kryptondb.exe" : "kryptondb");
await fs.copyFile(found[0], dest);
await fs.chmod(dest, 0o755);
console.log(`installed ${dest}`);

// The licence and notice files travel with the binary: the release archive
// carries them, and they are installed beside it.
async function copyDir(from, to) {
  await fs.mkdir(to, { recursive: true });
  for (const entry of await fs.readdir(from, { withFileTypes: true })) {
    const source = path.join(from, entry.name);
    const target = path.join(to, entry.name);
    if (entry.isDirectory()) await copyDir(source, target);
    else await fs.copyFile(source, target);
  }
}
for (const notice of ["LICENSE", "NOTICE"]) {
  const source = path.join(tmp, notice);
  if (existsSync(source)) {
    await fs.copyFile(source, path.join(installBin, notice));
  }
}
const thirdParty = path.join(tmp, "THIRD-PARTY-LICENSES");
if (existsSync(thirdParty)) {
  const thirdPartyDest = path.join(installBin, "THIRD-PARTY-LICENSES");
  // Replace the directory, as install.sh and install.ps1 do: an upgrade
  // must not leave the notice files of the previous version beside a
  // manifest that describes a different set.
  await fs.rm(thirdPartyDest, { recursive: true, force: true });
  await copyDir(thirdParty, thirdPartyDest);
}
console.log("Run: kryptondb run --port 27017 --socket /tmp/kryptondb.sock");
console.log("Run: kryptondb run --port 27017 --socket \\\\.\\pipe\\kryptondb  (Windows)");
