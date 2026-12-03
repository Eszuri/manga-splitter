"use strict";

const api = globalThis.chrome || globalThis.browser;
const SERVER_URL = "http://127.0.0.1:3000";
const $ = (id) => document.getElementById(id);

function renderToggleText(enabled) {
  $("lblState").textContent = enabled ? "Aktif" : "Nonaktif";
}

api.storage.local.get({ enabled: true }, (res) => {
  const enabled = Boolean(res?.enabled ?? true);
  $("chkEnabled").checked = enabled;
  renderToggleText(enabled);
  if (enabled) {
    api.runtime.sendMessage({ type: "TRIGGER_ALL_TABS" }, () => {
      void api.runtime.lastError;
    });
  }
});

$("chkEnabled").addEventListener("change", (e) => {
  const enabled = e.target.checked;
  renderToggleText(enabled);
  api.storage.local.set({ enabled }, () => {
    if (enabled) {
      api.runtime.sendMessage({ type: "TRIGGER_ALL_TABS" }, () => {
        void api.runtime.lastError;
      });
    }
  });
});

fetch(`${SERVER_URL}/api/ext/status`, { cache: "no-store" })
  .then((r) => (r.ok ? r.json() : Promise.reject()))
  .then((data) => {
    if (data && data.mode === "inline_v2") {
      $("srvStatus").textContent = "● Server Aktif";
      $("srvStatus").className = "srv online";
    } else {
      // Server versi build sebelumnya masih berjalan di memori
      $("srvStatus").textContent = "↻ Build Ulang Server";
      $("srvStatus").className = "srv";
    }
  })
  .catch(() => {
    $("srvStatus").textContent = "○ Server Nonaktif";
    $("srvStatus").className = "srv";
  });
