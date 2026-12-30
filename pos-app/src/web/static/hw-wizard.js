/* Shared Hardware Discovery & Live Test Wizard for /admin and /setup.
 * Plain vanilla JS, Czech UI, zero external dependencies. */
(function () {
  const root = document.getElementById("hw-wizard-root");
  if (!root) return;

  const esc = (s) =>
    String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");

  root.innerHTML = `
    <div class="hw-toolbar">
      <button type="button" id="hw-btn-scan" class="primary">Najít připojená zařízení</button>
      <span id="hw-scan-summary" class="muted">Zapojte tiskárnu do počítače, zapněte ji a klikněte.</span>
    </div>
    <div id="hw-mock-note" class="muted hidden" style="margin:6px 0">
      Teď se tiskárna a zásuvka při prodeji jen simulují. Vyberte je níže, uložte a restartujte pokladnu.
    </div>

    <div class="hw-section">
      <h3>1. Tiskárna účtenek</h3>
      <div class="hw-grid">
        <div>
          <label for="hw-pr-preset">Předvolba modelu (volitelné)</label>
          <select id="hw-pr-preset"><option value="">— vlastní nastavení —</option></select>
        </div>
        <div>
          <label for="hw-pr-transport">Jak je připojená</label>
          <select id="hw-pr-transport">
            <option value="windows_spooler">USB kabelem (nejčastější)</option>
            <option value="serial">Starým kabelem (COM)</option>
            <option value="tcp">Přes síť</option>
            <option value="none">Bez tiskárny</option>
          </select>
        </div>
        <div id="hw-pr-picker-wrap">
          <label for="hw-pr-pick">Která to je</label>
          <select id="hw-pr-pick"><option value="">— vyberte nebo zadejte níže —</option></select>
        </div>
        <div>
          <label for="hw-pr-port">Název tiskárny / port / IP</label>
          <input id="hw-pr-port" placeholder="např. EPSON TM-T20III, COM3 nebo 192.168.1.50:9100">
        </div>
        <div id="hw-pr-baud-wrap">
          <label for="hw-pr-baud">Rychlost (baud — jen pro COM)</label>
          <select id="hw-pr-baud">
            <option value="9600">9600</option>
            <option value="19200">19200</option>
            <option value="38400">38400</option>
            <option value="115200">115200</option>
          </select>
        </div>
        <div>
          <label for="hw-pr-cols">Šířka papíru</label>
          <select id="hw-pr-cols">
            <option value="42">80 mm (42 znaků)</option>
            <option value="32">úzký, 58 mm</option>
            <option value="48">široký, 80 mm</option>
          </select>
        </div>
        <div>
          <label for="hw-pr-cp">Česká diakritika (kódování)</label>
          <select id="hw-pr-cp">
            <option value="cp852">CP852 (standard CZ)</option>
            <option value="win1250">Windows-1250</option>
            <option value="ascii">Bez diakritiky (ASCII — nouzové)</option>
          </select>
        </div>
      </div>
      <div class="hw-actions">
        <button type="button" id="hw-btn-test-printer" class="ghost">Vytisknout zkušební účtenku</button>
        <button type="button" id="hw-btn-usb-generic" class="ghost">Přidat USB tiskárnu bez ovladače</button>
        <span id="hw-pr-res" class="muted"></span>
      </div>
    </div>

    <div class="hw-section">
      <h3>2. Zásuvka na peníze</h3>
      <div class="hw-grid">
        <div>
          <label for="hw-dr-mode">Jak je připojená</label>
          <select id="hw-dr-mode">
            <option value="printer_rj11">Kabelem do tiskárny (nejčastější)</option>
            <option value="serial">Vlastním kabelem do počítače</option>
            <option value="none">Nemáme zásuvku</option>
          </select>
        </div>
        <div>
          <label for="hw-dr-pin">Otevírací pin (RJ11)</label>
          <select id="hw-dr-pin">
            <option value="0">Pin 2 (standard — 95 % zásuvek)</option>
            <option value="1">Pin 5 (alternativa)</option>
          </select>
        </div>
        <div id="hw-dr-serial-wrap" class="hidden">
          <label for="hw-dr-pick">Nalezený COM port zásuvky</label>
          <select id="hw-dr-pick"><option value="">— vyberte —</option></select>
        </div>
        <div id="hw-dr-port-wrap" class="hidden">
          <label for="hw-dr-port">COM port zásuvky</label>
          <input id="hw-dr-port" placeholder="např. COM5">
        </div>
      </div>
      <div class="hw-actions">
        <button type="button" id="hw-btn-test-drawer" class="ghost">Zkusit otevřít zásuvku</button>
        <button type="button" id="hw-btn-flip-drawer" class="ghost">Neotevřela se? Zkusit jinak</button>
        <span id="hw-dr-res" class="muted"></span>
      </div>
    </div>

    <div class="hw-section">
      <h3>3. Displej pro zákazníka</h3>
      <div class="hw-grid">
        <div>
          <label for="hw-po-preset">Předvolba displeje</label>
          <select id="hw-po-preset"><option value="">— vlastní nastavení —</option></select>
        </div>
        <div>
          <label for="hw-po-transport">Máte displej?</label>
          <select id="hw-po-transport">
            <option value="serial">Ano, je připojený</option>
            <option value="none">Ne, nemáme</option>
          </select>
        </div>
        <div id="hw-po-pick-wrap">
          <label for="hw-po-pick">Kam je připojený</label>
          <select id="hw-po-pick"><option value="">— vyberte nebo zadejte níže —</option></select>
          <div id="hw-po-pick-err" class="err hidden"></div>
        </div>
        <div>
          <label for="hw-po-port">COM port displeje</label>
          <input id="hw-po-port" placeholder="např. COM4">
        </div>
        <div>
          <label for="hw-po-proto">Protokol displeje</label>
          <select id="hw-po-proto">
            <option value="epson">Epson ESC/POS (Virtuos, Birch, Posiflex, Bixolon)</option>
            <option value="cd5220">CD5220 (Partner Tech, Firich)</option>
            <option value="aedex">Aedex</option>
            <option value="plain">Jednoduchý text (2×20)</option>
          </select>
        </div>
        <div>
          <label for="hw-po-baud">Rychlost (baud)</label>
          <select id="hw-po-baud">
            <option value="9600">9600 (nejčastější)</option>
            <option value="19200">19200</option>
            <option value="38400">38400</option>
          </select>
        </div>
        <div>
          <label for="hw-po-cp">Česká diakritika na displeji</label>
          <select id="hw-po-cp">
            <option value="cp852">CP852</option>
            <option value="win1250">Windows-1250</option>
            <option value="ascii">Bez diakritiky (ASCII — vždy čitelné)</option>
          </select>
        </div>
        <div id="hw-po-idle1-wrap">
          <label for="hw-po-idle1">Text na displeji v klidu — 1. řádek</label>
          <input id="hw-po-idle1" maxlength="20" placeholder="nechat prázdné = výchozí">
        </div>
        <div id="hw-po-idle2-wrap">
          <label for="hw-po-idle2">Text na displeji v klidu — 2. řádek</label>
          <input id="hw-po-idle2" maxlength="20" placeholder="nechat prázdné = výchozí">
        </div>
      </div>
      <div id="hw-po-idle-hint" class="muted" style="margin-top:6px"></div>
      <div class="hw-actions" id="hw-po-actions">
        <button type="button" id="hw-btn-test-pole" class="ghost">Zkusit displej</button>
        <button type="button" id="hw-btn-probe-pole" class="ghost">Nevím, najít ho</button>
        <button type="button" id="hw-btn-cycle-pole" class="ghost">Divné znaky? Zkusit jinak</button>
        <span id="hw-po-res" class="muted"></span>
      </div>
    </div>

    <div class="hw-section">
      <h3>4. Čtečka čárových kódů</h3>
      <div class="hw-grid">
        <div>
          <label for="hw-sc-mode">Jak je připojená</label>
          <select id="hw-sc-mode">
            <option value="keyboard_wedge">USB kabelem (nejčastější)</option>
            <option value="serial">Starým kabelem (COM)</option>
            <option value="none">Nemáme čtečku</option>
          </select>
        </div>
        <div id="hw-sc-pick-wrap" class="hidden">
          <label for="hw-sc-pick">Nalezený COM port čtečky</label>
          <select id="hw-sc-pick"><option value="">— vyberte —</option></select>
        </div>
        <div id="hw-sc-port-wrap" class="hidden">
          <label for="hw-sc-port">COM port čtečky</label>
          <input id="hw-sc-port" placeholder="např. COM6">
        </div>
      </div>
      <div id="hw-sc-test-wrap" class="hw-scan-test-box">
        <label for="hw-sc-test"><b>Vyzkoušejte ji:</b> klikněte sem a pípněte nějaké zboží</label>
        <input id="hw-sc-test" placeholder="Naskenujte čárový kód…" autocomplete="off">
        <div id="hw-sc-res" class="muted">Čekám na pípnutí…</div>
      </div>
    </div>

    <div class="hw-actions" style="margin-top:12px">
      <button type="button" id="hw-btn-save" class="primary">Uložit</button>
      <button type="button" id="hw-btn-tech" class="ghost">Pro technika: všechny údaje</button>
      <span id="hw-save-res" class="muted"></span>
    </div>
  `;

  const el = (id) => document.getElementById(id);
  // Ports, speeds and encodings are for a technician: hidden until asked for.
  for (const id of ["hw-pr-preset", "hw-pr-port", "hw-pr-baud", "hw-pr-cp", "hw-dr-pin", "hw-dr-port", "hw-po-preset", "hw-po-port", "hw-po-proto", "hw-po-baud", "hw-po-cp", "hw-sc-port"]) {
    el(id).closest("div").classList.add("hw-tech");
  }
  el("hw-btn-tech").onclick = () => root.classList.toggle("show-tech");
  let scanData = { windows_printers: [], serial_ports: [], presets: { printers: [], poles: [] } };
  let savedHw = {};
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

  function findSerialMeta(portName) {
    if (!portName) return null;
    return (scanData.serial_ports || []).find(
      (p) => p.port_name.toLowerCase() === portName.trim().toLowerCase()
    ) || null;
  }

  const POLE_PORT_MISSING = "Vyberte, kam je displej připojený.";

  function polePortMissing() {
    return el("hw-po-transport").value === "serial" && !el("hw-po-port").value.trim();
  }

  function showPolePortMissing() {
    const pick = el("hw-po-pick");
    el("hw-po-pick-err").textContent = POLE_PORT_MISSING;
    el("hw-po-pick-err").classList.remove("hidden");
    pick.setAttribute("aria-invalid", "true");
    pick.setAttribute("aria-describedby", "hw-po-pick-err");
    pick.focus();
  }

  function clearPolePortMissing() {
    const pick = el("hw-po-pick");
    el("hw-po-pick-err").classList.add("hidden");
    pick.removeAttribute("aria-invalid");
    pick.removeAttribute("aria-describedby");
  }

  function updateVisibility() {
    const pt = el("hw-pr-transport").value;
    el("hw-pr-baud-wrap").classList.toggle("hidden", pt !== "serial");
    el("hw-pr-picker-wrap").classList.toggle("hidden", pt === "tcp" || pt === "none");
    el("hw-pr-port").closest("div").classList.toggle("hw-tech", pt !== "tcp"); // a network printer has only its address
    populatePrinterPicker();

    const dm = el("hw-dr-mode").value;
    el("hw-dr-serial-wrap").classList.toggle("hidden", dm !== "serial");
    el("hw-dr-port-wrap").classList.toggle("hidden", dm !== "serial");

    const sm = el("hw-sc-mode").value;
    el("hw-sc-pick-wrap").classList.toggle("hidden", sm !== "serial");
    el("hw-sc-port-wrap").classList.toggle("hidden", sm !== "serial");
    el("hw-sc-test-wrap").classList.toggle("hidden", sm === "none");

    const poOff = el("hw-po-transport").value === "none";
    el("hw-po-pick-wrap").classList.toggle("hidden", poOff);
    el("hw-po-idle1-wrap").classList.toggle("hidden", poOff);
    el("hw-po-idle2-wrap").classList.toggle("hidden", poOff);
    el("hw-po-idle-hint").classList.toggle("hidden", poOff);
    el("hw-po-actions").classList.toggle("hidden", poOff);
    if (poOff) clearPolePortMissing();
    updatePoleIdleHint();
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

  function populatePresets(presets) {
    if (!presets) return;
    const prSel = el("hw-pr-preset");
    prSel.innerHTML =
      `<option value="">— vlastní nastavení —</option>` +
      (presets.printers || [])
        .map((p) => `<option value="${esc(p.id)}">${esc(p.label)}</option>`)
        .join("");
    const poSel = el("hw-po-preset");
    poSel.innerHTML =
      `<option value="">— vlastní nastavení —</option>` +
      (presets.poles || [])
        .map((p) => `<option value="${esc(p.id)}">${esc(p.label)}</option>`)
        .join("");
  }

  function populatePrinterPicker() {
    const sel = el("hw-pr-pick");
    const transport = el("hw-pr-transport").value;
    if (transport === "windows_spooler") {
      const list = scanData.windows_printers || [];
      sel.innerHTML =
        `<option value="">Vyberte tiskárnu (${list.length})</option>` +
        list
          .map((p) => {
            const tag = p.likely_pos && !p.is_offline ? "★ POS · " : "";
            const off = p.is_offline ? " [offline]" : "";
            const def = p.is_default ? " [výchozí]" : "";
            return `<option value="${esc(p.name)}">${esc(tag + p.name)} (${esc(p.port_name)})${esc(off + def)}</option>`;
          })
          .join("");
    } else if (transport === "serial") {
      const list = scanData.serial_ports || [];
      sel.innerHTML =
        `<option value="">Vyberte (${list.length})</option>` +
        list
          .map((p) => `<option value="${esc(p.port_name)}">${esc(p.display_label)}</option>`)
          .join("");
    } else {
      sel.innerHTML = `<option value="">—</option>`;
    }
    const cur = el("hw-pr-port").value;
    if (cur && [...sel.options].some((o) => o.value === cur)) sel.value = cur;
  }

  function populateSerialPickers() {
    const list = scanData.serial_ports || [];
    const roleRank = (p, wanted) => (p.suggested_role === wanted ? 0 : 1);
    const fill = (selId, inputId, wantedRole) => {
      const sel = el(selId);
      const sorted = [...list].sort((a, b) => roleRank(a, wantedRole) - roleRank(b, wantedRole));
      sel.innerHTML =
        `<option value="">Vyberte (${sorted.length})</option>` +
        sorted
          .map((p) => {
            const hint = p.suggested_role === wantedRole ? "★ doporučeno · " : "";
            return `<option value="${esc(p.port_name)}">${esc(hint + p.display_label)}</option>`;
          })
          .join("");
      const cur = el(inputId).value;
      if (cur && [...sel.options].some((o) => o.value === cur)) sel.value = cur;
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

  const HW_FAIL = "Zařízení neodpovídá. Zkontrolujte kabel a zapnutí a zkuste to znovu.";
  const SCAN_FAIL = "Hledání se nepovedlo. Zkuste to znovu.";

  async function postJson(url, body, signal) {
    return window.posJson(url, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify(body),
    }, signal);
  }

  function setStatus(id, ok, msg) {
    const node = el(id);
    node.className = ok ? "ok" : "err";
    node.textContent = msg;
  }

  // One hardware test: the button is busy until the answer (or a timeout) arrives.
  async function runHwTest(buttonId, resId, url, busy, okMsg) {
    el(resId).className = "muted";
    el(resId).textContent = busy;
    const out = await window.posAction(el(buttonId), { fallback: HW_FAIL }, async (signal) => {
      const { ok, data } = await postJson(url, collectCandidate(), signal);
      return { ok, message: ok ? `✓ ${data.msg || okMsg}` : (data.error || HW_FAIL) };
    });
    if (out) setStatus(resId, out.ok, out.message);
  }

  // --- Preset & picker wiring ---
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
  };
  el("hw-pr-transport").onchange = updateVisibility;
  el("hw-dr-mode").onchange = updateVisibility;
  el("hw-po-transport").onchange = updateVisibility;
  el("hw-po-idle1").oninput = updatePoleIdleHint;
  el("hw-po-idle2").oninput = updatePoleIdleHint;
  el("hw-sc-mode").onchange = updateVisibility;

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

  // --- Scan button ---
  async function runScan(autoFillEmpty) {
    el("hw-scan-summary").className = "muted";
    el("hw-scan-summary").textContent = "Hledám připojená zařízení…";
    const out = await window.posAction(autoFillEmpty ? el("hw-btn-scan") : null, { busy: "Hledám…", fallback: SCAN_FAIL }, async (signal) => {
      const r = await window.posJson("/api/admin/hardware/scan", {}, signal);
      return r.ok ? { ok: true, data: r.data } : { ok: false, message: SCAN_FAIL };
    });
    if (!out) return;
    if (!out.ok) {
      setStatus("hw-scan-summary", false, out.message);
      return;
    }
    try {
      scanData = out.data;
      populatePresets(scanData.presets);
      populatePrinterPicker();
      populateSerialPickers();
      const np = (scanData.windows_printers || []).length;
      const ns = (scanData.serial_ports || []).length;
      el("hw-scan-summary").textContent = np + ns ? `Nalezeno: tiskárny ${np}, ostatní zařízení ${ns}. Zkuste vytisknout zkušební účtenku.` : "Nic jsem nenašel. Zkontrolujte kabel a jestli je tiskárna zapnutá.";

      if (autoFillEmpty) {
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
        }
        const polePort = (scanData.serial_ports || []).find((p) => p.suggested_role === "pole");
        if (polePort && (!el("hw-po-port").value || el("hw-po-port").value === "COM4")) {
          el("hw-po-transport").value = "serial";
          el("hw-po-port").value = polePort.port_name;
          clearPolePortMissing();
          populateSerialPickers();
          updateVisibility();
        }
        const scanPort = (scanData.serial_ports || []).find((p) => p.suggested_role === "scanner");
        if (scanPort && !el("hw-sc-port").value) {
          el("hw-sc-port").value = scanPort.port_name;
          populateSerialPickers();
        }
      }
    } catch (e) {
      setStatus("hw-scan-summary", false, "Hledání se nepovedlo. Zkuste to znovu.");
    }
  }
  el("hw-btn-scan").onclick = () => runScan(true);

  // --- Test buttons ---
  el("hw-btn-test-printer").onclick = () =>
    runHwTest("hw-btn-test-printer", "hw-pr-res", "/api/admin/hardware/test-printer", "odesílám test na tiskárnu…", "Zkušební účtenka odeslána.");

  function runDrawerTest() {
    return runHwTest("hw-btn-test-drawer", "hw-dr-res", "/api/admin/hardware/test-drawer", "otevírám zásuvku…", "Zásuvka se otevřela.");
  }
  el("hw-btn-test-drawer").onclick = runDrawerTest;
  el("hw-btn-flip-drawer").onclick = () => {
    el("hw-dr-pin").value = el("hw-dr-pin").value === "0" ? "1" : "0";
    runDrawerTest();
  };

  function runPoleTest() {
    if (polePortMissing()) {
      showPolePortMissing();
      return Promise.resolve();
    }
    return runHwTest("hw-btn-test-pole", "hw-po-res", "/api/admin/hardware/test-pole", "odesílám text na displej…", "Text je na displeji.");
  }
  el("hw-btn-test-pole").onclick = runPoleTest;

  el("hw-btn-probe-pole").onclick = async () => {
    el("hw-po-res").className = "muted";
    el("hw-po-res").textContent = "zkouším všechny COM porty…";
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
    if (out) setStatus("hw-po-res", out.ok, out.message);
  };

  el("hw-btn-cycle-pole").onclick = () => {
    const curProto = el("hw-po-proto").value;
    const curCp = el("hw-po-cp").value;
    const idx = POLE_CYCLE.findIndex(([p, c]) => p === curProto && c === curCp);
    const [nextProto, nextCp] = POLE_CYCLE[(idx + 1) % POLE_CYCLE.length];
    el("hw-po-proto").value = nextProto;
    el("hw-po-cp").value = nextCp;
    runPoleTest();
  };

  // --- Live laser barcode scanner test ---
  let testFirstTs = 0;
  el("hw-sc-test").onkeydown = (e) => {
    const now = performance.now();
    if (el("hw-sc-test").value.length === 0) testFirstTs = now;
    if (e.key === "Enter" || e.key === "Tab") {
      e.preventDefault();
      const code = el("hw-sc-test").value.trim();
      const ms = Math.max(1, Math.round(now - testFirstTs));
      if (code.length >= 3) {
        setStatus("hw-sc-res", true, `✓ Čtečka funguje! Načten kód: ${code} `);
      } else {
        setStatus("hw-sc-res", false, "To nevyšlo. Pípněte zboží znovu.");
      }
      el("hw-sc-test").value = "";
      testFirstTs = 0;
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
            setStatus("hw-sc-res", true, `✓ Čtečka funguje! Načten kód: ${ev.code} (${ev.source})`);
          }
        } else {
          await new Promise((r) => setTimeout(r, 2000));
        }
      }
    } catch (_) {
      serialPollActive = false;
    }
  }

  // --- 1-click built-in USB printer setup (Generic / Text Only on USB001..) ---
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
      return { ok, message: ok ? `✓ ${data.msg}` : (data.error || "Nepodařilo se přidat USB tiskárnu.") };
    });
    if (out) setStatus("hw-pr-res", out.ok, out.message);
  };

  // --- Save hardware ---
  el("hw-btn-save").onclick = async () => {
    if (polePortMissing()) {
      showPolePortMissing();
      setStatus("hw-save-res", false, POLE_PORT_MISSING);
      return;
    }
    el("hw-save-res").className = "muted";
    el("hw-save-res").textContent = "ukládám…";
    const out = await window.posAction(el("hw-btn-save"), { fallback: "Uložení se nepovedlo. Zkuste to znovu." }, async (signal) => {
      const { ok, data } = await postJson("/api/admin/hardware", collectCandidate(), signal);
      if (ok) savedHw = data.hardware || savedHw;
      return { ok, message: ok ? `✓ ${data.note || "Uloženo."}` : (data.error || "Uložení se nepovedlo. Zkuste to znovu.") };
    });
    if (out) setStatus("hw-save-res", out.ok, out.message);
  };

  // --- Initial load ---
  (async function init() {
    try {
      const d = await (await fetch("/api/admin/hardware")).json();
      shopName = d.shop_name || "";
      populatePresets(d.presets);
      applyHardwareToForm(d.hardware || {});
      el("hw-mock-note").classList.toggle("hidden", !d.mock_hardware);
      await runScan(false);
      pollSerialScannerTest();
    } catch (e) {
      el("hw-scan-summary").textContent = "Nastavení se nenačetlo. Obnovte stránku.";
    }
  })();
})();
