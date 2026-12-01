#!/usr/bin/env node
// Cross-platform shim — delegates to the Rust binary if present, else `cargo run`.
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const exe = process.platform === "win32" ? ".exe" : "";
const home = process.env.HOME || process.env.USERPROFILE || "";
const candidates = [
  path.join(home, ".local", "bin", "kryptondb" + exe),
  path.join(process.env.LOCALAPPDATA || "", "kryptondb", "kryptondb" + exe),
  path.join(process.cwd(), "target", "release", "kryptondb" + exe),
  path.join(__dirname, "..", "target", "release", "kryptondb" + exe),
];
const bin = candidates.find((p) => existsSync(p));
const args = process.argv.slice(2);
const cmd = bin ? [bin, ...args] : ["cargo", "run", "--release", "-p", "kryptondb-cli", "--", ...args];
const [c, a] = cmd;
execFile(c, a, { stdio: "inherit" }, (err) => {
  if (err) process.exit(err.status ?? 1);
});
