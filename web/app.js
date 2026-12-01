"use strict";

// ─── PENYIMPANAN SESI OTOMATIS (INDEXEDDB) ──────────────────────────
const DB_NAME = "manga_splitter_db";
const DB_STORE = "drafts";
const DRAFT_KEY = "active_session";

function openDraftDB() {
  return new Promise((resolve, reject) => {
    if (!("indexedDB" in window)) return reject(new Error("IndexedDB tidak tersedia"));
    const req = indexedDB.open(DB_NAME, 1);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(DB_STORE)) {
        db.createObjectStore(DB_STORE);
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

async function idbSaveDraft(record) {
  try {
    const db = await openDraftDB();
    await new Promise((resolve, reject) => {
      const tx = db.transaction(DB_STORE, "readwrite");
      tx.objectStore(DB_STORE).put(record, DRAFT_KEY);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
    db.close();
  } catch (_) {}
}

async function idbLoadDraft() {
  try {
    const db = await openDraftDB();
    const res = await new Promise((resolve, reject) => {
      const tx = db.transaction(DB_STORE, "readonly");
      const req = tx.objectStore(DB_STORE).get(DRAFT_KEY);
      req.onsuccess = () => resolve(req.result || null);
      req.onerror = () => reject(req.error);
    });
    db.close();
    return res;
  } catch (_) {
    return null;
  }
}

async function idbClearDraft() {
  try {
    const db = await openDraftDB();
    await new Promise((resolve, reject) => {
      const tx = db.transaction(DB_STORE, "readwrite");
      tx.objectStore(DB_STORE).delete(DRAFT_KEY);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
    db.close();
  } catch (_) {}
}

// ─── STATE APLIKASI ─────────────────────────────────────────────────
const TILE_MAX_H = 4096;
const DIRECT_IMG_MAX_H = 12000;
const MAX_UNDO_STEPS = 50;

const state = {
  nativeDialog: false,
  file: null,
  stem: "manga",
  sessionId: null,
  width: 0,
  height: 0,
  slices: [],
  undoStack: [],
  hasManualEdits: false,
  unsavedChanges: false,
  addLineMode: false,
  appliedConfig: null,
  previewBlobUrls: [],
  tileObserver: null,
  lastBrowsePath: "",
};

const $ = (id) => document.getElementById(id);

let toastTimer = null;
function showToast(msg, isError = false) {
  const el = $("toast");
  el.textContent = msg;
  el.style.borderColor = isError ? "#f85149" : "#2f81f7";
  el.classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.add("hidden"), 4200);
}

function sanitizeStem(name) {
  const dot = name.lastIndexOf(".");
  const raw = dot > 0 ? name.slice(0, dot) : name;
  return raw.replace(/[<>:"/\\|?*\x00-\x1f]/g, "_").trim() || "manga";
}

function cloneSlices(slices) {
  return slices.map((s) => ({ y0: s.y0, y1: s.y1 }));
}

function readConfig() {
  const maxH = Math.max(300, parseInt($("cfgMaxHeight").value || "2000", 10));
  return {
    method: $("cfgMethod").value,
    min_height: Math.min(200, Math.floor(maxH / 3)),
    max_height: maxH,
    tolerance: parseInt($("cfgTolerance").value || "15", 10),
    factor: Math.max(0.2, parseFloat($("cfgFactor").value || "1.4")),
    format: $("cfgFormat").value,
    quality: 92,
  };
}

function applyConfigToInputs(cfg) {
  if (!cfg) return;
  if (cfg.method) $("cfgMethod").value = cfg.method;
  if (cfg.max_height) $("cfgMaxHeight").value = String(cfg.max_height);
  if (cfg.tolerance !== undefined) {
    $("cfgTolerance").value = String(cfg.tolerance);
    $("lblTolerance").textContent = String(cfg.tolerance);
  }
  if (cfg.factor) $("cfgFactor").value = String(cfg.factor);
  if (cfg.format) $("cfgFormat").value = cfg.format;
  syncMethodUI();
}

function currentScrollOffset() {
  return $("stageScroll").scrollTop || window.scrollY || 0;
}

let saveDraftTimer = null;
function scheduleSaveDraft() {
  if (!state.file || !state.slices.length) return;
  clearTimeout(saveDraftTimer);
  saveDraftTimer = setTimeout(() => {
    idbSaveDraft({
      file: state.file,
      filename: state.file.name || `${state.stem}.png`,
      stem: state.stem,
      width: state.width,
      height: state.height,
      slices: cloneSlices(state.slices),
      undoStack: state.undoStack.slice(-25),
      hasManualEdits: state.hasManualEdits,
      unsavedChanges: state.unsavedChanges,
      config: readConfig(),
      scrollTop: currentScrollOffset(),
    });
  }, 180);
}

function pushUndoSnapshot(beforeSlices) {
  state.undoStack.push(cloneSlices(beforeSlices));
  if (state.undoStack.length > MAX_UNDO_STEPS) {
    state.undoStack.shift();
  }
  updateUndoButton();
}

function updateUndoButton() {
  $("btnUndo").disabled = state.undoStack.length === 0;
}

function performUndo() {
  if (!state.undoStack.length || !state.height) return;
  state.slices = state.undoStack.pop();
  state.hasManualEdits = state.undoStack.length > 0;
  state.unsavedChanges = state.hasManualEdits;
  updateUndoButton();
  renderCutLines();
  scheduleSaveDraft();
}

function setAddLineMode(active) {
  state.addLineMode = active;
  $("btnAddLine").classList.toggle("active-add", active);
  $("stripStage").classList.toggle("adding-cut", active);
  $("hintLabel").innerHTML = active
    ? "<b>Ketuk gambar</b> pada posisi yang ingin ditambahkan garis potong"
    : "Geser garis untuk atur posisi • Klik <b>2×</b> atau <b>+ Garis</b> untuk tambah";
}

function setProgress(pct, text) {
  const box = $("progressBox");
  if (pct === null) {
    box.classList.add("hidden");
    return;
  }
  box.classList.remove("hidden");
  $("progressFill").style.width = `${Math.min(100, Math.max(0, pct))}%`;
  $("progressText").textContent = text;
}

function setActionsEnabled(enabled) {
  $("btnProcess").disabled = !enabled;
  $("btnSaveFolder").disabled = !enabled;
  $("btnDownloadZip").disabled = !enabled;
}

function switchTab(tab) {
  document.querySelectorAll(".tab-btn").forEach((b) => {
    b.classList.toggle("active", b.dataset.tab === tab);
  });
  document.querySelectorAll(".tab-panel").forEach((p) => {
    p.classList.toggle("active", p.id === `tab-${tab}`);
  });
}

function syncMethodUI() {
  const m = $("cfgMethod").value;
  $("fieldMaxHeight").classList.toggle("hidden", m === "fixed");
  $("fieldTolerance").classList.toggle("hidden", m !== "whitespace");
  $("fieldFactor").classList.toggle("hidden", m !== "fixed");
}

// ─── PEMULIHAN SESI SERVER OTOMATIS ─────────────────────────────────
async function uploadFileToServer(file) {
  const fname = file.name || `${state.stem}.png`;
  const res = await fetch("/api/session/load", {
    method: "POST",
    headers: { "X-Filename": encodeURIComponent(fname) },
    body: file,
  });
  const data = await res.json();
  if (!res.ok) throw new Error(data.error || "Gagal membaca gambar");
  state.sessionId = data.session_id;
  return data;
}

async function ensureServerSession() {
  if (!state.file) return;
  if (state.sessionId) {
    try {
      const r = await fetch(`/api/session/ping?session_id=${encodeURIComponent(state.sessionId)}`, {
        cache: "no-store",
      });
      if (r.ok) {
        const info = await r.json();
        if (info && info.alive) return;
      }
    } catch (_) {}
  }
  await uploadFileToServer(state.file);
}

// ─── DIALOG PILIH FOLDER (WINDOWS EXPLORER / ANDROID MODAL) ─────────
function pickFolderCrossPlatform(titleText, confirmBtnText) {
  if (state.nativeDialog) {
    return fetch("/api/pick-folder", { method: "POST" })
      .then((r) => r.json())
      .then((d) => (d && d.path ? d.path : null));
  }

  return new Promise((resolve) => {
    const modal = $("folderModal");
    $("folderModalTitle").textContent = titleText;
    $("btnConfirmModal").textContent = confirmBtnText;
    modal.classList.remove("hidden");

    let currentDir = state.lastBrowsePath || "";
    let parentDir = null;

    async function loadDir(targetPath) {
      const q = targetPath ? `?path=${encodeURIComponent(targetPath)}` : "";
      try {
        const res = await fetch(`/api/fs/list${q}`, { cache: "no-store" });
        const data = await res.json();
        currentDir = data.current_path || targetPath || "";
        parentDir = data.parent_path || null;
        state.lastBrowsePath = currentDir;

        $("folderCurrentPath").textContent = currentDir;
        $("btnFolderUp").disabled = !parentDir;

        const warnEl = $("folderWarn");
        if (data.error) {
          warnEl.textContent = data.error;
          warnEl.classList.remove("hidden");
        } else if (data.need_termux_storage) {
          warnEl.textContent =
            "Tips: Jalankan `termux-setup-storage` satu kali di Termux agar bisa menyimpan ke Penyimpanan Internal HP.";
          warnEl.classList.remove("hidden");
        } else {
          warnEl.classList.add("hidden");
        }

        // Render pintasan (Internal HP, Download, Pictures, Termux)
        const scWrap = $("folderShortcuts");
        scWrap.innerHTML = "";
        for (const sc of data.shortcuts || []) {
          const b = document.createElement("button");
          b.type = "button";
          b.className = "btn btn-sm";
          b.textContent = sc.label;
          b.addEventListener("click", () => loadDir(sc.path));
          scWrap.appendChild(b);
        }

        // Render daftar subfolder
        const listEl = $("folderList");
        listEl.innerHTML = "";
        if (!data.dirs || data.dirs.length === 0) {
          const empty = document.createElement("div");
          empty.style.cssText = "padding:16px;text-align:center;color:#8b949e;font-size:12.5px;";
          empty.textContent =
            data.image_count > 0
              ? `Tidak ada subfolder (${data.image_count} gambar di folder ini)`
              : "Tidak ada subfolder di dalam folder ini";
          listEl.appendChild(empty);
        } else {
          for (const d of data.dirs) {
            const btn = document.createElement("button");
            btn.type = "button";
            btn.className = "folder-item";
            btn.textContent = `📁 ${d.name}`;
            btn.addEventListener("click", () => loadDir(d.path));
            listEl.appendChild(btn);
          }
        }
      } catch (err) {
        showToast(err.message, true);
      }
    }

    function cleanup(result) {
      modal.classList.add("hidden");
      $("btnFolderUp").onclick = null;
      $("btnNewFolder").onclick = null;
      $("btnConfirmModal").onclick = null;
      $("btnCancelModal").onclick = null;
      $("btnCloseModal").onclick = null;
      resolve(result);
    }

    $("btnFolderUp").onclick = () => {
      if (parentDir) loadDir(parentDir);
    };
    $("btnNewFolder").onclick = async () => {
      const name = window.prompt("Nama folder baru:");
      if (!name || !name.trim()) return;
      try {
        const res = await fetch("/api/fs/mkdir", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ parent: currentDir, name: name.trim() }),
        });
        const data = await res.json();
        if (!res.ok) throw new Error(data.error || "Gagal membuat folder");
        await loadDir(data.path);
      } catch (err) {
        showToast(err.message, true);
      }
    };
    $("btnConfirmModal").onclick = () => cleanup(currentDir || null);
    $("btnCancelModal").onclick = () => cleanup(null);
    $("btnCloseModal").onclick = () => cleanup(null);

    loadDir(currentDir);
  });
}

// ─── INISIALISASI & AUTO-RESTORE DRAFT ──────────────────────────────
async function initApp() {
  syncMethodUI();
  state.appliedConfig = readConfig();

  try {
    const res = await fetch("/api/health", { cache: "no-store" });
    if (res.ok) {
      const info = await res.json();
      state.nativeDialog = Boolean(info && info.native_dialog);
    }
  } catch (_) {
    showToast("Server lokal belum terhubung. Pastikan aplikasi server sedang berjalan.", true);
    return;
  }

  const draft = await idbLoadDraft();
  if (draft && draft.file && Array.isArray(draft.slices) && draft.slices.length > 0) {
    applyConfigToInputs(draft.config);
    state.appliedConfig = readConfig();
    await loadSelectedFile(draft.file, draft);
  }
}

function clearPreviewUrls() {
  if (state.tileObserver) {
    state.tileObserver.disconnect();
    state.tileObserver = null;
  }
  for (const u of state.previewBlobUrls) URL.revokeObjectURL(u);
  state.previewBlobUrls = [];
}

async function clearWorkspace() {
  if (state.hasManualEdits && state.unsavedChanges) {
    const ok = window.confirm(
      "Perubahan garis potong manual belum disimpan. Yakin ingin menutup gambar ini?"
    );
    if (!ok) return;
  }

  clearPreviewUrls();
  await idbClearDraft();

  state.file = null;
  state.sessionId = null;
  state.width = 0;
  state.height = 0;
  state.slices = [];
  state.undoStack = [];
  state.hasManualEdits = false;
  state.unsavedChanges = false;
  setAddLineMode(false);

  $("fileInput").value = "";
  $("fileLabel").textContent = "📁 Pilih atau tarik gambar";
  $("fileSub").textContent = "PNG, JPG, atau WebP";
  $("btnClearSession").classList.add("hidden");
  $("pageCountBadge").classList.add("hidden");
  $("previewHint").classList.add("hidden");
  $("stripStage").classList.add("hidden");
  $("emptyState").classList.remove("hidden");
  $("tilesContainer").innerHTML = "";
  $("cutLinesLayer").innerHTML = "";

  updateUndoButton();
  setActionsEnabled(false);
}

async function loadSelectedFile(file, restoredDraft = null) {
  if (!file) return;

  if (!restoredDraft && state.file && state.hasManualEdits && state.unsavedChanges) {
    const ok = window.confirm(
      "Gambar saat ini memiliki perubahan garis potong yang belum disimpan. Ganti dengan gambar baru?"
    );
    if (!ok) {
      $("fileInput").value = "";
      return;
    }
  }

  const displayName = (restoredDraft && restoredDraft.filename) || file.name || "manga.png";
  state.file = file;
  state.stem = (restoredDraft && restoredDraft.stem) || sanitizeStem(displayName);
  $("fileLabel").textContent = displayName;

  setActionsEnabled(false);
  setProgress(30, restoredDraft ? "Memulihkan sesi terakhir..." : "Membaca gambar...");

  try {
    const data = await uploadFileToServer(file);
    state.width = data.width;
    state.height = data.height;
    $("fileSub").textContent = `${state.width} × ${state.height} px`;
    $("btnClearSession").classList.remove("hidden");

    if (restoredDraft && restoredDraft.height === state.height && restoredDraft.slices.length > 0) {
      state.slices = cloneSlices(restoredDraft.slices);
      state.undoStack = Array.isArray(restoredDraft.undoStack) ? restoredDraft.undoStack : [];
      state.hasManualEdits = Boolean(restoredDraft.hasManualEdits);
      state.unsavedChanges = Boolean(restoredDraft.unsavedChanges);
      updateUndoButton();
      renderCutLines();
      await renderImageStrip();
      if (restoredDraft.scrollTop) {
        requestAnimationFrame(() => {
          $("stageScroll").scrollTop = restoredDraft.scrollTop;
          if (window.innerWidth <= 820) window.scrollTo(0, restoredDraft.scrollTop);
        });
      }
      showToast(`Sesi dipulihkan (${state.slices.length} halaman).`);
    } else {
      state.undoStack = [];
      state.hasManualEdits = false;
      state.unsavedChanges = false;
      state.appliedConfig = readConfig();
      updateUndoButton();
      setProgress(70, "Menghitung potongan...");
      await analyzeCurrentImage();
      await renderImageStrip();
      $("stageScroll").scrollTop = 0;
      scheduleSaveDraft();
    }

    $("previewHint").classList.remove("hidden");
    setActionsEnabled(true);
  } catch (err) {
    showToast(err.message, true);
  } finally {
    setProgress(null, "");
  }
}

async function analyzeCurrentImage() {
  if (!state.file || !state.height) return;
  const cfg = readConfig();
  await ensureServerSession();

  const r = await fetch("/api/session/analyze", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ session_id: state.sessionId, config: cfg }),
  });
  const data = await r.json();
  if (!r.ok) throw new Error(data.error || "Gagal menganalisis gambar");

  state.appliedConfig = cfg;
  state.slices = data.analysis.slices.map((s) => ({ y0: s.y0, y1: s.y1 }));
  renderCutLines();
}

async function renderImageStrip() {
  clearPreviewUrls();
  $("emptyState").classList.add("hidden");
  const stage = $("stripStage");
  stage.classList.remove("hidden");

  const container = $("tilesContainer");
  container.innerHTML = "";

  if (state.height <= DIRECT_IMG_MAX_H) {
    const url = URL.createObjectURL(state.file);
    state.previewBlobUrls.push(url);
    const img = document.createElement("img");
    img.src = url;
    img.style.aspectRatio = `${state.width} / ${state.height}`;
    container.appendChild(img);
    return;
  }

  // root: null bekerja akurat baik saat scroll di desktop (#stageScroll) maupun layar HP Android (window)
  state.tileObserver = new IntersectionObserver(
    (entries) => {
      for (const e of entries) {
        if (e.isIntersecting) {
          state.tileObserver.unobserve(e.target);
          loadTile(e.target);
        }
      }
    },
    { root: null, rootMargin: "1200px 0px" }
  );

  for (let y0 = 0; y0 < state.height; y0 += TILE_MAX_H) {
    const y1 = Math.min(y0 + TILE_MAX_H, state.height);
    const slot = document.createElement("div");
    slot.className = "tile-slot";
    slot.dataset.y0 = String(y0);
    slot.dataset.y1 = String(y1);
    slot.style.aspectRatio = `${state.width} / ${y1 - y0}`;
    slot.textContent = "Memuat gambar...";
    container.appendChild(slot);
    state.tileObserver.observe(slot);
  }
}

async function loadTile(slot) {
  const y0 = parseInt(slot.dataset.y0, 10);
  const y1 = parseInt(slot.dataset.y1, 10);
  try {
    await ensureServerSession();
    const img = document.createElement("img");
    img.src = `/api/session/tile?session_id=${encodeURIComponent(state.sessionId)}&y0=${y0}&y1=${y1}&quality=82`;
    img.style.aspectRatio = `${state.width} / ${y1 - y0}`;
    slot.replaceWith(img);
  } catch (_) {
    slot.textContent = "Gagal memuat bagian gambar";
  }
}

function renderCutLines() {
  const layer = $("cutLinesLayer");
  layer.innerHTML = "";

  const badge = $("pageCountBadge");
  badge.textContent = `${state.slices.length} halaman`;
  badge.classList.remove("hidden");

  for (let i = 0; i < state.slices.length - 1; i++) {
    const cur = state.slices[i];
    const next = state.slices[i + 1];

    const line = document.createElement("div");
    line.className = "cut-line";
    line.style.top = `${(cur.y1 / state.height) * 100}%`;

    const chip = document.createElement("div");
    chip.className = "cut-badge";

    const label = document.createElement("span");
    label.textContent = `#${i + 1} (${cur.y1 - cur.y0}px)`;

    const del = document.createElement("button");
    del.className = "cut-del";
    del.type = "button";
    del.title = "Hapus garis ini";
    del.textContent = "×";
    del.addEventListener("pointerdown", (e) => e.stopPropagation());
    del.addEventListener("click", (e) => {
      e.stopPropagation();
      pushUndoSnapshot(state.slices);
      state.slices.splice(i, 2, { y0: cur.y0, y1: next.y1 });
      state.hasManualEdits = true;
      state.unsavedChanges = true;
      renderCutLines();
      scheduleSaveDraft();
    });

    chip.appendChild(label);
    chip.appendChild(del);
    line.appendChild(chip);

    bindDragLine(line, label, i, cur, next);
    layer.appendChild(line);
  }
}

function bindDragLine(lineEl, labelEl, index, cur, next) {
  lineEl.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 && e.pointerType === "mouse") return;
    e.preventDefault();
    e.stopPropagation();
    lineEl.setPointerCapture(e.pointerId);

    const beforeDrag = cloneSlices(state.slices);
    const startY1 = cur.y1;
    const stage = $("stripStage");
    const minY = cur.y0 + 30;
    const maxY = next.y1 - 30;

    const onMove = (ev) => {
      const rect = stage.getBoundingClientRect();
      if (rect.height <= 0) return;
      const rawY = Math.round(((ev.clientY - rect.top) / rect.height) * state.height);
      const y = Math.max(minY, Math.min(maxY, rawY));
      cur.y1 = y;
      next.y0 = y;
      lineEl.style.top = `${(y / state.height) * 100}%`;
      labelEl.textContent = `#${index + 1} (${y - cur.y0}px)`;
    };

    const finishDrag = (ev) => {
      try {
        lineEl.releasePointerCapture(ev.pointerId);
      } catch (_) {}
      lineEl.removeEventListener("pointermove", onMove);
      lineEl.removeEventListener("pointerup", finishDrag);
      lineEl.removeEventListener("pointercancel", finishDrag);

      if (cur.y1 !== startY1) {
        pushUndoSnapshot(beforeDrag);
        state.hasManualEdits = true;
        state.unsavedChanges = true;
        scheduleSaveDraft();
      }
    };

    lineEl.addEventListener("pointermove", onMove);
    lineEl.addEventListener("pointerup", finishDrag);
    lineEl.addEventListener("pointercancel", finishDrag);
  });
}

function insertCutLineAtClientY(clientY) {
  if (!state.height) return;
  const rect = $("stripStage").getBoundingClientRect();
  if (rect.height <= 0) return;
  const y = Math.round(((clientY - rect.top) / rect.height) * state.height);
  const idx = state.slices.findIndex((s) => y > s.y0 + 30 && y < s.y1 - 30);
  if (idx === -1) {
    showToast("Posisi terlalu dekat dengan garis yang sudah ada.", true);
    return;
  }
  pushUndoSnapshot(state.slices);
  const target = state.slices[idx];
  state.slices.splice(idx, 1, { y0: target.y0, y1: y }, { y0: y, y1: target.y1 });
  state.hasManualEdits = true;
  state.unsavedChanges = true;
  renderCutLines();
  scheduleSaveDraft();
}

function downloadBlob(blob, filename) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 5000);
}

// ─── AKSI EKSEKUSI (PROSES / SIMPAN FOLDER / ZIP) ───────────────────
async function handleProcessOnly() {
  if (!state.slices.length) return;
  const cfg = readConfig();
  const ranges = state.slices.map((s) => [s.y0, s.y1]);

  try {
    await ensureServerSession();
    const ts = Date.now();
    const urls = ranges.map(
      ([y0, y1]) =>
        `/api/session/slice?session_id=${encodeURIComponent(state.sessionId)}` +
        `&y0=${y0}&y1=${y1}&format=${cfg.format}&quality=${cfg.quality}&_=${ts}`
    );
    showPagesInHasil(urls, `${state.stem} • ${urls.length} halaman`);
    switchTab("hasil");
  } catch (err) {
    showToast(err.message, true);
  }
}

async function handleSaveFolder() {
  if (!state.slices.length) return;
  const cfg = readConfig();
  const ranges = state.slices.map((s) => [s.y0, s.y1]);

  setActionsEnabled(false);
  try {
    await ensureServerSession();
    const chosenDir = await pickFolderCrossPlatform(
      "Pilih Folder Penyimpanan",
      "Simpan di Sini"
    );
    if (!chosenDir) return;

    setProgress(45, "Menyimpan ke folder...");
    const res = await fetch("/api/session/save-local", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        session_id: state.sessionId,
        ranges,
        format: cfg.format,
        quality: cfg.quality,
        output_dir: chosenDir,
      }),
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.error || "Gagal menyimpan file");
    state.unsavedChanges = false;
    scheduleSaveDraft();
    showToast(`Tersimpan ${data.saved_count} file di ${data.output_dir}`);
  } catch (err) {
    showToast(err.message, true);
  } finally {
    setProgress(null, "");
    setActionsEnabled(true);
  }
}

async function handleDownloadZip() {
  if (!state.slices.length) return;
  const cfg = readConfig();
  const ranges = state.slices.map((s) => [s.y0, s.y1]);

  setActionsEnabled(false);
  setProgress(25, "Menyiapkan ZIP...");

  try {
    await ensureServerSession();
    const res = await fetch("/api/session/export-zip", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        session_id: state.sessionId,
        ranges,
        format: cfg.format,
        quality: cfg.quality,
      }),
    });
    if (!res.ok) throw new Error("Gagal membuat ZIP");
    downloadBlob(await res.blob(), `${state.stem}_split.zip`);
    state.unsavedChanges = false;
    scheduleSaveDraft();
    showToast("ZIP berhasil diunduh.");
  } catch (err) {
    showToast(err.message, true);
  } finally {
    setProgress(null, "");
    setActionsEnabled(true);
  }
}

// ─── PANEL HASIL ────────────────────────────────────────────────────
function showPagesInHasil(urls, label) {
  const canvas = $("readerCanvas");
  canvas.innerHTML = "";
  $("readerEmpty").classList.add("hidden");
  $("readerFloatingBar").classList.remove("hidden");
  $("readerInfo").textContent = label;

  for (const url of urls) {
    const img = document.createElement("img");
    img.src = url;
    img.loading = "lazy";
    canvas.appendChild(img);
  }
  $("readerViewport").scrollTop = 0;
  window.scrollTo(0, 0);
}

async function openReaderFolderCrossPlatform() {
  try {
    const dir = await pickFolderCrossPlatform("Pilih Folder Hasil Potongan", "Buka Folder Ini");
    if (!dir) return;

    const res = await fetch("/api/reader/open-folder", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path: dir }),
    });
    const data = await res.json();
    if (!res.ok) throw new Error(data.error || "Gagal membaca folder");
    if (!data.files || data.files.length === 0) {
      showToast("Tidak ada gambar di dalam folder tersebut.", true);
      return;
    }

    const ts = Date.now();
    const urls = data.files.map(
      (name) => `/api/reader/file?name=${encodeURIComponent(name)}&_=${ts}`
    );
    showPagesInHasil(urls, `${data.folder_name} • ${urls.length} halaman`);
  } catch (err) {
    showToast(err.message, true);
  }
}

// ─── KONFIRMASI PERUBAHAN PENGATURAN ────────────────────────────────
async function handleCutSettingChanged() {
  syncMethodUI();
  if (!state.file || !state.height) {
    state.appliedConfig = readConfig();
    return;
  }

  if (state.hasManualEdits) {
    const ok = window.confirm(
      "Mengubah pengaturan ini akan menghitung ulang dan mengganti garis potong manual Anda. Lanjutkan?"
    );
    if (!ok) {
      applyConfigToInputs(state.appliedConfig);
      return;
    }
    pushUndoSnapshot(state.slices);
  }

  try {
    await analyzeCurrentImage();
    state.hasManualEdits = false;
    scheduleSaveDraft();
  } catch (err) {
    showToast(err.message, true);
  }
}

// ─── EVENT LISTENERS ────────────────────────────────────────────────
window.addEventListener("beforeunload", (e) => {
  if (state.file && state.hasManualEdits && state.unsavedChanges) {
    e.preventDefault();
    e.returnValue = "";
  }
});

window.addEventListener("keydown", (e) => {
  const tag = (e.target && e.target.tagName) || "";
  if (tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return;
  if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === "z") {
    if (state.undoStack.length > 0 && $("tab-splitter").classList.contains("active")) {
      e.preventDefault();
      performUndo();
    }
  }
});

document.querySelectorAll(".tab-btn").forEach((b) => {
  b.addEventListener("click", () => switchTab(b.dataset.tab));
});

const dropZone = $("dropZone");
["dragenter", "dragover"].forEach((ev) =>
  dropZone.addEventListener(ev, (e) => {
    e.preventDefault();
    dropZone.classList.add("dragover");
  })
);
["dragleave", "drop"].forEach((ev) =>
  dropZone.addEventListener(ev, (e) => {
    e.preventDefault();
    dropZone.classList.remove("dragover");
  })
);
dropZone.addEventListener("drop", (e) => {
  const f = e.dataTransfer?.files?.[0];
  if (f) loadSelectedFile(f);
});
$("fileInput").addEventListener("change", (e) => {
  const f = e.target.files?.[0];
  if (f) loadSelectedFile(f);
});

$("btnClearSession").addEventListener("click", clearWorkspace);

$("cfgMethod").addEventListener("change", handleCutSettingChanged);
$("cfgTolerance").addEventListener("input", (e) => {
  $("lblTolerance").textContent = e.target.value;
});
["cfgMaxHeight", "cfgTolerance", "cfgFactor"].forEach((id) => {
  $(id).addEventListener("change", handleCutSettingChanged);
});
$("cfgFormat").addEventListener("change", () => {
  state.appliedConfig = readConfig();
  scheduleSaveDraft();
});

$("btnAddLine").addEventListener("click", () => setAddLineMode(!state.addLineMode));
$("btnUndo").addEventListener("click", performUndo);

$("btnResetCuts").addEventListener("click", async () => {
  if (!state.file || !state.height) return;
  if (state.hasManualEdits) {
    const ok = window.confirm("Kembalikan semua garis potong ke posisi otomatis?");
    if (!ok) return;
    pushUndoSnapshot(state.slices);
  }
  try {
    await analyzeCurrentImage();
    state.hasManualEdits = false;
    scheduleSaveDraft();
  } catch (err) {
    showToast(err.message, true);
  }
});

$("stripStage").addEventListener("click", (e) => {
  if (!state.addLineMode) return;
  insertCutLineAtClientY(e.clientY);
  setAddLineMode(false);
});

$("stripStage").addEventListener("dblclick", (e) => {
  if (state.addLineMode) return;
  insertCutLineAtClientY(e.clientY);
});

let scrollTimer = null;
const onAnyScroll = () => {
  if (!state.file) return;
  clearTimeout(scrollTimer);
  scrollTimer = setTimeout(scheduleSaveDraft, 350);
};
$("stageScroll").addEventListener("scroll", onAnyScroll, { passive: true });
window.addEventListener("scroll", onAnyScroll, { passive: true });

$("btnProcess").addEventListener("click", handleProcessOnly);
$("btnSaveFolder").addEventListener("click", handleSaveFolder);
$("btnDownloadZip").addEventListener("click", handleDownloadZip);
$("btnOpenReaderFolder").addEventListener("click", openReaderFolderCrossPlatform);
$("btnOpenAnotherFolder").addEventListener("click", openReaderFolderCrossPlatform);

initApp();
