"use strict";

(() => {
  if (window.__mangaSplitterInjected) return;
  window.__mangaSplitterInjected = true;

  const api = globalThis.chrome || globalThis.browser;
  const MAX_HEIGHT = 2000;
  const MIN_WIDTH = 180;

  let enabled = true;
  let observer = null;
  let retryTimer = null;
  const processedEls = new WeakSet();
  const queue = [];
  let working = false;

  function u8ToBase64(u8) {
    const step = 0x8000;
    let bin = "";
    for (let i = 0; i < u8.length; i += step) {
      bin += String.fromCharCode.apply(null, u8.subarray(i, i + step));
    }
    return btoa(bin);
  }

  function resolveUrl(el) {
    const raw =
      el.currentSrc ||
      el.src ||
      el.getAttribute("data-src") ||
      el.getAttribute("data-lazy-src") ||
      el.getAttribute("data-original");
    if (!raw || typeof raw !== "string") return null;
    const trimmed = raw.trim();
    if (!trimmed || trimmed.startsWith("javascript:") || trimmed.endsWith(".svg")) return null;
    if (el.getAttribute("data-ms-slice") === "1") return null;
    try {
      return new URL(trimmed, document.baseURI).href;
    } catch (_) {
      return null;
    }
  }

  function isCandidateImg(el) {
    if (!(el instanceof HTMLImageElement)) return false;
    if (!enabled) return false;
    if (processedEls.has(el)) return false;
    if (el.getAttribute("data-ms-slice") === "1" || el.closest(".manga-splitter-applied")) {
      return false;
    }
    // Abaikan Web UI editor lokal sendiri agar garis potong editor tidak terganggu
    if (
      (location.hostname === "127.0.0.1" || location.hostname === "localhost") &&
      location.port === "3000"
    ) {
      return false;
    }
    if (!el.complete) return false;
    if (el.naturalWidth < MIN_WIDTH || el.naturalHeight <= MAX_HEIGHT) return false;
    return Boolean(resolveUrl(el));
  }

  function enqueueIfCandidate(el) {
    if (!isCandidateImg(el)) return;
    processedEls.add(el);
    queue.push(el);
    pumpQueue();
  }

  function scanDocument() {
    if (!enabled) return;
    const imgs = document.querySelectorAll("img");
    for (const img of imgs) {
      enqueueIfCandidate(img);
    }
  }

  async function tryReadBlobOrDataB64(url) {
    // Hanya baca di dalam tab jika URL berupa blob: atau data: (untuk http/https ditangani Service Worker agar bebas batas IPC & CORS)
    if (!url.startsWith("blob:") && !url.startsWith("data:")) {
      return null;
    }
    try {
      const res = await fetch(url);
      if (!res.ok) return null;
      const u8 = new Uint8Array(await res.arrayBuffer());
      if (u8.byteLength === 0) return null;
      return u8ToBase64(u8);
    } catch (_) {
      return null;
    }
  }

  function requestBackgroundSplit(payload) {
    return new Promise((resolve) => {
      try {
        api.runtime.sendMessage(payload, (resp) => {
          if (api.runtime.lastError || !resp) {
            resolve(null);
            return;
          }
          resolve(resp);
        });
      } catch (_) {
        resolve(null);
      }
    });
  }

  function replaceImageWithSlices(orig, b64List) {
    if (!orig || !orig.isConnected || !Array.isArray(b64List) || b64List.length <= 1) return;

    const isStandaloneImgDoc = Boolean(
      document.contentType && document.contentType.startsWith("image/")
    );

    if (isStandaloneImgDoc && document.body) {
      document.body.style.height = "auto";
      document.body.style.overflowY = "auto";
      document.body.style.display = "block";
    }

    const cs = window.getComputedStyle(orig);
    const rect = orig.getBoundingClientRect();
    const parentRect = orig.parentElement?.getBoundingClientRect();

    const wrap = document.createElement("div");
    wrap.className = "manga-splitter-applied";
    wrap.style.cssText =
      "display:flex;flex-direction:column;align-items:center;width:100%;margin:0 auto;padding:0;line-height:0;font-size:0;";

    if (isStandaloneImgDoc && orig.naturalWidth > 0) {
      wrap.style.maxWidth = `${orig.naturalWidth}px`;
    } else if (cs.maxWidth && cs.maxWidth !== "none" && cs.maxWidth !== "0px") {
      wrap.style.maxWidth = cs.maxWidth;
    } else if (
      rect.width > 100 &&
      parentRect &&
      parentRect.width > 0 &&
      rect.width < parentRect.width - 20
    ) {
      wrap.style.maxWidth = `${Math.round(rect.width)}px`;
    }

    for (const b64 of b64List) {
      const bin = atob(b64);
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);

      const sliceImg = document.createElement("img");
      sliceImg.setAttribute("data-ms-slice", "1");
      sliceImg.decoding = "async";
      sliceImg.style.cssText =
        "display:block !important;width:100% !important;max-width:100% !important;height:auto !important;margin:0 !important;padding:0 !important;border:0 !important;";

      const blobUrl = URL.createObjectURL(new Blob([bytes], { type: "image/jpeg" }));
      sliceImg.onerror = () => {
        sliceImg.onerror = null;
        sliceImg.src = `data:image/jpeg;base64,${b64}`;
      };
      sliceImg.src = blobUrl;
      wrap.appendChild(sliceImg);
    }

    orig.replaceWith(wrap);
  }

  async function pumpQueue() {
    if (working || !enabled) return;
    working = true;

    while (queue.length > 0 && enabled) {
      const imgEl = queue.shift();
      if (!imgEl || !imgEl.isConnected) continue;

      const url = resolveUrl(imgEl);
      if (!url) continue;

      const inlineB64 = await tryReadBlobOrDataB64(url);

      const resp = await requestBackgroundSplit({
        type: "AUTO_SPLIT_IMAGE",
        url,
        pageUrl: location.href,
        inlineB64,
        maxHeight: MAX_HEIGHT,
      });

      if (!resp) continue;

      // Jika server belum aktif, tunda senyap lalu coba lagi otomatis bila server dinyalakan nanti
      if (resp.serverOffline) {
        processedEls.delete(imgEl);
        queue.length = 0;
        clearTimeout(retryTimer);
        retryTimer = setTimeout(scanDocument, 5000);
        break;
      }

      if (resp.slices && resp.slices.length > 1) {
        replaceImageWithSlices(imgEl, resp.slices);
      }
    }

    working = false;
  }

  function startWatching() {
    if (!observer && document.documentElement) {
      observer = new MutationObserver((mutations) => {
        if (!enabled) return;
        for (const m of mutations) {
          if (m.type === "attributes" && m.target instanceof HTMLImageElement) {
            enqueueIfCandidate(m.target);
          } else if (m.addedNodes) {
            for (const node of m.addedNodes) {
              if (node instanceof HTMLImageElement) {
                enqueueIfCandidate(node);
              } else if (node instanceof Element) {
                const nested = node.querySelectorAll("img");
                for (const img of nested) enqueueIfCandidate(img);
              }
            }
          }
        }
      });
      observer.observe(document.documentElement, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ["src", "srcset", "data-src", "data-lazy-src"],
      });
    }
    scanDocument();
  }

  function stopWatching() {
    queue.length = 0;
    clearTimeout(retryTimer);
    if (observer) {
      observer.disconnect();
      observer = null;
    }
  }

  document.addEventListener(
    "load",
    (e) => {
      if (enabled && e.target instanceof HTMLImageElement) {
        enqueueIfCandidate(e.target);
      }
    },
    true
  );

  document.addEventListener(
    "error",
    (e) => {
      const el = e.target;
      if (
        enabled &&
        el instanceof HTMLImageElement &&
        !processedEls.has(el) &&
        el.getAttribute("data-ms-slice") !== "1" &&
        !((location.hostname === "127.0.0.1" || location.hostname === "localhost") && location.port === "3000")
      ) {
        const url = resolveUrl(el);
        if (url && /\.(jpe?g|png|webp)(\?|$)/i.test(url)) {
          processedEls.add(el);
          queue.push(el);
          pumpQueue();
        }
      }
    },
    true
  );

  api.storage.local.get({ enabled: true }, (res) => {
    enabled = Boolean(res?.enabled ?? true);
    if (enabled) startWatching();
  });

  api.storage.onChanged.addListener((changes, area) => {
    if (area === "local" && changes.enabled) {
      enabled = Boolean(changes.enabled.newValue);
      if (enabled) startWatching();
      else stopWatching();
    }
  });

  api.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (msg?.type === "RESCAN_NOW") {
      if (enabled) scanDocument();
      sendResponse({ ok: true });
      return false;
    }
    return false;
  });
})();
