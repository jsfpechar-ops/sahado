// DESIGN.md and the app must say the same, or the next change starts from a wrong value.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const ROOT = path.join(__dirname, "..", "..");
const read = (f) => fs.readFileSync(path.join(ROOT, f), "utf8");
const css = (f) => read(`pos-app/src/web/static/${f}`);
const doc = read("DESIGN.md");

test("the colours in DESIGN.md are the colours in the app", () => {
  const sales = css("style.css"), settings = css("settings.css");
  const value = (text, token) => (text.match(new RegExp(`${token}:\\s*(#[0-9a-f]+)`)) || [])[1];
  const rows = [...doc.matchAll(/^\| `(--[a-z-]+)` \| `(#[0-9a-f]+)` \| `(#[0-9a-f]+)` \|/gm)];
  assert.ok(rows.length >= 7, "the token table was not found");
  for (const [, token, inSales, inSettings] of rows) {
    assert.equal(value(sales, token), inSales, `${token} in style.css`);
    assert.equal(value(settings, token), inSettings, `${token} in settings.css`);
  }
  const groups = doc.match(/^\| Group buttons 1 to 8 \|(.+)\|$/m)[1].match(/#[0-9a-f]{6}/g);
  assert.equal(groups.length, 8);
  groups.slice(0, 6).forEach((colour, i) => assert.ok(sales.includes(`button:nth-child(6n${i < 5 ? `+${i + 1}` : ""}) { background: ${colour}; }`), `group ${i + 1}`));
  groups.slice(6).forEach((colour, i) => assert.ok(sales.includes(`button:nth-child(${i + 7}) { background: ${colour}; }`), `group ${i + 7}`));
});

test("everything DESIGN.md points to exists, and every agent is led to it", () => {
  for (const [, file] of doc.matchAll(/`(docs\/[\w./-]+\.(?:png|md))`/g)) assert.ok(fs.existsSync(path.join(ROOT, file)), file);
  const js = ["ui-async.js", "settings-ui.js", "motion.js", "app.js", "admin.html"].map(css).join("\n");
  for (const name of ["posAction", "posJson", "posConfirm", "setSay", "setFieldError", "holdFocus", "slideChoice", "toast", "blockTaps"]) {
    assert.ok(doc.includes(name), `${name} is missing in DESIGN.md`);
    assert.match(js, new RegExp(`(function ${name}\\b|window\\.${name} = )`), name);
  }
  assert.match(read("AGENTS.md"), /DESIGN\.md/);
  assert.match(read("CLAUDE.md"), /@DESIGN\.md/);
});
