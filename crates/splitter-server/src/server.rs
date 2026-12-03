use std::cmp::Ordering as CmpOrdering;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Instant;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use splitter_core::{AnalysisResult, DecodedImage, OutputFormat, SplitConfig, ZipBuilder};
use tokio::sync::{mpsc, oneshot};

static INDEX_HTML: &[u8] = include_bytes!("../../../web/index.html");
static STYLE_CSS: &[u8] = include_bytes!("../../../web/style.css");
static APP_JS: &[u8] = include_bytes!("../../../web/app.js");

pub type LogSender = mpsc::UnboundedSender<String>;

struct ImageSession {
    filename: String,
    stem: String,
    image: Arc<DecodedImage>,
    created_seq: u64,
}

pub struct AppState {
    sessions: RwLock<HashMap<String, Arc<ImageSession>>>,
    allowed_reader_dir: RwLock<Option<PathBuf>>,
    seq: AtomicU64,
    log_tx: Option<LogSender>,
    default_out_base: PathBuf,
}

impl AppState {
    pub fn new(log_tx: Option<LogSender>) -> Self {
        let default_out_base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self {
            sessions: RwLock::new(HashMap::new()),
            allowed_reader_dir: RwLock::new(None),
            seq: AtomicU64::new(1),
            log_tx,
            default_out_base,
        }
    }

    fn log(&self, msg: impl Into<String>) {
        let text = msg.into();
        if let Some(tx) = &self.log_tx {
            let _ = tx.send(text);
        } else {
            println!("[+] {text}");
        }
    }

    fn next_id(&self, prefix: &str) -> (String, u64) {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        (format!("{prefix}_{n}"), n)
    }
}

pub struct RunningServer {
    pub addr: SocketAddr,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl RunningServer {
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

pub async fn start_http_server(
    host: &str,
    port: u16,
    log_tx: Option<LogSender>,
) -> Result<RunningServer, String> {
    let bind_str = format!("{}:{}", host.trim(), port);
    let listener = tokio::net::TcpListener::bind(&bind_str)
        .await
        .map_err(|e| format!("Gagal membuka port {port}: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("Gagal membaca alamat socket: {e}"))?;

    let state = Arc::new(AppState::new(log_tx));
    state.log(format!("Server berjalan di http://{local_addr}"));

    let app = Router::new()
        .route("/", get(serve_index))
        .route("/index.html", get(serve_index))
        .route("/style.css", get(serve_css))
        .route("/app.js", get(serve_app_js))
        .route("/api/health", get(api_health))
        .route("/api/pick-folder", post(api_pick_folder))
        .route("/api/fs/list", get(api_fs_list))
        .route("/api/fs/mkdir", post(api_fs_mkdir))
        .route("/api/reader/open-folder", post(api_reader_open_folder))
        .route("/api/reader/file", get(api_reader_file))
        .route("/api/session/ping", get(api_session_ping))
        .route("/api/session/load", post(api_session_load))
        .route("/api/session/analyze", post(api_session_analyze))
        .route("/api/session/tile", get(api_session_tile))
        .route("/api/session/slice", get(api_session_slice))
        .route("/api/session/export-zip", post(api_session_export_zip))
        .route("/api/session/save-local", post(api_session_save_local))
        // Endpoint baru khusus Browser Extension (potong & kembalikan potongan langsung ke web)
        .route("/api/ext/status", get(api_ext_status))
        .route("/api/ext/split", post(api_ext_split))
        .with_state(state.clone())
        .layer(DefaultBodyLimit::disable())
        .layer(middleware::from_fn(cors_middleware));

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        });
        if let Err(e) = server.await {
            state.log(format!("Error server: {e}"));
        } else {
            state.log("Server dihentikan.");
        }
    });

    Ok(RunningServer {
        addr: local_addr,
        shutdown_tx: Some(shutdown_tx),
    })
}

async fn serve_index() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], INDEX_HTML)
}

async fn serve_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLE_CSS)
}

async fn serve_app_js() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        APP_JS,
    )
}

fn json_err(status: StatusCode, msg: impl Into<String>) -> Response {
    let body = serde_json::json!({ "error": msg.into() });
    (status, Json(body)).into_response()
}

fn sanitize_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn sanitize_stem(filename: &str) -> String {
    let base = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("manga");
    sanitize_name(base, "manga")
}

fn decode_header_str(headers: &HeaderMap, name: &str, fallback: &str) -> String {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(urlencoding_decode)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

fn urlencoding_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn is_image_ext(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        Some("image/jpeg")
    } else if lower.ends_with(".png") {
        Some("image/png")
    } else if lower.ends_with(".webp") {
        Some("image/webp")
    } else if lower.ends_with(".gif") {
        Some("image/gif")
    } else if lower.ends_with(".bmp") {
        Some("image/bmp")
    } else {
        None
    }
}

/// Pengurutan numerik alami (misal halaman_2.jpg sebelum halaman_10.jpg)
fn natural_cmp(a: &str, b: &str) -> CmpOrdering {
    let mut ia = a.chars().peekable();
    let mut ib = b.chars().peekable();

    loop {
        match (ia.peek(), ib.peek()) {
            (None, None) => return CmpOrdering::Equal,
            (None, Some(_)) => return CmpOrdering::Less,
            (Some(_), None) => return CmpOrdering::Greater,
            (Some(&ca), Some(&cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(&c) = ia.peek() {
                    if c.is_ascii_digit() {
                        na.push(c);
                        ia.next();
                    } else {
                        break;
                    }
                }
                let mut nb = String::new();
                while let Some(&c) = ib.peek() {
                    if c.is_ascii_digit() {
                        nb.push(c);
                        ib.next();
                    } else {
                        break;
                    }
                }
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                match ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb)) {
                    CmpOrdering::Equal => {}
                    non_eq => return non_eq,
                }
            }
            (Some(_), Some(_)) => {
                let ca = ia.next().unwrap().to_ascii_lowercase();
                let cb = ib.next().unwrap().to_ascii_lowercase();
                match ca.cmp(&cb) {
                    CmpOrdering::Equal => {}
                    non_eq => return non_eq,
                }
            }
        }
    }
}

fn is_android_env() -> bool {
    cfg!(target_os = "android")
        || std::env::var_os("TERMUX_VERSION").is_some()
        || Path::new("/storage/emulated/0").exists()
}

fn clean_display_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

async fn api_health() -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "native_dialog": cfg!(windows),
        "is_android": is_android_env(),
    }))
}

async fn api_pick_folder(State(state): State<Arc<AppState>>) -> Response {
    #[cfg(windows)]
    {
        let picked = tokio::task::spawn_blocking(crate::gui_win::pick_folder_dialog)
            .await
            .ok()
            .flatten();
        if let Some(path) = picked {
            state.log(format!("Folder dipilih: {path}"));
            return Json(serde_json::json!({ "path": path })).into_response();
        }
        return Json(serde_json::json!({ "path": serde_json::Value::Null })).into_response();
    }
    #[cfg(not(windows))]
    {
        let _ = state;
        json_err(
            StatusCode::NOT_IMPLEMENTED,
            "Gunakan penjelajah folder web untuk Android/Linux.",
        )
    }
}

// ─── FOLDER BROWSER UNTUK ANDROID TERMUX / LINUX ────────────────────

#[derive(Deserialize)]
struct FsListQuery {
    #[serde(default)]
    path: Option<String>,
}

#[derive(Serialize)]
struct FolderShortcut {
    label: String,
    path: String,
}

#[derive(Serialize)]
struct FolderEntry {
    name: String,
    path: String,
}

fn default_browse_dir() -> PathBuf {
    if is_android_env() {
        for cand in [
            "/storage/emulated/0/Download",
            "/storage/emulated/0/Pictures",
            "/storage/emulated/0",
        ] {
            let p = Path::new(cand);
            if std::fs::read_dir(p).is_ok() {
                return p.to_path_buf();
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            let shared = PathBuf::from(&home).join("storage/shared");
            if std::fs::read_dir(&shared).is_ok() {
                return shared;
            }
            return PathBuf::from(home);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let p = PathBuf::from(home);
        if p.is_dir() {
            return p;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn build_shortcuts() -> Vec<FolderShortcut> {
    let mut out = Vec::new();
    if is_android_env() {
        out.push(FolderShortcut {
            label: "📱 Internal HP".to_string(),
            path: "/storage/emulated/0".to_string(),
        });
        out.push(FolderShortcut {
            label: "📥 Download".to_string(),
            path: "/storage/emulated/0/Download".to_string(),
        });
        out.push(FolderShortcut {
            label: "🖼️ Pictures".to_string(),
            path: "/storage/emulated/0/Pictures".to_string(),
        });
    }
    if let Some(home) = std::env::var_os("HOME") {
        out.push(FolderShortcut {
            label: if is_android_env() {
                "🏠 Termux".to_string()
            } else {
                "🏠 Home".to_string()
            },
            path: PathBuf::from(home).to_string_lossy().into_owned(),
        });
    }
    out
}

async fn api_fs_list(Query(q): Query<FsListQuery>) -> Response {
    let target = q
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_browse_dir);

    let need_termux_storage =
        is_android_env() && std::fs::read_dir("/storage/emulated/0").is_err();

    let entries = match std::fs::read_dir(&target) {
        Ok(rd) => rd,
        Err(e) => {
            let hint = if is_android_env() && target.starts_with("/storage") {
                "Tidak bisa membaca penyimpanan HP. Jalankan perintah `termux-setup-storage` satu kali di Termux lalu izinkan akses penyimpanan."
            } else {
                ""
            };
            let msg = if !hint.is_empty() {
                hint.to_string()
            } else {
                format!("Gagal membuka folder {}: {e}", target.display())
            };
            return Json(serde_json::json!({
                "error": msg,
                "current_path": clean_display_path(&target),
                "parent_path": target.parent().map(clean_display_path),
                "shortcuts": build_shortcuts(),
                "dirs": [],
                "need_termux_storage": need_termux_storage,
            }))
            .into_response();
        }
    };

    let mut dirs = Vec::new();
    let mut image_count = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let fname = entry.file_name().to_string_lossy().into_owned();
        if fname.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            dirs.push(FolderEntry {
                name: fname,
                path: clean_display_path(&path),
            });
        } else if is_image_ext(&fname).is_some() {
            image_count += 1;
        }
    }
    dirs.sort_by(|a, b| natural_cmp(&a.name, &b.name));

    let cur_str = clean_display_path(&target);
    let parent_str = target.parent().map(clean_display_path).filter(|p| p != &cur_str);

    Json(serde_json::json!({
        "current_path": cur_str,
        "parent_path": parent_str,
        "shortcuts": build_shortcuts(),
        "dirs": dirs,
        "image_count": image_count,
        "need_termux_storage": need_termux_storage,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct MkdirRequest {
    parent: String,
    name: String,
}

async fn api_fs_mkdir(
    State(state): State<Arc<AppState>>,
    Json(req): Json<MkdirRequest>,
) -> Response {
    let clean = sanitize_name(&req.name, "");
    if clean.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Nama folder tidak valid.");
    }
    let new_dir = Path::new(req.parent.trim()).join(&clean);
    if let Err(e) = std::fs::create_dir_all(&new_dir) {
        return json_err(
            StatusCode::BAD_REQUEST,
            format!("Gagal membuat folder {}: {e}", new_dir.display()),
        );
    }
    let disp = clean_display_path(&new_dir);
    state.log(format!("Folder dibuat: {disp}"));
    Json(serde_json::json!({ "path": disp })).into_response()
}

// ─── PEMBACA FOLDER HASIL (WINDOWS & ANDROID) ───────────────────────

#[derive(Deserialize)]
struct OpenReaderFolderReq {
    path: String,
}

async fn api_reader_open_folder(
    State(state): State<Arc<AppState>>,
    Json(req): Json<OpenReaderFolderReq>,
) -> Response {
    let dir = PathBuf::from(req.path.trim());
    let rd = match std::fs::read_dir(&dir) {
        Ok(r) => r,
        Err(e) => {
            return json_err(
                StatusCode::BAD_REQUEST,
                format!("Gagal membaca folder {}: {e}", dir.display()),
            )
        }
    };

    let mut files = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_file() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if is_image_ext(&fname).is_some() {
                files.push(fname);
            }
        }
    }
    files.sort_by(|a, b| natural_cmp(a, b));

    let folder_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Folder")
        .to_string();

    *state.allowed_reader_dir.write().unwrap() = Some(dir);

    Json(serde_json::json!({
        "folder_name": folder_name,
        "files": files,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct ReaderFileQuery {
    name: String,
}

async fn api_reader_file(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ReaderFileQuery>,
) -> Response {
    if q.name.contains('/') || q.name.contains('\\') || q.name.contains("..") {
        return json_err(StatusCode::BAD_REQUEST, "Nama file tidak diizinkan.");
    }
    let Some(mime) = is_image_ext(&q.name) else {
        return json_err(StatusCode::BAD_REQUEST, "Bukan file gambar yang didukung.");
    };
    let base_dir = state.allowed_reader_dir.read().unwrap().clone();
    let Some(dir) = base_dir else {
        return json_err(StatusCode::NOT_FOUND, "Belum ada folder baca yang dibuka.");
    };

    let full_path = dir.join(&q.name);
    match tokio::fs::read(&full_path).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, mime),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => json_err(StatusCode::NOT_FOUND, format!("Gagal membaca file: {e}")),
    }
}

// ─── SESSION & PEMOTONGAN GAMBAR ────────────────────────────────────

#[derive(Deserialize)]
struct PingQuery {
    session_id: String,
}

async fn api_session_ping(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PingQuery>,
) -> impl IntoResponse {
    let alive = state.sessions.read().unwrap().contains_key(&q.session_id);
    Json(serde_json::json!({ "alive": alive }))
}

async fn api_session_load(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if body.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "File gambar kosong.");
    }

    let filename = decode_header_str(&headers, "x-filename", "manga.png");
    let stem = sanitize_stem(&filename);
    let t0 = Instant::now();

    let decoded = match tokio::task::spawn_blocking(move || DecodedImage::from_bytes(&body)).await {
        Ok(Ok(img)) => img,
        Ok(Err(e)) => return json_err(StatusCode::BAD_REQUEST, e),
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, format!("Error: {e}")),
    };

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let width = decoded.width;
    let height = decoded.height;

    let (session_id, seq) = state.next_id("sess");
    let session = Arc::new(ImageSession {
        filename: filename.clone(),
        stem,
        image: Arc::new(decoded),
        created_seq: seq,
    });

    {
        let mut map = state.sessions.write().unwrap();
        while map.len() >= 4 {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, v)| v.created_seq)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            } else {
                break;
            }
        }
        map.insert(session_id.clone(), session);
    }

    state.log(format!(
        "Gambar dimuat: {filename} ({width}×{height}px, {elapsed_ms:.0}ms)"
    ));

    Json(serde_json::json!({
        "session_id": session_id,
        "width": width,
        "height": height,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct AnalyzeRequest {
    session_id: String,
    #[serde(default)]
    config: SplitConfig,
}

#[derive(Serialize)]
struct AnalyzeResponse {
    analysis: AnalysisResult,
}

async fn api_session_analyze(
    State(state): State<Arc<AppState>>,
    Json(req): Json<AnalyzeRequest>,
) -> Response {
    let session = state.sessions.read().unwrap().get(&req.session_id).cloned();
    let Some(sess) = session else {
        return json_err(
            StatusCode::NOT_FOUND,
            "Sesi gambar tidak ditemukan, silakan pilih ulang gambar.",
        );
    };

    let cfg = req.config;
    let img = sess.image.clone();
    let analysis = match tokio::task::spawn_blocking(move || img.analyze(&cfg)).await {
        Ok(res) => res,
        Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, format!("Error: {e}")),
    };

    state.log(format!(
        "Analisis {}: {} halaman",
        sess.filename,
        analysis.slices.len()
    ));

    Json(AnalyzeResponse { analysis }).into_response()
}

#[derive(Deserialize)]
struct SliceQuery {
    session_id: String,
    y0: u32,
    y1: u32,
    #[serde(default)]
    format: Option<OutputFormat>,
    #[serde(default)]
    quality: Option<u8>,
}

async fn api_session_tile(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SliceQuery>,
) -> Response {
    serve_encoded_slice(
        &state,
        q.session_id,
        q.y0,
        q.y1,
        OutputFormat::Jpg,
        q.quality.unwrap_or(82),
    )
    .await
}

async fn api_session_slice(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SliceQuery>,
) -> Response {
    serve_encoded_slice(
        &state,
        q.session_id,
        q.y0,
        q.y1,
        q.format.unwrap_or(OutputFormat::Jpg),
        q.quality.unwrap_or(92),
    )
    .await
}

async fn serve_encoded_slice(
    state: &AppState,
    session_id: String,
    y0: u32,
    y1: u32,
    fmt: OutputFormat,
    quality: u8,
) -> Response {
    let session = state.sessions.read().unwrap().get(&session_id).cloned();
    let Some(sess) = session else {
        return json_err(StatusCode::NOT_FOUND, "Sesi gambar tidak ditemukan.");
    };

    let img = sess.image.clone();
    match tokio::task::spawn_blocking(move || img.encode_slice(y0, y1, fmt, quality)).await {
        Ok(Ok(bytes)) => (
            [
                (header::CONTENT_TYPE, fmt.mime_type()),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(e)) => json_err(StatusCode::BAD_REQUEST, e),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, format!("Error: {e}")),
    }
}

#[derive(Deserialize)]
struct ExportSlicesRequest {
    session_id: String,
    ranges: Vec<[u32; 2]>,
    #[serde(default)]
    format: OutputFormat,
    #[serde(default = "default_quality")]
    quality: u8,
    #[serde(default)]
    output_dir: Option<String>,
}

fn default_quality() -> u8 {
    92
}

async fn api_session_export_zip(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ExportSlicesRequest>,
) -> Response {
    let session = state.sessions.read().unwrap().get(&req.session_id).cloned();
    let Some(sess) = session else {
        return json_err(StatusCode::NOT_FOUND, "Sesi gambar tidak ditemukan.");
    };
    if req.ranges.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Daftar potongan kosong.");
    }

    let pairs: Vec<(u32, u32)> = req.ranges.iter().map(|r| (r[0], r[1])).collect();
    let img = sess.image.clone();
    let fmt = req.format;
    let qual = req.quality;
    let stem = sess.stem.clone();

    let zip_res = tokio::task::spawn_blocking(move || -> Result<(Vec<u8>, usize), String> {
        let slices = img.encode_slices(&pairs, fmt, qual)?;
        let count = slices.len();
        let mut zip = ZipBuilder::new();
        for s in slices {
            zip.add_file(&format!("{stem}_split/{}", s.filename), &s.data);
        }
        Ok((zip.finish(), count))
    })
    .await;

    match zip_res {
        Ok(Ok((zip_bytes, count))) => {
            state.log(format!("Download ZIP: {count} halaman ({}_split.zip)", sess.stem));
            let disposition = format!("attachment; filename=\"{}_split.zip\"", sess.stem);
            (
                [
                    (
                        header::CONTENT_TYPE,
                        header::HeaderValue::from_static("application/zip"),
                    ),
                    (
                        header::CONTENT_DISPOSITION,
                        header::HeaderValue::from_str(&disposition).unwrap_or_else(|_| {
                            header::HeaderValue::from_static("attachment; filename=\"split.zip\"")
                        }),
                    ),
                ],
                zip_bytes,
            )
                .into_response()
        }
        Ok(Err(e)) => json_err(StatusCode::BAD_REQUEST, e),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, format!("Error: {e}")),
    }
}

async fn api_session_save_local(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ExportSlicesRequest>,
) -> Response {
    let session = state.sessions.read().unwrap().get(&req.session_id).cloned();
    let Some(sess) = session else {
        return json_err(StatusCode::NOT_FOUND, "Sesi gambar tidak ditemukan.");
    };
    if req.ranges.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Daftar potongan kosong.");
    }

    let out_dir = req
        .output_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.default_out_base.join(format!("{}_split", sess.stem)));

    let pairs: Vec<(u32, u32)> = req.ranges.iter().map(|r| (r[0], r[1])).collect();
    let img = sess.image.clone();
    let fmt = req.format;
    let qual = req.quality;
    let out_dir_clone = out_dir.clone();

    let save_res = tokio::task::spawn_blocking(move || -> Result<(usize, PathBuf), String> {
        std::fs::create_dir_all(&out_dir_clone)
            .map_err(|e| format!("Gagal membuat folder {}: {e}", out_dir_clone.display()))?;
        let slices = img.encode_slices(&pairs, fmt, qual)?;
        let count = slices.len();
        for s in slices {
            let fp = out_dir_clone.join(&s.filename);
            std::fs::write(&fp, &s.data)
                .map_err(|e| format!("Gagal menulis {}: {e}", fp.display()))?;
        }
        let abs = std::fs::canonicalize(&out_dir_clone).unwrap_or(out_dir_clone);

        // Di Android Termux: pindai folder agar gambar langsung muncul di Galeri HP / aplikasi komik
        #[cfg(not(windows))]
        {
            use std::process::{Command, Stdio};
            let _ = Command::new("termux-media-scan")
                .arg("-r")
                .arg(&abs)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }

        Ok((count, abs))
    })
    .await;

    match save_res {
        Ok(Ok((count, abs_dir))) => {
            let disp = clean_display_path(&abs_dir);
            state.log(format!("Disimpan {count} halaman → {disp}"));
            Json(serde_json::json!({
                "saved_count": count,
                "output_dir": disp,
            }))
            .into_response()
        }
        Ok(Err(e)) => json_err(StatusCode::BAD_REQUEST, e),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, format!("Error: {e}")),
    }
}

// ─── CORS MIDDLEWARE (UNTUK AKSES DARI BROWSER EXTENSION) ───────────

fn attach_cors_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, X-Filename, X-Ext-Meta"),
    );
    headers.insert(
        HeaderName::from_static("access-control-allow-private-network"),
        HeaderValue::from_static("true"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("86400"),
    );
}

async fn cors_middleware(req: Request, next: Next) -> Response {
    if req.method() == Method::OPTIONS {
        let mut res = StatusCode::NO_CONTENT.into_response();
        attach_cors_headers(res.headers_mut());
        return res;
    }
    let mut res = next.run(req).await;
    attach_cors_headers(res.headers_mut());
    res
}

// ─── ENDPOINT KHUSUS BROWSER EXTENSION (/api/ext/*) ─────────────────

async fn api_ext_status() -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "mode": "inline_v2",
    }))
}

#[derive(Deserialize)]
struct ExtSplitQuery {
    #[serde(default)]
    max_height: Option<u32>,
}

/// Menerima 1 gambar mentah dari ekstensi, memotong dengan AUTO v5+ di memori (tanpa simpan ke disk),
/// dan mengembalikan paket biner [u32_le jumlah_slice] + ([u32_le panjang][bytes_jpeg])...
/// untuk langsung diterapkan di DOM halaman web yang sedang dibuka pengguna.
async fn api_ext_split(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ExtSplitQuery>,
    body: Bytes,
) -> Response {
    if body.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Data gambar kosong.");
    }

    let max_h = q.max_height.unwrap_or(2000).clamp(300, 20000);
    let min_h = 200.min(max_h / 3).max(1);
    let t0 = Instant::now();

    let work_res = tokio::task::spawn_blocking(move || -> (u32, u32, usize, Vec<u8>) {
        let Ok(img) = DecodedImage::from_bytes(&body) else {
            return (0, 0, 0, b"MSPL\x00\x00\x00\x00".to_vec());
        };
        let w = img.width;
        let h = img.height;

        // Gambar tidak melebihi batas tinggi -> biarkan saja
        if h <= max_h {
            return (w, h, 0, b"MSPL\x00\x00\x00\x00".to_vec());
        }

        let cfg = SplitConfig {
            min_height: min_h,
            max_height: max_h,
            format: OutputFormat::Jpg,
            quality: 92,
            ..SplitConfig::default()
        };

        let analysis = img.analyze(&cfg);
        if analysis.slices.len() <= 1 {
            return (w, h, 0, b"MSPL\x00\x00\x00\x00".to_vec());
        }

        let pairs: Vec<(u32, u32)> = analysis.slices.iter().map(|s| (s.y0, s.y1)).collect();
        let Ok(encoded) = img.encode_slices(&pairs, OutputFormat::Jpg, 92) else {
            return (w, h, 0, b"MSPL\x00\x00\x00\x00".to_vec());
        };
        let count = encoded.len();

        let total_len = 8 + encoded.iter().map(|s| 4 + s.data.len()).sum::<usize>();
        let mut packed = Vec::with_capacity(total_len);
        packed.extend_from_slice(b"MSPL");
        packed.extend_from_slice(&(count as u32).to_le_bytes());
        for s in encoded {
            packed.extend_from_slice(&(s.data.len() as u32).to_le_bytes());
            packed.extend_from_slice(&s.data);
        }

        (w, h, count, packed)
    })
    .await;

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    match work_res {
        Ok((w, h, count, packed)) => {
            if count > 0 {
                state.log(format!(
                    "[Ext] Auto potong: {w}×{h}px → {count} bagian ({elapsed_ms:.0}ms)"
                ));
            }
            (
                [
                    (
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("application/x-manga-slices"),
                    ),
                    (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                ],
                packed,
            )
                .into_response()
        }
        Err(_) => (
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-manga-slices"),
            )],
            0u32.to_le_bytes().to_vec(),
        )
            .into_response(),
    }
}
