// Photographs the main screens, so a change can be looked at and compared with docs/design/.
//   node shots.cjs [folder]         all sizes, both languages
//   node shots.cjs --reference      renews docs/design/ (only when the approved look has changed)
const fs = require("node:fs");
const path = require("node:path");
const { startApp, openCashier } = require("./helpers.cjs");

const reference = process.argv[2] === "--reference";
const out = reference ? path.join(__dirname, "..", "..", "docs", "design") : path.resolve(process.argv[2] || path.join(__dirname, "shots"));
const SIZES = [[1280, 800], [1024, 768], [800, 600], [390, 800]];
const GOODS = [["Tričko bavlněné", 21, "Oblečení"], ["Kalhoty pracovní", 21, "Oblečení"], ["Bunda zimní s kapucí", 21, "Oblečení"], ["Ponožky", 21, "Oblečení"],
  ["Láhev sirup malinový", 12, "Oblečení"], ["Dětská knížka", 0, "Oblečení"], ["Tenisky", 21, "Boty"], ["Hrnec nerezový", 21, "Domácnost"], ["Rohlík", 12, "Jídlo"]];

(async () => {
  fs.mkdirSync(out, { recursive: true });
  const app = await startApp({ scannerMode: "keyboard_wedge" });
  try {
    const { addon } = await app.post("/api/admin/addons", { name: "Záloha láhev", price_czk: "3", vat_rate: 0 });
    const { buttons } = await app.get("/api/admin/buttons");
    const saved = await app.post("/api/admin/buttons", { buttons: buttons.map((b, i) => (GOODS[i]
      ? { ...b, label: GOODS[i][0], vat_rate: GOODS[i][1], group: GOODS[i][2], addon_id: i === 4 ? addon.id : null }
      : { ...b, active: false })) });
    if (saved.status !== 200) throw new Error(JSON.stringify(saved));
    await app.post("/api/admin/barcodes", { code: "8590000000017", label: "Nealkoholické pivo světlé v láhvi 0,5 l", vat_rate: 21, price_czk: "24,90", button_position: 1, addon_id: addon.id });
    await app.post("/api/admin/shop", { name: "Večerka Lan", address: "Hlavní 1, 110 00 Praha", ico: "12345679", dic: "" });

    for (const [width, height] of reference ? [SIZES[0], SIZES[2]] : SIZES) {
      for (const lang of reference ? ["vi"] : ["vi", "cs"]) {
        const c = await openCashier(app, { lang, viewport: { width, height } });
        const { page } = c;
        const shot = async (name) => {
          await page.waitForTimeout(700); // everything at rest
          if (reference && ["goods", "devices"].includes(name)) return;
          if (!reference) return page.screenshot({ path: path.join(out, `${name}-${width}-${lang}.png`) });
          if (width === 1280) return page.screenshot({ path: path.join(out, `${name}.png`) });
          if (name === "sales") return page.screenshot({ path: path.join(out, "sales-800.png") });
        };
        await page.evaluate(() => sessionStorage.setItem("splashSeen", "1"));
        await page.reload();
        await page.waitForSelector("#grid button");
        await page.waitForFunction(() => state.config);
        await c.scan("8590000000017");
        await c.add("399", 1);
        await page.evaluate(() => document.getElementById("toast").classList.add("hidden"));
        await shot("sales");
        await page.click("#btn-pay");
        await shot("payment");
        await page.click("#pay-cancel");
        if (!reference) {
          await page.click("#btn-clear-cart");
          await page.click("#modal-yes");
          await page.evaluate(() => openAutoUpdateCountdown("v0.5.7", 28));
          await shot("auto-update-notice");
          await page.click("#auto-upd-postpone");
          await page.click('.gk-keypad button[data-k="-"]');
          for (const k of ["1", "0", "0"]) await page.click(`.gk-keypad button[data-k="${k}"]`);
          await page.click('#grid button[data-pos="1"]');
          await page.evaluate(() => document.getElementById("toast").classList.add("hidden"));
          await shot("return-cart");
          await page.click("#btn-pay");
          await shot("return-payment");
          await page.click("#pay-cancel");
          await app.post("/api/sale", { checkout_id: `shot-${width}-${lang}`, items: [{ position: 1, price_czk: "45", vat_rate: 21 }, { position: 2, price_czk: "45", vat_rate: 21 }], payment_method: "card" });
          await page.click("#btn-storno");
          await page.waitForSelector("#storno-recent button");
          await shot("storno");
          await page.locator("#storno-recent button").first().click();
          await page.waitForSelector("#storno-preview:not(.hidden)");
          await shot("storno-receipt");
          await page.click("#storno-part summary");
          await shot("storno-part");
          await page.click("#storno-cancel");
        }
        for (const [name, hash] of [["settings", "nastaveni"], ["settings-form", "firma"], ["goods", "zbozi"], ["devices", "tiskarna"]]) {
          await page.goto(`${app.url}/admin#${hash}`);
          await page.waitForLoadState("networkidle").catch(() => {});
          await shot(name);
        }
        await page.goto(`${app.url}/admin#zbozi`);
        await page.click('#goods-list button[data-pos="1"]');
        await shot("window");
        await c.browser.close();
      }
    }
  } finally { await app.stop(); }
  console.log(`Saved to ${out}`);
})().catch((e) => { console.error(e); process.exit(1); });
