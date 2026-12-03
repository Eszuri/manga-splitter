"use strict";

const api = globalThis.chrome || globalThis.browser;
const SERVER_URL = "http://127.0.0.1:3000";
const REFERER_RULE_ID = 9001;

function u8ToBase64(u8) {
  const step = 0x8000;
  let bin = "";
  for (let i = 0; i < u8.length; i += step) {
    bin += String.fromCharCode.apply(null, u8.subarray(i, i + step));
  }
  return btoa(bin);
}

function base64ToU8(b64) {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

async function setExtensionFetchReferer(targetUrl, pageUrl) {
  if (!api.declarativeNetRequest?.updateSessionRules || !pageUrl) return;
  try {
    const targetHost = new URL(targetUrl).hostname;
    const pageOrigin = new URL(pageUrl).origin;
    if (!targetHost || !pageOrigin.startsWith("http")) return;

    await api.declarativeNetRequest.updateSessionRules({
      removeRuleIds: [REFERER_RULE_ID],
      addRules: [
        {
          id: REFERER_RULE_ID,
          priority: 1,
          action: {
            type: "modifyHeaders",
            requestHeaders: [
              { header: "Referer", operation: "set", value: pageUrl },
              { header: "Origin", operation: "set", value: pageOrigin },
            ],
          },
          condition: {
            requestDomains: [targetHost],
            tabIds: [-1],
          },
        },
      ],
    });
  } catch (_) {}
}

function unpackBinarySlices(arrayBuffer) {
  const view = new DataView(arrayBuffer);
  if (view.byteLength < 8) return [];

  // Cek magic header "MSPL" (0x4D, 0x53, 0x50, 0x4C)
  let pos = 0;
  if (
    view.getUint8(0) === 0x4d &&
    view.getUint8(1) === 0x53 &&
    view.getUint8(2) === 0x50 &&
    view.getUint8(3) === 0x4c
  ) {
    pos = 4;
  }

  const count = view.getUint32(pos, true);
  pos += 4;
  if (count <= 1 || count > 1000) return [];

  const slices = [];
  for (let i = 0; i < count; i++) {
    if (pos + 4 > view.byteLength) return [];
    const len = view.getUint32(pos, true);
    pos += 4;
    if (len === 0 || pos + len > view.byteLength) return [];
    slices.push(u8ToBase64(new Uint8Array(arrayBuffer, pos, len)));
    pos += len;
  }
  return slices;
}

async function handleAutoSplit({ url, pageUrl, inlineB64, maxHeight }) {
  // 1. Pastikan server lokal menyala terlebih dahulu (diam saja bila mati)
  let imgBytes = null;

  if (inlineB64) {
    try {
      imgBytes = base64ToU8(inlineB64);
    } catch (_) {}
  }

  // 2. Ambil gambar dari Service Worker dengan Referer asli halaman agar lolos proteksi CDN manga
  if (!imgBytes || imgBytes.byteLength === 0) {
    try {
      await setExtensionFetchReferer(url, pageUrl);
      const r = await fetch(url, { credentials: "include" });
      if (!r.ok) return { slices: [] };
      imgBytes = new Uint8Array(await r.arrayBuffer());
    } catch (_) {
      return { slices: [] };
    }
  }

  if (!imgBytes || imgBytes.byteLength === 0) {
    return { slices: [] };
  }

  // 3. Kirim ke server lokal Rust (/api/ext/split)
  let res;
  try {
    res = await fetch(`${SERVER_URL}/api/ext/split?max_height=${maxHeight || 2000}`, {
      method: "POST",
      headers: { "Content-Type": "application/octet-stream" },
      body: imgBytes,
    });
  } catch (_) {
    return { serverOffline: true, slices: [] };
  }

  if (!res || !res.ok) {
    return { slices: [] };
  }

  try {
    const slices = unpackBinarySlices(await res.arrayBuffer());
    return { slices };
  } catch (_) {
    return { slices: [] };
  }
}

function injectAndScanOpenTabs() {
  if (!api.tabs || !api.tabs.query) return;
  api.tabs.query({}, (tabs) => {
    void api.runtime.lastError;
    for (const tab of tabs || []) {
      if (!tab.id || !tab.url) continue;
      if (
        tab.url.startsWith("chrome://") ||
        tab.url.startsWith("edge://") ||
        tab.url.startsWith("about:") ||
        tab.url.startsWith("chrome-extension://") ||
        tab.url.startsWith("moz-extension://")
      ) {
        continue;
      }

      api.tabs.sendMessage(tab.id, { type: "RESCAN_NOW" }, (resp) => {
        if (api.runtime.lastError || !resp) {
          // Tab sudah terbuka sebelum ekstensi dimuat: suntikkan content.js sekarang
          if (api.scripting && api.scripting.executeScript) {
            api.scripting.executeScript(
              { target: { tabId: tab.id, allFrames: true }, files: ["content.js"] },
              () => void api.runtime.lastError
            );
          }
        }
      });
    }
  });
}

// Serialisasi antrean di Service Worker agar CPU & jaringan tetap teratur
let workerChain = Promise.resolve();

api.runtime.onInstalled.addListener(() => {
  api.storage.local.get({ enabled: true }, (res) => {
    const enabled = Boolean(res?.enabled ?? true);
    api.storage.local.set({ enabled });
    if (enabled) injectAndScanOpenTabs();
  });
});

api.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (!msg) return false;

  if (msg.type === "AUTO_SPLIT_IMAGE") {
    workerChain = workerChain
      .then(() => handleAutoSplit(msg))
      .then((result) => sendResponse(result))
      .catch(() => sendResponse({ slices: [] }));
    return true;
  }

  if (msg.type === "TRIGGER_ALL_TABS") {
    injectAndScanOpenTabs();
    sendResponse({ ok: true });
    return false;
  }

  return false;
});
