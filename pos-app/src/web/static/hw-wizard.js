/* Hardware wizard for /admin#tiskarna and /setup step 3: a device list and one panel per device.
 * Plain vanilla JS, Czech UI, zero external dependencies. It draws its own main, nav and dock
 * inside #hw-wizard-root; settings.css and settings-ui.js (window.icon, setSay, setFieldError, posConfirm) must be loaded. */
(function () {
  const root = document.getElementById("hw-wizard-root");
  if (!root) return;

  const el = (id) => document.getElementById(id);
  const DEVS = ["printer", "drawer", "pole", "scanner"];
  const SAVE_LABEL = { printer: "Uložit tiskárnu", drawer: "Uložit zásuvku", pole: "Uložit displej", scanner: "Uložit čtečku" };
  const SAVE_PREFIX = { printer: ["printer_", "codepage"], drawer: ["drawer_"], pole: ["pole_"], scanner: ["scanner_"] };
  const HW_KEY = { printer: "hw_printer", drawer: "hw_drawer", pole: "hw_pole", scanner: "hw_scanner" };
  const RES = { printer: "hw-pr-res", drawer: "hw-dr-res", pole: "hw-po-res" };
  const TECH = "Port, rychlost, kódování";
  const NOT_FOUND = "Nenalezena. Zkontrolujte kabel.";

  const rowHtml = (d, icon, title) => `
        <div class="it">
          <div class="m" style="display:flex;gap:16px;align-items:center"><i data-ic="${icon}"></i><div><div class="sb">${title}</div><div class="cap" id="hw-state-${d}" role="status"></div></div></div>
          <button type="button" class="btn sm" id="hw-row-test-${d}" hidden></button>
          <button type="button" class="btn sm" id="hw-row-open-${d}">Nastavit</button>
        </div>`;

  const techSummary = `<summary class="more"><i data-ic="wrench"></i>${TECH}<i data-ic="chevron-down"></i></summary>`;

  root.innerHTML = `
    <main class="page form bar">
      <div id="hw-view-list">
        <h1 class="title">Zařízení</h1>
        <p class="cap" id="hw-mock-note" hidden>Teď se tiskárna a zásuvka při prodeji jen simulují. Vyberte je níže, uložte a restartujte pokladnu.</p>
        <section class="card list" style="margin-top:24px">
          ${rowHtml("printer", "printer", "Tiskárna účtenek")}
          ${rowHtml("drawer", "banknote", "Pokladní zásuvka")}
          ${rowHtml("pole", "monitor", "Displej pro zákazníka")}
          ${rowHtml("scanner", "scan-barcode", "Čtečka kódů")}
        </section>
      </div>

      <div id="hw-panel-printer" hidden>
        <h1 class="title">Tiskárna účtenek</h1>
        <section class="card" style="margin-top:24px">
          <div class="f"><label for="hw-pr-transport">Jak je připojená</label>
            <select id="hw-pr-transport" class="in">
              <option value="windows_spooler">USB kabelem</option>
              <option value="serial">Starým kabelem (COM)</option>
              <option value="tcp">Přes síť</option>
              <option value="none">Bez tiskárny</option>
            </select></div>
          <div class="f" id="hw-pr-picker-wrap"><label for="hw-pr-pick">Tiskárna</label><select id="hw-pr-pick" class="in"><option value="">—</option></select></div>
          <div class="f"><label id="hw-pr-cols-lbl">Šířka papíru</label>
            <div class="seg glass" style="margin:0" role="group" aria-labelledby="hw-pr-cols-lbl">
              <button type="button" id="hw-pr-w80" aria-pressed="true" class="on">80 mm</button><button type="button" id="hw-pr-w58" aria-pressed="false">58 mm</button>
            </div>
            <select id="hw-pr-cols" class="hidden" aria-labelledby="hw-pr-cols-lbl">
              <option value="42">80 mm (42 znaků)</option>
              <option value="32">úzký, 58 mm</option>
              <option value="48">široký, 80 mm</option>
            </select></div>
        </section>
        <details id="hw-pr-tech">${techSummary}
          <div class="card">
            <div class="f"><label for="hw-pr-preset">Předvolba modelu (volitelné)</label><select id="hw-pr-preset" class="in"><option value="">— vlastní nastavení —</option></select></div>
            <div class="f"><label for="hw-pr-port">Název tiskárny / port / IP</label><input id="hw-pr-port" class="in" placeholder="např. EPSON TM-T20III, COM3 nebo 192.168.1.50:9100"></div>
            <div class="f" id="hw-pr-baud-wrap"><label for="hw-pr-baud">Rychlost (baud — jen pro COM)</label>
              <select id="hw-pr-baud" class="in"><option value="9600">9600</option><option value="19200">19200</option><option value="38400">38400</option><option value="115200">115200</option></select></div>
            <div class="f"><label for="hw-pr-cp">Česká diakritika (kódování)</label>
              <select id="hw-pr-cp" class="in"><option value="cp852">CP852 (standard CZ)</option><option value="win1250">Windows-1250</option><option value="ascii">Bez diakritiky (ASCII — nouzové)</option></select></div>
            <div class="acts"><button type="button" class="btn" id="hw-btn-usb-generic">Přidat USB tiskárnu bez ovladače</button></div>
          </div>
        </details>
        <div class="say cap sb" id="hw-pr-res" role="status"></div>
      </div>

      <div id="hw-panel-drawer" hidden>
        <h1 class="title">Pokladní zásuvka</h1>
        <section class="card" style="margin-top:24px">
          <div class="f"><label for="hw-dr-mode">Jak je připojená</label>
            <select id="hw-dr-mode" class="in">
              <option value="printer_rj11">Kabelem do tiskárny</option>
              <option value="serial">Vlastním kabelem do počítače</option>
              <option value="none">Nemáme zásuvku</option>
            </select></div>
          <div class="f" id="hw-dr-serial-wrap" hidden><label for="hw-dr-pick">Nalezený COM port zásuvky</label><select id="hw-dr-pick" class="in"><option value="">— vyberte —</option></select></div>
        </section>
        <details>${techSummary}
          <div class="card">
            <div class="f"><label for="hw-dr-pin">Otevírací pin (RJ11)</label>
              <select id="hw-dr-pin" class="in"><option value="0">Pin 2 (standard — 95 % zásuvek)</option><option value="1">Pin 5 (alternativa)</option></select></div>
            <div class="f" id="hw-dr-port-wrap" hidden><label for="hw-dr-port">COM port zásuvky</label><input id="hw-dr-port" class="in" placeholder="např. COM5"></div>
          </div>
        </details>
        <div class="acts"><button type="button" class="btn" id="hw-btn-flip-drawer">Neotevřela se? Zkusit jinak</button></div>
        <div class="say cap sb" id="hw-dr-res" role="status"></div>
      </div>

      <div id="hw-panel-pole" hidden>
        <h1 class="title">Displej pro zákazníka</h1>
        <section class="card" style="margin-top:24px">
          <div class="f"><label for="hw-po-transport">Máte displej?</label>
            <select id="hw-po-transport" class="in"><option value="serial">Ano, je připojený</option><option value="none">Ne, nemáme</option></select></div>
          <div class="f" id="hw-po-pick-wrap"><label for="hw-po-pick">Kam je připojený</label>
            <select id="hw-po-pick" class="in"><option value="">— vyberte nebo zadejte níže —</option></select></div>
        </section>
        <details>${techSummary}
          <div class="card">
            <div class="f"><label for="hw-po-preset">Předvolba displeje</label><select id="hw-po-preset" class="in"><option value="">— vlastní nastavení —</option></select></div>
            <div class="f"><label for="hw-po-port">COM port displeje</label><input id="hw-po-port" class="in" placeholder="např. COM4"></div>
            <div class="f"><label for="hw-po-proto">Protokol displeje</label>
              <select id="hw-po-proto" class="in">
                <option value="epson">Epson ESC/POS (Virtuos, Birch, Posiflex, Bixolon)</option>
                <option value="cd5220">CD5220 (Partner Tech, Firich)</option>
                <option value="aedex">Aedex</option>
                <option value="plain">Jednoduchý text (2×20)</option>
              </select></div>
            <div class="f"><label for="hw-po-baud">Rychlost (baud)</label>
              <select id="hw-po-baud" class="in"><option value="9600">9600 (nejčastější)</option><option value="19200">19200</option><option value="38400">38400</option></select></div>
            <div class="f"><label for="hw-po-cp">Česká diakritika na displeji</label>
              <select id="hw-po-cp" class="in"><option value="cp852">CP852</option><option value="win1250">Windows-1250</option><option value="ascii">Bez diakritiky (ASCII — vždy čitelné)</option></select></div>
            <div class="f" id="hw-po-idle1-wrap"><label for="hw-po-idle1">Text na displeji v klidu — 1. řádek</label><input id="hw-po-idle1" class="in" maxlength="20" placeholder="nechat prázdné = výchozí"></div>
            <div class="f" id="hw-po-idle2-wrap"><label for="hw-po-idle2">Text na displeji v klidu — 2. řádek</label><input id="hw-po-idle2" class="in" maxlength="20" placeholder="nechat prázdné = výchozí"></div>
            <div id="hw-po-idle-hint" class="cap"></div>
          </div>
        </details>
        <div class="acts" id="hw-po-actions">
          <button type="button" class="btn" id="hw-btn-probe-pole">Nevím, najít ho</button>
          <button type="button" class="btn" id="hw-btn-cycle-pole">Divné znaky? Zkusit jinak</button>
        </div>
        <div class="say cap sb" id="hw-po-res" role="status"></div>
      </div>

      <div id="hw-panel-scanner" hidden>
        <h1 class="title">Čtečka kódů</h1>
        <section class="card" style="margin-top:24px">
          <div class="f"><label for="hw-sc-mode">Jak je připojená</label>
            <select id="hw-sc-mode" class="in"><option value="keyboard_wedge">USB kabelem</option><option value="serial">Starým kabelem (COM)</option><option value="none">Nemáme čtečku</option></select></div>
          <div class="f" id="hw-sc-pick-wrap" hidden><label for="hw-sc-pick">Nalezený COM port čtečky</label><select id="hw-sc-pick" class="in"><option value="">— vyberte —</option></select></div>
          <div class="f" id="hw-sc-test-wrap">
            <label for="hw-sc-test"><b>Vyzkoušejte ji:</b> klikněte sem a pípněte nějaké zboží</label>
            <input id="hw-sc-test" class="in" placeholder="Naskenujte čárový kód…" autocomplete="off">
            <div class="say cap sb" id="hw-sc-res" role="status">Čekám na pípnutí…</div>
          </div>
        </section>
        <details>${techSummary}
          <div class="card">
            <div class="f" id="hw-sc-port-wrap" hidden><label for="hw-sc-port">COM port čtečky</label><input id="hw-sc-port" class="in" placeholder="např. COM6"></div>
          </div>
        </details>
      </div>

      <div class="say cap sb" id="hw-restart-res" role="status"></div>
      <div class="acts" id="hw-restart-row" hidden><button type="button" class="btn" id="hw-btn-restart">Restartovat teď</button></div>
    </main>
    <nav class="nav glass narrow" id="hw-nav"></nav>
    <div class="dock glass solo" id="hw-dock">
      <div class="say cap sb" id="hw-scan-summary" role="status"></div>
      <button type="button" class="btn cta" id="hw-btn-scan"><i data-ic="search"></i>Najít připojená zařízení</button>
      <button type="button" class="nbtn" id="hw-btn-test-printer" hidden><i data-ic="printer"></i>Zkušební tisk</button>
      <button type="button" class="nbtn" id="hw-btn-test-drawer" hidden><i data-ic="banknote"></i>Zkusit otevřít zásuvku</button>
      <button type="button" class="nbtn" id="hw-btn-test-pole" hidden><i data-ic="monitor"></i>Zkusit displej</button>
      <button type="button" class="nbtn" id="hw-btn-test-scanner" hidden><i data-ic="scan-barcode"></i>Vyzkoušet</button>
      <span class="sp" id="hw-sp-panel" hidden></span>
      <div class="say cap sb" id="hw-save-res" role="status" hidden></div>
      <button type="button" class="btn cta" id="hw-btn-save" hidden>Uložit</button>
    </div>
  `;
  if (window.drawIcons) window.drawIcons(root);

  let view = "list";
  let scanData = { windows_printers: [], serial_ports: [], presets: { printers: [], poles: [] } };
  let savedHw = {};
  let mockHw = false;
  let opsLevel = {};
  let rowMsg = {};
  let restartNeeded = false;
  let shopName = "";
  let serialPollActive = false;
  let serialPollSeq = 0;

  const POLE_CYCLE = [
    ["epson", "cp852"],
    ["epson", "win1250"],
    ["epson", "ascii"],
    ["cd5220", "cp852"],
    ["cd5220", "ascii"],
    ["aedex", "ascii"],
    ["plain", "ascii"],
  ];
  const POLE_PORT_MISSING = "Vyberte, kam je displej připojený.";
  const HW_FAIL = "Zařízení neodpovídá. Zkontrolujte kabel a zapnutí a zkuste to znovu.";
  const SCAN_FAIL = "Hledání se nepovedlo. Zkuste to znovu.";

  function findSerialMeta(portName) {
    if (!portName) return null;
    return (scanData.serial_ports || []).find(
      (p) => p.port_name.toLowerCase() === portName.trim().toLowerCase()
    ) || null;
  }

  function polePortMissing() {
    return el("hw-po-transport").value === "serial" && !el("hw-po-port").value.trim();
  }

  function showPolePortMissing() {
    setFieldErrorSafe("hw-po-pick", POLE_PORT_MISSING);
  }

  function clearPolePortMissing() {
    setFieldErrorSafe("hw-po-pick", "");
  }

  function setFieldErrorSafe(id, text) {
    if (window.setFieldError) window.setFieldError(id, text);
  }

  // Builds a select from a list: the first option is the placeholder; server names are marked data-noi18n.
  function fillSelect(sel, first, items) {
    const opts = [new Option(first, "")];
    for (const it of items) {
      const o = new Option(it.label, it.value);
      if (it.server) o.setAttribute("data-noi18n", "");
      opts.push(o);
    }
    sel.replaceChildren(...opts);
  }

  function updatePoleIdleHint() {
    const l1 = el("hw-po-idle1").value.trim().slice(0, 20);
    const l2 = el("hw-po-idle2").value.trim().slice(0, 20);
    const sn = shopName.trim().slice(0, 20);
    const fmt = (s) => (s ? `„${s}“` : "(prázdný řádek)");
    if (!l1 && !l2) {
      const d1 = sn || "Vítejte!";
      const d2 = sn ? "Vítejte!" : "";
      el("hw-po-idle-hint").textContent = `Prázdné = výchozí text: ${fmt(d1)} / ${fmt(d2)}`;
    } else {
      el("hw-po-idle-hint").textContent = `Na displeji v klidu bude: ${fmt(l1)} / ${fmt(l2)}`;
    }
  }

  function syncPaperSeg() {
    const is58 = el("hw-pr-cols").value === "32";
    for (const [id, on] of [["hw-pr-w80", !is58], ["hw-pr-w58", is58]]) {
      el(id).classList.toggle("on", on);
      el(id).setAttribute("aria-pressed", on ? "true" : "false");
    }
    slideChoice(el("hw-pr-w80").parentElement);
  }

  function updateVisibility() {
    const pt = el("hw-pr-transport").value;
    el("hw-pr-baud-wrap").hidden = pt !== "serial";
    el("hw-pr-picker-wrap").hidden = pt === "tcp" || pt === "none";
    if (pt === "tcp") el("hw-pr-tech").open = true; // a network printer is only its address
    populatePrinterPicker();
    syncPaperSeg();

    const dm = el("hw-dr-mode").value;
    el("hw-dr-serial-wrap").hidden = dm !== "serial";
    el("hw-dr-port-wrap").hidden = dm !== "serial";

    const sm = el("hw-sc-mode").value;
    el("hw-sc-pick-wrap").hidden = sm !== "serial";
    el("hw-sc-port-wrap").hidden = sm !== "serial";
    el("hw-sc-test-wrap").hidden = sm === "none";

    const poOff = el("hw-po-transport").value === "none";
    el("hw-po-pick-wrap").hidden = poOff;
    el("hw-po-idle1-wrap").hidden = poOff;
    el("hw-po-idle2-wrap").hidden = poOff;
    el("hw-po-idle-hint").hidden = poOff;
    el("hw-po-actions").hidden = poOff;
    if (poOff) clearPolePortMissing();
    updatePoleIdleHint();
    syncDock();
  }

  function populatePresets(presets) {
    if (!presets) return;
    fillSelect(el("hw-pr-preset"), "— vlastní nastavení —", (presets.printers || []).map((p) => ({ value: p.id, label: p.label, server: true })));
    fillSelect(el("hw-po-preset"), "— vlastní nastavení —", (presets.poles || []).map((p) => ({ value: p.id, label: p.label, server: true })));
  }

  function populatePrinterPicker() {
    const sel = el("hw-pr-pick");
    const transport = el("hw-pr-transport").value;
    if (transport === "windows_spooler") {
      const list = scanData.windows_printers || [];
      fillSelect(sel, `Vyberte tiskárnu (${list.length})`, [...list].sort((a, b) => !!(b.likely_pos && !b.is_offline) - !!(a.likely_pos && !a.is_offline)).map((p) => ({
        value: p.name,
        server: true,
        label: p.name + (p.is_offline ? (window.posLang?.() === "vi" ? " (đang tắt)" : " (vypnutá)") : ""),
      })));
    } else if (transport === "serial") {
      const list = scanData.serial_ports || [];
      fillSelect(sel, `Vyberte (${list.length})`, list.map((p) => ({ value: p.port_name, label: p.display_label, server: true })));
    } else {
      fillSelect(sel, "—", []);
    }
    const cur = el("hw-pr-port").value;
    if (cur && [...sel.options].some((o) => o.value === cur)) sel.value = cur;
  }

  function populateSerialPickers() {
    const list = scanData.serial_ports || [];
    const roleRank = (p, wanted) => (p.suggested_role === wanted ? 0 : 1);
    const fill = (selId, inputId, wantedRole) => {
      const sorted = [...list].sort((a, b) => roleRank(a, wantedRole) - roleRank(b, wantedRole));
      fillSelect(el(selId), `Vyberte (${sorted.length})`, sorted.map((p) => ({
        value: p.port_name,
        server: true,
        label: p.display_label,
      })));
      const cur = el(inputId).value;
      if (cur && [...el(selId).options].some((o) => o.value === cur)) el(selId).value = cur;
    };
    fill("hw-po-pick", "hw-po-port", "pole");
    fill("hw-dr-pick", "hw-dr-port", "drawer");
    fill("hw-sc-pick", "hw-sc-port", "scanner");
  }

  function collectCandidate() {
    const prPort = el("hw-pr-port").value.trim();
    const drPort = el("hw-dr-port").value.trim();
    const poPort = el("hw-po-port").value.trim();
    const scPort = el("hw-sc-port").value.trim();

    const prMeta = el("hw-pr-transport").value === "serial" ? findSerialMeta(prPort) : null;
    const drMeta = el("hw-dr-mode").value === "serial" ? findSerialMeta(drPort) : null;
    const poMeta = el("hw-po-transport").value === "serial" ? findSerialMeta(poPort) : null;
    const scMeta = el("hw-sc-mode").value === "serial" ? findSerialMeta(scPort) : null;

    const usbField = (meta, port, savedPortKey, savedKey, field) => {
      if (meta) return meta[field] ?? null;
      if (port && port.toLowerCase() === String(savedHw[savedPortKey] || "").toLowerCase()) {
        return savedHw[savedKey] ?? null;
      }
      return null;
    };

    return {
      printer_transport: el("hw-pr-transport").value,
      printer_port: prPort,
      printer_baud: parseInt(el("hw-pr-baud").value, 10) || 9600,
      printer_cols: parseInt(el("hw-pr-cols").value, 10) || 42,
      codepage: el("hw-pr-cp").value,
      printer_usb_vid: usbField(prMeta, prPort, "printer_port", "printer_usb_vid", "usb_vid"),
      printer_usb_pid: usbField(prMeta, prPort, "printer_port", "printer_usb_pid", "usb_pid"),
      printer_usb_serial: usbField(prMeta, prPort, "printer_port", "printer_usb_serial", "serial_number"),
      printer_usb_location: usbField(prMeta, prPort, "printer_port", "printer_usb_location", "usb_location"),

      drawer_mode: el("hw-dr-mode").value,
      drawer_pin: parseInt(el("hw-dr-pin").value, 10) || 0,
      drawer_port: drPort,
      drawer_baud: 9600,
      drawer_usb_vid: usbField(drMeta, drPort, "drawer_port", "drawer_usb_vid", "usb_vid"),
      drawer_usb_pid: usbField(drMeta, drPort, "drawer_port", "drawer_usb_pid", "usb_pid"),
      drawer_usb_serial: usbField(drMeta, drPort, "drawer_port", "drawer_usb_serial", "serial_number"),
      drawer_usb_location: usbField(drMeta, drPort, "drawer_port", "drawer_usb_location", "usb_location"),

      pole_transport: el("hw-po-transport").value,
      pole_port: poPort,
      pole_baud: parseInt(el("hw-po-baud").value, 10) || 9600,
      pole_protocol: el("hw-po-proto").value,
      pole_codepage: el("hw-po-cp").value,
      pole_idle_line1: el("hw-po-idle1").value.trim(),
      pole_idle_line2: el("hw-po-idle2").value.trim(),
      pole_usb_vid: usbField(poMeta, poPort, "pole_port", "pole_usb_vid", "usb_vid"),
      pole_usb_pid: usbField(poMeta, poPort, "pole_port", "pole_usb_pid", "usb_pid"),
      pole_usb_serial: usbField(poMeta, poPort, "pole_port", "pole_usb_serial", "serial_number"),
      pole_usb_location: usbField(poMeta, poPort, "pole_port", "pole_usb_location", "usb_location"),

      scanner_mode: el("hw-sc-mode").value,
      scanner_port: scPort,
      scanner_baud: 9600,
      scanner_usb_vid: usbField(scMeta, scPort, "scanner_port", "scanner_usb_vid", "usb_vid"),
      scanner_usb_pid: usbField(scMeta, scPort, "scanner_port", "scanner_usb_pid", "usb_pid"),
      scanner_usb_serial: usbField(scMeta, scPort, "scanner_port", "scanner_usb_serial", "serial_number"),
      scanner_usb_location: usbField(scMeta, scPort, "scanner_port", "scanner_usb_location", "usb_location"),
    };
  }

  // A save sends only the fields of the device that is open, so an unsaved change elsewhere stays unsaved.
  function pickFields(d, cand) {
    const [prefix, extra] = SAVE_PREFIX[d];
    const out = {};
    for (const k of Object.keys(cand)) if (k.startsWith(prefix) || k === extra) out[k] = cand[k];
    return out;
  }

  function applyHardwareToForm(hw) {
    savedHw = hw || {};
    el("hw-pr-transport").value = hw.printer_transport || "serial";
    el("hw-pr-port").value = hw.printer_port || "";
    el("hw-pr-baud").value = String(hw.printer_baud || 9600);
    el("hw-pr-cols").value = String(hw.printer_cols || 32);
    el("hw-pr-cp").value = hw.codepage || "cp852";

    el("hw-dr-mode").value = hw.drawer_mode || "printer_rj11";
    el("hw-dr-pin").value = String(hw.drawer_pin || 0);
    el("hw-dr-port").value = hw.drawer_port || "";

    el("hw-po-transport").value = hw.pole_transport || "serial";
    el("hw-po-port").value = hw.pole_port || "";
    el("hw-po-proto").value = hw.pole_protocol || "epson";
    el("hw-po-baud").value = String(hw.pole_baud || 9600);
    el("hw-po-cp").value = hw.pole_codepage || hw.codepage || "cp852";
    el("hw-po-idle1").value = hw.pole_idle_line1 || "";
    el("hw-po-idle2").value = hw.pole_idle_line2 || "";

    el("hw-sc-mode").value = hw.scanner_mode || "none";
    el("hw-sc-port").value = hw.scanner_port || "";
    updateVisibility();
  }

  async function postJson(url, body, signal) {
    return window.posJson(url, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify(body),
    }, signal);
  }

  // --- Views: the list, or one panel per device. The hash never changes; typed values are kept. ---
  function setSummary(ok, text) {
    window.setSay ? window.setSay("hw-scan-summary", ok, text) : (el("hw-scan-summary").textContent = text || "");
    syncDock();
  }

  function renderNav() {
    let back;
    if (view === "list") {
      const b = window.HW_BACK || { href: "#nastaveni", text: "Nastavení" };
      back = document.createElement("a");
      back.className = "nbtn";
      back.href = b.href;
      back.textContent = b.text;
    } else {
      back = document.createElement("button");
      back.type = "button";
      back.className = "nbtn";
      back.id = "hw-back";
      back.textContent = "Zařízení";
      back.onclick = () => showView("list");
    }
    if (window.icon) back.prepend(window.icon("chevron-left"));
    const sp = document.createElement("span");
    sp.className = "sp";
    el("hw-nav").replaceChildren(back, sp);
  }

  function syncDock() {
    const inList = view === "list";
    el("hw-scan-summary").hidden = !inList;
    el("hw-btn-scan").hidden = !inList;
    for (const d of DEVS) el("hw-btn-test-" + d).hidden = view !== d || (d === "pole" && el("hw-po-transport").value === "none");
    el("hw-sp-panel").hidden = inList;
    el("hw-save-res").hidden = inList;
    el("hw-btn-save").hidden = inList;
    if (!inList) el("hw-btn-save").textContent = SAVE_LABEL[view];
    el("hw-dock").classList.toggle("solo", inList && !el("hw-scan-summary").textContent);
  }

  function showView(v) {
    view = v;
    el("hw-view-list").hidden = v !== "list";
    for (const d of DEVS) el("hw-panel-" + d).hidden = v !== d;
    renderNav();
    syncDock();
    if (v === "list") renderList();
    window.scrollTo(0, 0);
  }

  function openDevice(d) {
    showView(d);
  }

  // --- The list: states from the saved hardware and the ops statuses; a test result replaces the state line. ---
  function deviceState(d) {
    const h = savedHw || {};
    const lvl = opsLevel[HW_KEY[d]];
    if (d === "printer") {
      const tr = h.printer_transport || "serial";
      if (tr === "none") return { none: true, text: "Nemáte" };
      if (mockHw) return { text: "Zatím nenastavená", warn: true, test: "Zkušební tisk" };
      if (lvl === "ok") return { text: "Připojená", test: "Zkušební tisk" };
      return { text: NOT_FOUND, warn: true, test: "Zkušební tisk" };
    }
    if (d === "drawer") {
      const m = h.drawer_mode || "printer_rj11";
      if (m === "none") return { none: true, text: "Nemáte" };
      if (m === "printer_rj11") return { text: "Zapojená do tiskárny", test: "Zkusit otevřít" };
      if (lvl === "ok") return { text: "Připojená", test: "Zkusit otevřít" };
      return { text: NOT_FOUND, warn: true, test: "Zkusit otevřít" };
    }
    if (d === "pole") {
      const t = h.pole_transport || "serial";
      if (t === "none") return { none: true, text: "Nemáte" };
      if (lvl === "ok") return { text: "Připojený", test: "Zkusit displej" };
      return { text: "Nenalezen. Zkontrolujte kabel.", warn: true, test: "Najít znovu", find: true };
    }
    const m = h.scanner_mode || "none";
    if (m === "none") return { none: true, text: "Nemáte" };
    if (m === "keyboard_wedge") return { text: "Nastavená", test: "Vyzkoušet" };
    if (lvl === "ok") return { text: "Připojená", test: "Vyzkoušet" };
    return { text: NOT_FOUND, warn: true, test: "Vyzkoušet" };
  }

  // What the form looked like when it was last loaded or saved. A device that differs is not saved yet,
  // and the list says so instead of showing the old state as if nothing was waiting.
  let savedForm = {};
  const formOf = (d) => JSON.stringify(pickFields(d, collectCandidate()));
  function rememberForm(d) {
    for (const x of d ? [d] : DEVS) savedForm[x] = formOf(x);
  }

  function renderList() {
    for (const d of DEVS) {
      const s = deviceState(d);
      const unsaved = !!savedForm[d] && savedForm[d] !== formOf(d);
      if (unsaved) { s.text = "Změna není uložená"; s.warn = true; }
      const st = el("hw-state-" + d);
      const m = rowMsg[d];
      if (m) {
        st.className = "cap";
        window.setSay ? window.setSay(st.id, m.ok, m.msg) : (st.textContent = m.msg);
        if (unsaved) { // a successful test does not mean it is saved
          const line = document.createElement("div");
          line.className = "warn";
          line.textContent = s.text;
          st.append(line);
        }
      } else {
        st.replaceChildren(document.createTextNode(s.text));
        st.className = "cap" + (s.warn ? " warn" : "");
        st.style.color = "";
      }
      const test = el("hw-row-test-" + d);
      test.hidden = !!s.none;
      test.textContent = s.test || "";
    }
  }

  async function refreshOps() {
    try {
      const r = await fetch("/api/admin/ops", { cache: "no-store" });
      if (!r.ok) return;
      const d = await r.json();
      const list = Array.isArray(d.statuses) ? d.statuses : [];
      opsLevel = {};
      for (const s of list) if (s && s.key) opsLevel[s.key] = s.level;
      renderList();
    } catch (_) {}
  }

  // --- Scan button ---
  async function runScan(autoFillEmpty) {
    // The first search runs by itself: it only fills the lists and says nothing.
    if (autoFillEmpty) setSummary(null, "Hledám připojená zařízení…");
    const out = await window.posAction(autoFillEmpty ? el("hw-btn-scan") : null, { busy: "Hledám…", fallback: SCAN_FAIL }, async (signal) => {
      const r = await window.posJson("/api/admin/hardware/scan", {}, signal);
      return r.ok ? { ok: true, data: r.data } : { ok: false, message: SCAN_FAIL };
    });
    if (!out) return;
    if (!out.ok) {
      if (autoFillEmpty) setSummary(false, out.message);
      return;
    }
    // Filling in the lists is not a change made by the person.
    const untouched = DEVS.filter((d) => savedForm[d] && savedForm[d] === formOf(d));
    try {
      scanData = out.data;
      populatePresets(scanData.presets);
      populatePrinterPicker();
      populateSerialPickers();
      untouched.forEach((d) => rememberForm(d));
      const np = (scanData.windows_printers || []).length;
      const ns = (scanData.serial_ports || []).length;
      if (autoFillEmpty) {
        setSummary(np + ns ? true : false, np + ns ? `Nalezeno: tiskárny ${np}, ostatní zařízení ${ns}.` : "Nic jsem nenašel. Zkontrolujte kabel a jestli je tiskárna zapnutá.");
        let found = "";
        const posPr =
          (scanData.windows_printers || []).find((p) => p.likely_pos && !p.is_offline) ||
          (scanData.windows_printers || []).find((p) => p.likely_pos);
        if (posPr && (!el("hw-pr-port").value || el("hw-pr-port").value === "COM3")) {
          el("hw-pr-transport").value = "windows_spooler";
          el("hw-pr-port").value = posPr.name;
          if (/80|tm-t|srp-3|tsp/i.test(posPr.name)) {
            el("hw-pr-cols").value = "48";
          }
          updateVisibility();
          found = "printer";
        }
        const polePort = (scanData.serial_ports || []).find((p) => p.suggested_role === "pole");
        if (polePort && (!el("hw-po-port").value || el("hw-po-port").value === "COM4")) {
          el("hw-po-transport").value = "serial";
          el("hw-po-port").value = polePort.port_name;
          clearPolePortMissing();
          populateSerialPickers();
          updateVisibility();
          found = found || "pole";
        }
        const scanPort = (scanData.serial_ports || []).find((p) => p.suggested_role === "scanner");
        if (scanPort && !el("hw-sc-port").value) {
          el("hw-sc-port").value = scanPort.port_name;
          populateSerialPickers();
          // "We have none" stays none; the port is only ready in case they switch it on.
          if (el("hw-sc-mode").value === "none" && untouched.includes("scanner")) rememberForm("scanner");
        }
        // Found is not saved yet: go to the device, so the next step is on the screen.
        if (found && view === "list") {
          openDevice(found);
          window.setSay("hw-save-res", null, "Nalezeno. Vyzkoušejte a uložte.");
        }
      }
    } catch (e) {
      setSummary(false, SCAN_FAIL);
    }
  }

  // --- Hardware tests: the same function runs from the list row and from the panel button ---
  async function runHwTest(d, url, busy, okMsg, btn) {
    const res = RES[d];
    const target = btn || el("hw-btn-test-" + d);
    if (res) window.setSay(res, null, busy);
    rowMsg[d] = { ok: null, msg: busy };
    renderList();
    const out = await window.posAction(target, { fallback: HW_FAIL }, async (signal) => {
      const { ok, data } = await postJson(url, collectCandidate(), signal);
      return { ok, message: ok ? okMsg : (data.error || HW_FAIL) };
    });
    if (!out) return;
    rowMsg[d] = { ok: out.ok, msg: out.message };
    if (res) window.setSay(res, out.ok, out.message);
    renderList();
  }

  const runPrinterTest = (btn) =>
    runHwTest("printer", "/api/admin/hardware/test-printer", "odesílám test na tiskárnu…", "Odesláno. Vyjel papír?", btn);

  const runDrawerTest = (btn) =>
    runHwTest("drawer", "/api/admin/hardware/test-drawer", "otevírám zásuvku…", "Odesláno. Otevřela se zásuvka?", btn);

  function runPoleTest(btn) {
    if (polePortMissing()) {
      openDevice("pole");
      showPolePortMissing();
      return Promise.resolve();
    }
    return runHwTest("pole", "/api/admin/hardware/test-pole", "odesílám text na displej…", "Odesláno. Vidíte text na displeji?", btn);
  }

  function rowTest(d, btn) {
    if (d === "printer") return runPrinterTest(btn);
    if (d === "drawer") return runDrawerTest(btn);
    if (d === "pole") return deviceState(d).find ? runScan(true) : runPoleTest(btn);
    openDevice("scanner");
    el("hw-sc-test").focus();
  }

  // --- Wiring ---
  for (const d of DEVS) {
    el("hw-row-open-" + d).onclick = () => openDevice(d);
    el("hw-row-test-" + d).onclick = (e) => rowTest(d, e.currentTarget);
  }
  el("hw-btn-scan").onclick = () => runScan(true);
  el("hw-btn-test-printer").onclick = (e) => runPrinterTest(e.currentTarget);
  el("hw-btn-test-drawer").onclick = (e) => runDrawerTest(e.currentTarget);
  el("hw-btn-test-pole").onclick = (e) => runPoleTest(e.currentTarget);
  el("hw-btn-test-scanner").onclick = () => el("hw-sc-test").focus();
  el("hw-btn-usb-generic").onclick = async () => {
    const out = await window.posAction(el("hw-btn-usb-generic"), { fallback: "Nepodařilo se přidat USB tiskárnu." }, async (signal) => {
      const { ok, data } = await postJson("/api/admin/hardware/setup-usb-printer", {}, signal);
      if (ok && data.printer_name) {
        el("hw-pr-transport").value = "windows_spooler";
        el("hw-pr-port").value = data.printer_name;
        updateVisibility();
        await runScan(false);
        populatePrinterPicker();
      }
      return { ok, message: ok ? (data.msg || "") : (data.error || "Nepodařilo se přidat USB tiskárnu.") };
    });
    if (out) window.setSay("hw-pr-res", out.ok, out.message);
  };

  el("hw-pr-preset").onchange = () => {
    const p = (scanData.presets?.printers || []).find((x) => x.id === el("hw-pr-preset").value);
    if (!p) return;
    el("hw-pr-transport").value = p.transport_hint;
    el("hw-pr-cols").value = String(p.cols);
    el("hw-pr-cp").value = p.codepage;
    el("hw-dr-pin").value = String(p.drawer_pin);
    updateVisibility();
  };
  el("hw-po-preset").onchange = () => {
    const p = (scanData.presets?.poles || []).find((x) => x.id === el("hw-po-preset").value);
    if (!p) return;
    el("hw-po-transport").value = "serial";
    el("hw-po-proto").value = p.protocol;
    el("hw-po-baud").value = String(p.baud);
    el("hw-po-cp").value = p.codepage;
    updateVisibility();
  };
  el("hw-pr-transport").onchange = updateVisibility;
  el("hw-dr-mode").onchange = updateVisibility;
  el("hw-po-transport").onchange = updateVisibility;
  el("hw-po-idle1").oninput = updatePoleIdleHint;
  el("hw-po-idle2").oninput = updatePoleIdleHint;
  el("hw-sc-mode").onchange = updateVisibility;
  el("hw-pr-w80").onclick = () => {
    if (el("hw-pr-cols").value !== "42") el("hw-pr-cols").value = "48";
    syncPaperSeg();
  };
  el("hw-pr-w58").onclick = () => {
    el("hw-pr-cols").value = "32";
    syncPaperSeg();
  };

  el("hw-pr-pick").onchange = () => { if (el("hw-pr-pick").value) el("hw-pr-port").value = el("hw-pr-pick").value; };
  el("hw-dr-pick").onchange = () => { if (el("hw-dr-pick").value) el("hw-dr-port").value = el("hw-dr-pick").value; };
  el("hw-po-pick").onchange = () => {
    const port = el("hw-po-pick").value;
    if (!port) return;
    el("hw-po-port").value = port;
    clearPolePortMissing();
    const meta = findSerialMeta(port);
    if (meta?.suggested_preset_id) {
      el("hw-po-preset").value = meta.suggested_preset_id;
      el("hw-po-preset").onchange();
    }
  };
  el("hw-po-port").oninput = clearPolePortMissing;
  el("hw-sc-pick").onchange = () => { if (el("hw-sc-pick").value) el("hw-sc-port").value = el("hw-sc-pick").value; };

  el("hw-btn-flip-drawer").onclick = (e) => {
    el("hw-dr-pin").value = el("hw-dr-pin").value === "0" ? "1" : "0";
    runDrawerTest(e.currentTarget);
  };

  el("hw-btn-probe-pole").onclick = async () => {
    window.setSay("hw-po-res", null, "zkouším všechny COM porty…");
    const exclude = el("hw-pr-transport").value === "serial" ? el("hw-pr-port").value.trim() : "";
    const out = await window.posAction(el("hw-btn-probe-pole"), { fallback: HW_FAIL }, async (signal) => {
      const { ok, data } = await postJson("/api/admin/hardware/probe-pole", {
        protocol: el("hw-po-proto").value,
        baud: parseInt(el("hw-po-baud").value, 10) || 9600,
        codepage: "ascii",
        exclude_port: exclude,
      }, signal);
      if (!ok) return { ok: false, message: data.error || HW_FAIL };
      const hits = (data.results || []).filter((x) => x.ok).map((x) => x.port_name);
      if (!hits.length) return { ok: false, message: "Žádný dostupný COM port k otestování nebyl nalezen." };
      return {
        ok: true,
        message: `Odesláno na ${hits.join(", ")} — podívejte se na displej, který název portu zobrazil, a vyberte ho výše.`,
      };
    });
    if (out) window.setSay("hw-po-res", out.ok, out.message);
  };

  el("hw-btn-cycle-pole").onclick = () => {
    const curProto = el("hw-po-proto").value;
    const curCp = el("hw-po-cp").value;
    const idx = POLE_CYCLE.findIndex(([p, c]) => p === curProto && c === curCp);
    const [nextProto, nextCp] = POLE_CYCLE[(idx + 1) % POLE_CYCLE.length];
    el("hw-po-proto").value = nextProto;
    el("hw-po-cp").value = nextCp;
    runPoleTest(el("hw-btn-cycle-pole"));
  };

  // --- Live laser barcode scanner test (keyboard wedge) ---
  el("hw-sc-test").onkeydown = (e) => {
    // An empty Tab moves on as usual, so the keyboard is never stuck here.
    if (e.key === "Enter" || (e.key === "Tab" && el("hw-sc-test").value)) {
      e.preventDefault();
      const code = el("hw-sc-test").value.trim();
      if (code.length >= 3) {
        window.setSay("hw-sc-res", true, `Čtečka funguje! Načten kód: ${code}`);
      } else {
        window.setSay("hw-sc-res", false, "To nevyšlo. Pípněte zboží znovu.");
      }
      el("hw-sc-test").value = "";
    }
  };

  async function pollSerialScannerTest() {
    if (serialPollActive) return;
    serialPollActive = true;
    try {
      while (document.body.contains(root)) {
        if (el("hw-sc-mode").value !== "serial") {
          await new Promise((r) => setTimeout(r, 1500));
          continue;
        }
        const r = await fetch(`/api/scanner/poll?after=${serialPollSeq}&wait_ms=10000`);
        if (r.ok) {
          const d = await r.json();
          if (typeof d.last_seq === "number") serialPollSeq = d.last_seq;
          for (const ev of d.events || []) {
            window.setSay("hw-sc-res", true, `Čtečka funguje! Načten kód: ${ev.code} (${ev.source})`);
          }
        } else {
          await new Promise((r) => setTimeout(r, 2000));
        }
      }
    } catch (_) {
      serialPollActive = false;
    }
  }

  // --- Save: the open device only; a restart-required answer offers the restart button ---
  el("hw-btn-save").onclick = async () => {
    const d = view;
    if (!DEVS.includes(d)) return;
    if (d === "pole" && polePortMissing()) {
      showPolePortMissing();
      window.setSay("hw-save-res", false, POLE_PORT_MISSING);
      return;
    }
    const btn = el("hw-btn-save");
    window.setSay("hw-save-res", null, "ukládám…");
    const body = pickFields(d, collectCandidate());
    const out = await window.posAction(btn, { fallback: "Uložení se nepovedlo. Zkuste to znovu." }, async (signal) => {
      const { ok, data } = await postJson("/api/admin/hardware", body, signal);
      if (!ok) return { ok: false, message: data.error || "Uložení se nepovedlo. Zkuste to znovu." };
      savedHw = data.hardware || savedHw;
      return {
        ok: true,
        restart: !!data.restart_required,
        message: data.restart_required ? "Uloženo. Změny začnou platit po restartu." : (data.note || "Uloženo."),
      };
    });
    if (!out) return;
    if (out.ok) {
      delete rowMsg[d];
      rememberForm(d);
      if (out.restart) restartNeeded = true;
    }
    window.setSay("hw-save-res", out.ok, out.message);
    el("hw-restart-row").hidden = !restartNeeded;
    renderList();
    refreshOps();
  };

  el("hw-btn-restart").onclick = async () => {
    const ok = window.posConfirm
      ? await window.posConfirm({ title: "Restartovat pokladnu?", body: "Asi minutu nepůjde prodávat.", ok: "Restartovat teď", cancel: "Zrušit" })
      : false;
    if (!ok) return;
    el("hw-btn-restart").disabled = true;
    window.setSay("hw-restart-res", null, "Restartuji pokladnu… čekám na obnovení spojení…");
    try {
      const r = await postJson("/api/admin/restart", {});
      if (!r.ok) {
        window.setSay("hw-restart-res", false, "Restart se nepovedl. Vypněte a zapněte počítač.");
        el("hw-btn-restart").disabled = false;
        return;
      }
    } catch (_) { /* the program going down cuts the answer off: that is a restart */ }
    await new Promise((done) => setTimeout(done, 1500)); // the old program is still closing
    const poll = setInterval(async () => {
      try {
        const r = await fetch("/api/config", { cache: "no-store" });
        if (r.ok) {
          clearInterval(poll);
          location.reload();
        }
      } catch (_) {}
    }, 2000);
  };

  // --- Initial load ---
  showView("list");
  (async function init() {
    try {
      const d = await (await fetch("/api/admin/hardware")).json();
      shopName = d.shop_name || "";
      mockHw = !!d.mock_hardware;
      el("hw-mock-note").hidden = !mockHw;
      populatePresets(d.presets);
      applyHardwareToForm(d.hardware || {});
      rememberForm();
      renderList();
      await refreshOps();
      await runScan(false);
      pollSerialScannerTest();
    } catch (e) {
      setSummary(false, "Nastavení se nenačetlo. Obnovte stránku.");
    }
  })();
})();
