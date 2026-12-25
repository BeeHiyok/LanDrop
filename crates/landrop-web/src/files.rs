use super::paced::Demand;
use super::{access::Session, ApiError, ApiResult, WebState};
use axum::{
    body::Body,
    extract::{
        multipart::{Field, MultipartError},
        Path, Request, State,
    },
    http::{header, Method, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use futures_util::StreamExt;
use landrop_core::Core;
use landrop_core::{validate_relative, Delivery, DownloadKind, Phase, Received, Reservation};
use landrop_protocol::FileEntry;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;
use tokio::sync::OwnedSemaphorePermit;
use tokio::{fs, io::AsyncReadExt, sync::mpsc};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

const DOWNLOAD_TTL: Duration = Duration::from_secs(600);
const GIB: u64 = 1 << 30;
// Two multipart fields per file (including up to 1024 UTF-8 path bytes).
// This allowance is separate from the exact file byte counters below.
pub(super) const OVERHEAD: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Serialize)]
pub(super) struct Limits {
    pub file: u64,
    pub total: u64,
    pub files: usize,
    #[serde(skip)]
    pub ttl: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            file: 256 * GIB,
            total: 1024 * GIB,
            files: 10_000,
            ttl: DOWNLOAD_TTL,
        }
    }
}

impl Limits {
    pub(super) fn validate(&self, files: usize, largest: u64, total: u64) -> ApiResult<()> {
        if files > self.files || total > self.total || largest > self.file {
            return Err(ApiError(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "本批超过限制：单文件 {} GiB，每批 {} GiB、最多 {} 个文件，请拆分后重试",
                    self.file / GIB,
                    self.total / GIB,
                    self.files
                ),
            ));
        }
        Ok(())
    }
}
fn large() -> ApiError {
    ApiError(
        StatusCode::PAYLOAD_TOO_LARGE,
        "上传请求或字段过大，请检查文件清单".into(),
    )
}
fn space_error(error: anyhow::Error) -> ApiError {
    ApiError(StatusCode::INSUFFICIENT_STORAGE, error.to_string())
}
#[derive(serde::Deserialize)]
pub(super) struct Check {
    files: usize,
    largest: u64,
    total: u64,
}
pub(super) async fn preflight(
    State(state): State<WebState>,
    Json(batch): Json<Check>,
) -> ApiResult<Json<serde_json::Value>> {
    if batch.files == 0 || batch.largest > batch.total {
        return Err(ApiError::bad("无效的文件清单"));
    }
    state
        .limits
        .read()
        .validate(batch.files, batch.largest, batch.total)?;
    let root = state.core.download_dir();
    let _check = Reservation::new(root, batch.total)
        .await
        .map_err(space_error)?;
    Ok(Json(serde_json::json!({"ready":true})))
}
pub(super) fn malformed(e: MultipartError) -> ApiError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        large()
    } else {
        ApiError::bad("上传数据不完整或格式有误")
    }
}
/// Never remove thousands of files in the session lock, the native settings
/// callback or an HTTP worker, including XHR aborts and token resets.
pub(super) struct Cache {
    directory: Option<TempDir>,
    runtime: tokio::runtime::Handle,
}
impl Cache {
    fn new(directory: TempDir) -> Self {
        Self {
            directory: Some(directory),
            runtime: tokio::runtime::Handle::current(),
        }
    }
    pub fn path(&self) -> &std::path::Path {
        self.directory.as_ref().expect("live cache").path()
    }
}
impl Drop for Cache {
    fn drop(&mut self) {
        if let Some(dir) = self.directory.take() {
            self.runtime.spawn_blocking(move || drop(dir));
        }
    }
}

// XHR measures wire progress (including multipart bytes). Report the file
// actually being streamed separately so uneven file sizes never mislabel it.
#[derive(Serialize, Clone)]
pub(super) struct UploadView {
    id: Uuid,
    index: usize,
    current_file: String,
}
pub(super) type Uploads = Arc<parking_lot::Mutex<HashMap<Uuid, UploadView>>>;
struct Tracking {
    uploads: Uploads,
    id: Uuid,
}
impl Tracking {
    fn new(id: Uuid, session: &Session) -> ApiResult<Self> {
        let mut uploads = session.uploads.lock();
        if uploads.contains_key(&id) {
            return Err(ApiError::conflict());
        }
        uploads.insert(
            id,
            UploadView {
                id,
                index: 0,
                current_file: String::new(),
            },
        );
        Ok(Self {
            uploads: session.uploads.clone(),
            id,
        })
    }
    fn writing(&self, index: usize, path: String) {
        self.uploads.lock().insert(
            self.id,
            UploadView {
                id: self.id,
                index,
                current_file: path,
            },
        );
    }
}
impl Drop for Tracking {
    fn drop(&mut self) {
        self.uploads.lock().remove(&self.id);
    }
}

async fn small(gate: &Demand, mut field: Field<'_>, max: usize) -> ApiResult<String> {
    let mut data = Vec::new();
    if field.file_name().is_some() {
        return Err(ApiError::bad("无效的表单字段"));
    }
    while let Some(chunk) = gate.read(field.chunk()).await? {
        if data.len() + chunk.len() > max {
            return Err(large());
        }
        data.extend_from_slice(&chunk);
    }
    String::from_utf8(data).map_err(|_| ApiError::bad("字段不是 UTF-8"))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Offer {
    device_id: Uuid,
    // Optional for API clients which do not subscribe to browser events.
    page_id: Option<Uuid>,
    #[serde(default)]
    pairing_code: String,
    files: Vec<Item>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    path: String,
    name: String,
    size: u64,
}

pub(super) type Offers = Arc<parking_lot::Mutex<HashMap<Uuid, Pending>>>;
pub(super) struct Pending {
    core: Arc<Core>,
    files: Vec<FileEntry>,
    total: u64,
    tx: mpsc::Sender<Vec<u8>>,
    cancel: tokio_util::sync::CancellationToken,
    page_id: Option<Uuid>,
    offline_since: Option<Instant>,
    _slot: OwnedSemaphorePermit,
}

impl Pending {
    pub(super) fn keep_connected(
        &mut self,
        now: Instant,
        online: impl FnOnce(Uuid) -> bool,
    ) -> bool {
        // A live page may wait indefinitely for a human. Only reclaim a lost
        // sender (crash / network loss without pagehide), allowing SSE retries.
        let Some(page) = self.page_id else {
            return true;
        };
        if online(page) {
            self.offline_since = None;
        } else if now.saturating_duration_since(*self.offline_since.get_or_insert(now))
            >= Duration::from_secs(45)
        {
            self.cancel.cancel();
            return false;
        }
        true
    }

    fn ready_for(&self, id: Uuid, page: Option<Uuid>) -> bool {
        self.page_id == page
            && !self.cancel.is_cancelled()
            && !self.tx.is_closed()
            && self.core.transfer_phase(id) == Some(Phase::Transferring)
    }
}

pub(super) async fn offer(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Json(offer): Json<Offer>,
) -> ApiResult<Json<serde_json::Value>> {
    let limits = *state.limits.read();
    limits.validate(offer.files.len(), 0, 0)?;
    let mut files = Vec::with_capacity(offer.files.len());
    for item in offer.files {
        if item.name.is_empty()
            || item.name.contains(['/', '\\'])
            || item.path.rsplit('/').next() != Some(item.name.as_str())
        {
            return Err(ApiError::bad("文件名与相对路径不匹配"));
        }
        files.push(FileEntry {
            relative_path: item.path,
            size: item.size,
            modified_unix: 0,
            is_dir: false,
        });
    }
    let total =
        landrop_core::validate_manifest(&files).map_err(|e| ApiError::bad(e.to_string()))?;
    limits.validate(
        files.len(),
        files.iter().map(|f| f.size).max().unwrap_or(0),
        total,
    )?;
    let slot = state.offer_slots.clone().try_acquire_owned().map_err(|_| {
        ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "已有 8 批网页发送请求，请先完成或取消部分请求".into(),
        )
    })?;
    let (sender, host, device) = if offer.device_id == state.core.device_id() {
        drop(
            Reservation::new(state.core.download_dir(), total)
                .await
                .map_err(space_error)?,
        );
        (session.peer.clone(), Some(state.core.as_ref()), None)
    } else {
        let device = state
            .core
            .resolve_device(offer.device_id, &offer.pairing_code)
            .map_err(|e| ApiError::bad(e.to_string()))?;
        (state.core.clone(), None, Some(device))
    };
    if session.cancel.is_cancelled() {
        return Err(ApiError::unauthorized("会话已结束"));
    }
    let cancel = session.cancel.child_token();
    let mut changes = sender.changes();
    let (id, tx) = sender
        .offer_upload(host, device, files.clone(), cancel.clone())
        .map_err(|e| ApiError::bad(e.to_string()))?;
    let offers = session.offers.clone();
    offers.lock().insert(
        id,
        Pending {
            core: sender.clone(),
            files,
            total,
            tx,
            cancel,
            page_id: offer.page_id,
            offline_since: None,
            _slot: slot,
        },
    );
    // No HTTP request is held open for a human decision. Release rejected,
    // cancelled or abandoned offers even when the browser never posts a body.
    tokio::spawn(async move {
        while sender
            .transfer_phase(id)
            .is_some_and(|phase| !phase.finished())
        {
            if !offers.lock().contains_key(&id) {
                return; // Claimed by the HTTP body handler, which now owns the lease.
            }
            if changes.changed().await.is_err() {
                break;
            }
        }
        offers.lock().remove(&id);
    });
    Ok(Json(serde_json::json!({"transfer_id":id})))
}

pub(super) async fn upload(
    Extension(session): Extension<Session>,
    mut body: Request,
) -> ApiResult<Response> {
    let id = body
        .headers()
        .get("x-landrop-upload")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| ApiError::bad("请刷新网页，先发送接收请求"))?;
    let page = body
        .headers()
        .get("x-landrop-page")
        .map(|v| {
            v.to_str()
                .ok()
                .and_then(|s| s.parse().ok())
                .ok_or_else(ApiError::conflict)
        })
        .transpose()?;
    // Validate and consume a single grant under the same lock, before the
    // multipart extractor can poll a byte. Bad headers cannot burn a grant.
    let (approved, max) = {
        let mut offers = session.offers.lock();
        let item = offers.get(&id).ok_or_else(ApiError::conflict)?;
        if !item.ready_for(id, page) {
            return Err(ApiError::conflict());
        }
        let max = item.total.saturating_add(OVERHEAD);
        if body
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .is_some_and(|v| v > max)
        {
            return Err(large());
        }
        (offers.remove(&id).ok_or_else(ApiError::conflict)?, max)
    };
    axum::extract::DefaultBodyLimit::max(usize::try_from(max).unwrap_or(usize::MAX))
        .apply(&mut body);
    let tracking = Tracking::new(id, &session)?;
    tokio::select! {
        biased;
        _=approved.cancel.cancelled()=>return Err(ApiError::conflict()),
        _=approved.tx.closed()=>return Err(ApiError::conflict()),
        result=stream_upload(body,&approved,&tracking)=>result?,
    }
    Ok(Json(serde_json::json!({"transfer_id":id})).into_response())
}

async fn stream_upload(request: Request, approved: &Pending, tracking: &Tracking) -> ApiResult<()> {
    use landrop_core::CHUNK_SIZE as BLOCK;
    let (gate, mut body) = Demand::multipart(request).await?;
    let mismatch = || ApiError::bad("上传内容与接收方同意的清单不一致，请重新发送");
    for (i, entry) in approved.files.iter().enumerate() {
        let path = gate.read(body.next_field()).await?.ok_or_else(mismatch)?;
        if path.name() != Some("relative_path")
            || small(&gate, path, 1024).await? != entry.relative_path
        {
            return Err(mismatch());
        }
        let mut field = gate.read(body.next_field()).await?.ok_or_else(mismatch)?;
        if field.name() != Some("files")
            || field.file_name() != entry.relative_path.rsplit('/').next()
        {
            return Err(mismatch());
        }
        tracking.writing(i + 1, entry.relative_path.clone());
        let mut left = entry.size;
        let mut block = Vec::with_capacity(left.min(BLOCK as u64) as usize);
        while let Some(bytes) = gate.read(field.chunk()).await? {
            let mut data = bytes.as_ref();
            if data.len() as u64 > left {
                return Err(mismatch());
            }
            while !data.is_empty() {
                let n = data.len().min(BLOCK - block.len());
                block.extend_from_slice(&data[..n]);
                left -= n as u64;
                data = &data[n..];
                if block.len() == BLOCK || left == 0 {
                    approved
                        .tx
                        .send(block)
                        .await
                        .map_err(|_| ApiError::conflict())?;
                    block = Vec::with_capacity(left.min(BLOCK as u64) as usize);
                }
            }
        }
        if left != 0 {
            return Err(mismatch());
        }
    }
    if gate.read(body.next_field()).await?.is_some() {
        return Err(mismatch());
    }
    approved
        .tx
        .send(Vec::new())
        .await
        .map_err(|_| ApiError::conflict())
}

pub(super) struct Group {
    pub dir: Cache,
    pub files: Vec<landrop_protocol::FileEntry>,
    _slot: OwnedSemaphorePermit,
}
struct Artifact {
    group: Arc<Group>,
    expires: Instant,
    descriptor: Download,
}

#[derive(Clone, Serialize)]
pub(super) struct Download {
    transfer_id: Uuid,
    name: String,
    size: u64,
    expires_ms: u64,
    url: String,
    archive: bool,
    items: usize,
}

#[derive(Default)]
pub(super) struct Downloads {
    entries: HashMap<String, Artifact>,
    pub version: u64,
}
impl Downloads {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.version += 1;
    }
    pub fn prune(&mut self, now: Instant) {
        let n = self.entries.len();
        self.entries.retain(|_, v| v.expires > now);
        if self.entries.len() != n {
            self.version += 1;
        }
    }
    pub fn list(&self) -> Vec<Download> {
        let mut items: Vec<_> = self
            .entries
            .values()
            .filter(|a| a.expires > Instant::now())
            .map(|a| a.descriptor.clone())
            .collect();
        items.sort_by(|a, b| b.archive.cmp(&a.archive).then(a.name.cmp(&b.name)));
        items
    }
    fn register(
        &mut self,
        id: Uuid,
        received: Received,
        ttl: Duration,
        slot: OwnedSemaphorePermit,
    ) {
        let expires = Instant::now() + ttl;
        let expires_ms = (SystemTime::now() + ttl)
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let group = Arc::new(Group {
            dir: Cache::new(received.directory),
            files: received.files,
            _slot: slot,
        });
        let count = group.files.iter().filter(|f| !f.is_dir).count();
        let mut register = |name: String, size: u64, archive: bool, items: usize| {
            let key = Uuid::new_v4().simple().to_string();
            let descriptor = Download {
                transfer_id: id,
                name,
                size,
                expires_ms,
                url: format!("/api/download/{key}"),
                archive,
                items,
            };
            self.entries.insert(
                key,
                Artifact {
                    group: group.clone(),
                    expires,
                    descriptor,
                },
            );
        };
        // A large batch gets one link instead of rendering 10,000 links or
        // triggering 10,000 browser prompts. Preserve empty directories too.
        if count != 1 || group.files.len() > 1 || group.files[0].relative_path.contains('/') {
            register(
                format!("LanDrop-{}.zip", &id.simple().to_string()[..8]),
                group.files.iter().map(|f| f.size).sum(),
                true,
                group.files.len(),
            );
        }
        if count <= 128 {
            for file in group.files.iter().filter(|f| !f.is_dir) {
                register(file.relative_path.clone(), file.size, false, 1);
            }
        }
        self.version += 1;
    }
    fn take(&mut self, key: &str) -> Option<Artifact> {
        let a = self.entries.remove(key)?;
        // A batch must not re-issue any already consumed single-file link.
        // First individual download switches this batch to individual mode.
        self.entries.retain(|_, other| {
            !Arc::ptr_eq(&other.group, &a.group)
                || !(a.descriptor.archive || other.descriptor.archive)
        });
        self.version += 1;
        (a.expires > Instant::now()).then_some(a)
    }
}

pub(super) async fn accept(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let core = state.controller(&session, id)?;
    let job = core
        .snapshot()
        .transfers
        .into_iter()
        .find(|t| t.transfer_id == id && t.phase == Phase::Pending)
        .ok_or_else(ApiError::conflict)?;
    let limits = *state.limits.read();
    limits.validate(job.files, job.largest_file, job.total)?;
    let check = Reservation::new(core.download_dir(), job.total)
        .await
        .map_err(space_error)?;
    drop(check);
    if session.cancel.is_cancelled() {
        return Err(ApiError::unauthorized("会话已结束"));
    }
    let permit = state
        .receive_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::busy())?;
    let rx = core.accept_temporary(id).ok_or_else(ApiError::conflict)?;
    let recipient = if job.local {
        session.peer.clone()
    } else {
        state.core.clone()
    };
    tokio::spawn(async move {
        tokio::select! {
            biased;
            _=session.cancel.cancelled()=>{recipient.cancel_transfer(id);}
            result=rx=>if let Ok(received)=result{
                let mut downloads=session.downloads.lock();
                if !session.cancel.is_cancelled(){downloads.register(id,received,limits.ttl,permit);}
            }
        }
    });
    Ok(Json(serde_json::json!({"accepted":true})).into_response())
}

pub(super) async fn download(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path(key): Path<String>,
    method: Method,
) -> ApiResult<Response> {
    if method != Method::GET {
        return Err(ApiError(
            StatusCode::METHOD_NOT_ALLOWED,
            "仅支持 GET".into(),
        ));
    }
    let missing = || ApiError(StatusCode::NOT_FOUND, "此下载链接已使用或过期".into());
    let (artifact, mut delivery) = {
        let mut downloads = session.downloads.lock();
        let info = &downloads
            .entries
            .get(&key)
            .filter(|a| a.expires > Instant::now())
            .ok_or_else(missing)?
            .descriptor;
        let kind = if info.archive {
            DownloadKind::Zip
        } else {
            DownloadKind::File
        };
        let delivery = state
            .core
            .begin_download(&session.peer, &info.name, info.size, kind)
            .ok_or_else(ApiError::busy)?;
        (downloads.take(&key).ok_or_else(missing)?, delivery)
    };
    if artifact.descriptor.archive {
        let disposition = format!("attachment; filename=\"{}\"", artifact.descriptor.name);
        return Ok((
            [
                (header::CONTENT_TYPE, "application/zip".to_string()),
                (header::CONTENT_DISPOSITION, disposition),
            ],
            measured(
                super::archive::download(artifact.group, session.cancel),
                delivery,
            ),
        )
            .into_response());
    }
    let relative = validate_relative(&artifact.descriptor.name).map_err(|_| missing())?;
    let file = fs::File::open(artifact.group.dir.path().join(&relative))
        .await
        .map_err(|_| missing())?;
    let name = relative
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or_else(missing)?;
    let disposition = format!(
        "attachment; filename=\"LanDrop\"; filename*=UTF-8''{}",
        utf8_percent_encode(name, NON_ALPHANUMERIC)
    );
    let length = artifact.descriptor.size.to_string();
    // Move the lease into the body. The final token's directory survives
    // until the response is read or dropped, including interrupted downloads.
    if artifact.descriptor.size == 0 {
        // A zero-length response can be dropped without ever polling its body.
        delivery.complete().map_err(|_| missing())?;
    }
    let stream = ReaderStream::with_capacity(file.take(artifact.descriptor.size), 128 * 1024).map(
        move |chunk| {
            let _lease = &artifact;
            chunk
        },
    );
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CONTENT_LENGTH, length),
        ],
        measured(Body::from_stream(stream), delivery),
    )
        .into_response())
}

/// No extra file copy or buffering. Cancellation interrupts the response with
/// an error, not a valid EOF, even for chunked ZIP downloads.
fn measured(body: Body, delivery: Delivery) -> Body {
    let stream = futures_util::stream::try_unfold(
        (body.into_data_stream(), delivery),
        |(mut input, mut delivery)| async move {
            let chunk = tokio::select! {
                biased;
                _=delivery.cancelled()=>return Err(std::io::Error::from(std::io::ErrorKind::Interrupted)),
                data=input.next()=>data,
            };
            if let Some(chunk) = chunk {
                let bytes = chunk.map_err(std::io::Error::other)?;
                delivery.advance(bytes.len())?;
                Ok(Some((bytes, (input, delivery))))
            } else {
                delivery.complete()?;
                Ok(None)
            }
        },
    );
    Body::from_stream(stream)
}
