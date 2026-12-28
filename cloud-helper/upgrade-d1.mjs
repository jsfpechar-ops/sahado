#!/usr/bin/env node
// Brings the pos-helper D1 database to the current schema and verifies it. setup.sh and both
// deploy workflows run it before `wrangler deploy`; it is safe to run any number of times.
//   node upgrade-d1.mjs [database-name]     (default: pos-helper-db, remote)
// Needs the wrangler devDependency (npm install) and CLOUDFLARE_API_TOKEN in the environment.
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { upgradeDatabase } from "./src/schema.js";

const here = dirname(fileURLToPath(import.meta.url));
const wrangler = join(here, "node_modules", "wrangler", "bin", "wrangler.js");
const database = process.argv[2] || "pos-helper-db";

function wranglerExecute(extra, options = {}) {
  return execFileSync(process.execPath, [wrangler, "d1", "execute", database, "--remote", "--yes", ...extra], {
    cwd: here,
    encoding: "utf8",
    ...options,
  });
}

function query(sql) {
  const out = wranglerExecute(["--json", "--command", sql]);
  const parsed = JSON.parse(out.slice(out.search(/^\[/m)));
  return parsed[0]?.results ?? [];
}

function exec(statements) {
  if (statements.length === 0) return;
  const dir = mkdtempSync(join(tmpdir(), "d1-upgrade-"));
  const file = join(dir, "upgrade.sql");
  try {
    writeFileSync(file, statements.map((s) => `${s};`).join("\n"));
    wranglerExecute(["--file", file], { stdio: "inherit" });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

try {
  const { added } = await upgradeDatabase({
    query: async (sql) => query(sql),
    exec: async (statements) => exec(statements),
  });
  console.log(`D1 ${database}: schema is current (${added} column(s) added).`);
} catch (e) {
  const detail = [e?.message ?? e, e?.stderr, e?.stdout].filter(Boolean).join("\n");
  console.error(`D1 ${database}: ${detail}`);
  process.exit(1);
}
