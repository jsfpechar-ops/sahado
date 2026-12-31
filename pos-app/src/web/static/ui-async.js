// Shared lifecycle for operator buttons: the button is disabled while the request
// runs, a request that never answers is aborted, and the button always comes back.
(function () {
  "use strict";

  var DEFAULT_TIMEOUT_MS = 20000;
  var TIMEOUT_MSG = "Server neodpověděl včas. Zkuste to znovu.";
  var NETWORK_MSG = "Spojení se serverem se nepodařilo. Zkuste to znovu.";

  // work(signal) returns {ok, message, data}. Throwing is turned into a message.
  async function posAction(button, opts, work) {
    opts = opts || {};
    var timeoutMs = opts.timeoutMs || DEFAULT_TIMEOUT_MS;
    var fallback = opts.fallback || NETWORK_MSG;
    // The same nodes go back afterwards, so an icon in the button survives.
    var label = button ? Array.from(button.childNodes) : [];
    if (button) {
      if (button.disabled) return null;
      button.disabled = true;
      button.setAttribute("aria-busy", "true");
      if (opts.busy) button.textContent = opts.busy;
    }
    var ctrl = new AbortController();
    var timer = setTimeout(function () { ctrl.abort(); }, timeoutMs);
    try {
      return await work(ctrl.signal);
    } catch (e) {
      var msg = e && e.name === "AbortError" ? TIMEOUT_MSG : fallback;
      return { ok: false, message: msg };
    } finally {
      clearTimeout(timer);
      if (button) {
        button.disabled = false;
        button.removeAttribute("aria-busy");
        if (opts.busy) button.replaceChildren.apply(button, label);
      }
    }
  }

  async function posJson(url, init, signal) {
    var r = await fetch(url, Object.assign({}, init || {}, { signal: signal }));
    var data = {};
    try { data = await r.json(); } catch (e) { data = {}; }
    return { ok: r.ok, data: data };
  }

  // Shows a result line; the text is the operator's plain message, never a status code.
  function posStatus(el, ok, message) {
    if (!el) return;
    el.textContent = message || "";
    el.classList.toggle("ok", !!ok);
    el.classList.toggle("err", !ok);
    el.hidden = !message;
  }

  window.posAction = posAction;
  window.posJson = posJson;
  window.posStatus = posStatus;
})();
