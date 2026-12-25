//! The listener is disposable. Only the core owns the LAN transfer runtime.
//! Static assets are embedded, so a single Windows binary is sufficient.
mod access;
mod capacity;
mod files;
pub use capacity::Capacity;
mod archive;
mod paced;
use access::{Access, Network, Session};
use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{header, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Extension, Json, Router,
};
use futures_util::{stream, Stream};
use landrop_core::{Core, Snapshot};
use parking_lot::Mutex;
use serde::Serialize;
use std::{
    convert::Infallible,
    net::{SocketAddr, TcpListener},
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tokio::sync::{watch, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const HTML: &str = include_str!("../../../apps/web/static/index.html");
const CSS: &str = include_str!("../../../apps/web/static/style.css");
const JS: &str = include_str!("../../../apps/web/static/app.js");

#[derive(Clone)]
struct WebState {
    core: Arc<Core>,
    network: Arc<parking_lot::RwLock<Network>>,
    access: Arc<Mutex<Access>>,
    limits: Arc<parking_lot::RwLock<files::Limits>>,
    offer_slots: Arc<Semaphore>,
    receive_slots: Arc<Semaphore>,
    feeds: Arc<Semaphore>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BrowserDevice {
    pub id: Uuid,
    pub name: String,
}
impl BrowserDevice {
    fn from_peer(peer: &Core) -> Self {
        Self {
            id: peer.device_id(),
            name: peer.name().to_owned(),
        }
    }
}

pub struct WebService {
    address: SocketAddr,
    urls: Vec<String>,
    token: String,
    state: WebState,
    shutdown: CancellationToken,
    thread: Option<JoinHandle<()>>,
}

impl WebService {
    pub fn start(core: Arc<Core>) -> anyhow::Result<Self> {
        let cfg = core.network_config();
        Self::start_on(core, &cfg)
    }
    pub fn start_on(core: Arc<Core>, cfg: &landrop_core::NetworkConfig) -> anyhow::Result<Self> {
        let capacity = Capacity::load(&core)?;
        Self::serve(core, capacity.checked()?, cfg)
    }
    #[cfg(test)]
    fn start_with(core: Arc<Core>, limits: files::Limits) -> anyhow::Result<Self> {
        let cfg = core.network_config();
        Self::serve(core, limits, &cfg)
    }
    fn serve(
        core: Arc<Core>,
        limits: files::Limits,
        cfg: &landrop_core::NetworkConfig,
    ) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", cfg.http)).map_err(|e| {
            anyhow::anyhow!(landrop_core::bind_error("网页服务 HTTP", cfg.http, &e))
        })?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let token = access::random_key();
        let network = Network::new(address.port(), cfg);
        let urls = network.urls.clone();
        let state = WebState {
            core,
            network: Arc::new(parking_lot::RwLock::new(network)),
            access: Arc::new(Mutex::new(Access::new(token.clone()))),
            limits: Arc::new(parking_lot::RwLock::new(limits)),
            // Bound retained manifests before admission. Every admitted job
            // can start once approved; there is no second, fallible slot race.
            offer_slots: Arc::new(Semaphore::new(8)),
            receive_slots: Arc::new(Semaphore::new(8)),
            feeds: Arc::new(Semaphore::new(32)),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("landrop-http")
            .build()?;
        let listener = {
            let _enter = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        let shutdown = CancellationToken::new();
        let stop = shutdown.clone();
        let app = router(state.clone());
        let sessions = state.access.clone();
        let thread = thread::Builder::new()
            .name("landrop-web".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let service = app.into_make_service_with_connect_info::<SocketAddr>();
                    tokio::spawn(async move {
                        let mut sweep = tokio::time::interval(Duration::from_secs(1));
                        loop {
                            sweep.tick().await;
                            sessions.lock().prune();
                        }
                    });
                    // Do not wait on infinite SSE or an idle, partial multipart body.
                    tokio::select! {
                        _=stop.cancelled()=>{},
                        _=axum::serve(listener,service)=>{},
                    }
                });
                runtime.shutdown_timeout(Duration::from_secs(2));
            })?;
        state
            .core
            .record_service(format!("Web HTTP 监听 {address}"));
        Ok(Self {
            address,
            urls,
            token,
            state,
            shutdown,
            thread: Some(thread),
        })
    }
    pub fn address(&self) -> SocketAddr {
        self.address
    }
    pub fn capacity(&self) -> Capacity {
        Capacity::from(*self.state.limits.read())
    }
    /// A local desktop choice only. Already running jobs retain the limits
    /// with which they were admitted; no session or download is revoked.
    pub fn set_capacity(&mut self, capacity: Capacity) -> anyhow::Result<()> {
        let limits = capacity.checked()?;
        capacity.save(&self.state.core)?;
        *self.state.limits.write() = limits;
        Ok(())
    }
    pub fn url(&self) -> String {
        self.urls[0].clone()
    }
    pub fn urls(&self) -> &[String] {
        &self.urls
    }
    /// Update allowed Host headers and subnet checks without dropping any
    /// already accepted upload or download on a still connected adapter.
    pub fn refresh_network(&mut self) {
        let network = Network::new(self.address.port(), &self.state.core.network_config());
        self.urls = network.urls.clone();
        *self.state.network.write() = network;
        self.revoke_link();
    }
    pub fn token(&self) -> &str {
        &self.token
    }
    pub fn sessions(&self) -> usize {
        self.state.access.lock().count()
    }
    pub fn uploading(&self) -> bool {
        self.state.access.lock().uploading()
    }
    pub fn browsers(&self) -> Vec<BrowserDevice> {
        let mut result: Vec<_> = self
            .state
            .access
            .lock()
            .browsers()
            .map(BrowserDevice::from_peer)
            .collect();
        result.sort_by(|a, b| a.name.cmp(&b.name));
        result
    }
    pub fn send_to_browser(&self, id: Uuid, paths: Vec<std::path::PathBuf>) -> Option<Uuid> {
        self.state
            .access
            .lock()
            .browsers()
            .find(|p| p.device_id() == id)
            .map(|p| self.state.core.send_to_browser(p, paths))
    }
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
    pub fn rotate_token(&mut self) {
        self.revoke_link();
        self.token = access::random_key();
        self.state.access.lock().reset(self.token.clone());
    }
    /// A QR code contains a *separate*, single-use fragment, never the
    /// master credential or a query string. The browser erases it on load.
    pub fn issue_link(&self, endpoint: usize) -> (String, Duration) {
        let url = self.urls().get(endpoint).unwrap_or(&self.urls()[0]);
        let mut access = self.state.access.lock();
        access.revoke_ticket(&self.state.core);
        let key = access.ticket();
        let mut link = format!("{url}/#join={key}");
        if let Some(addr) = url
            .strip_prefix("http://")
            .and_then(|s| s.parse::<std::net::SocketAddrV4>().ok())
        {
            if let Ok(uri) = self.state.core.issue_native_link(*addr.ip(), Some(&key)) {
                if let Some((_, native)) = uri.split_once('#') {
                    link.push('&');
                    link.push_str(native);
                    access.combined = true;
                }
            }
        }
        (link, access::QR_TTL)
    }
    pub fn revoke_link(&self) {
        self.state.access.lock().revoke_ticket(&self.state.core);
    }
    pub fn link_available(&self) -> bool {
        let a = self.state.access.lock();
        a.has_ticket() && (!a.combined || self.state.core.link_available())
    }
    pub fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.revoke_link();
            self.state.access.lock().reset(String::new());
            self.shutdown.cancel();
            let _ = thread.join();
            self.token.clear();
            self.state
                .core
                .record_service(format!("Web HTTP 已停止 {}", self.address));
        }
    }
}
impl Drop for WebService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug)]
struct ApiError(StatusCode, String);
type ApiResult<T> = Result<T, ApiError>;
impl ApiError {
    fn unauthorized(s: &str) -> Self {
        Self(StatusCode::UNAUTHORIZED, s.into())
    }
    fn bad(s: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, s.into())
    }
    fn busy() -> Self {
        Self(
            StatusCode::TOO_MANY_REQUESTS,
            "传输任务较多，请先完成下载或稍后再试".into(),
        )
    }
    fn conflict() -> Self {
        Self(
            StatusCode::CONFLICT,
            "请求已由另一端处理，或传输已结束".into(),
        )
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({"error":self.1}))).into_response()
    }
}

fn router(state: WebState) -> Router {
    Router::new()
        .route("/", get(|| async { axum::response::Html(HTML) }))
        .route(
            "/style.css",
            get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], CSS) }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    JS,
                )
            }),
        )
        .route(
            "/api/session",
            post(access::login).layer(DefaultBodyLimit::max(2048)),
        )
        .route("/api/logout", post(access::logout))
        .route("/api/state", get(api_state))
        .route("/api/events", get(events))
        .route(
            "/api/transfers/check",
            post(files::preflight).layer(DefaultBodyLimit::max(2048)),
        )
        .route(
            "/api/transfers/offer",
            post(files::offer).layer(DefaultBodyLimit::max(32 * 1024 * 1024)),
        )
        .route("/api/transfers/upload", post(files::upload))
        .route("/api/transfers/{id}/cancel", post(cancel))
        .route("/api/incoming/{id}/accept", post(files::accept))
        .route("/api/incoming/{id}/reject", post(reject))
        .route("/api/download/{key}", get(files::download))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            access::middleware,
        ))
        .with_state(state)
}

#[derive(Serialize)]
struct View {
    authenticated: bool,
    web_url: String,
    browser: BrowserDevice,
    limits: files::Limits,
    uploads: Vec<files::UploadView>,
    #[serde(flatten)]
    core: Snapshot,
    // Omit unchanged download lists from subsequent progress events.
    #[serde(skip_serializing_if = "Option::is_none")]
    downloads: Option<Vec<files::Download>>,
}
impl WebState {
    fn controller<'a>(&'a self, session: &'a Session, id: Uuid) -> ApiResult<&'a Core> {
        if session
            .peer
            .snapshot()
            .transfers
            .iter()
            .any(|j| j.transfer_id == id && !j.phase.finished())
        {
            return Ok(&session.peer);
        }
        if self
            .core
            .snapshot()
            .transfers
            .iter()
            .any(|j| j.transfer_id == id && !j.phase.finished() && !j.local)
        {
            return Ok(&self.core);
        }
        Err(ApiError::conflict())
    }
    fn view(&self, session: &Session, include_downloads: bool) -> View {
        let mut core = self.core.snapshot();
        // Host-side copies of direct jobs are private to the desktop. Each
        // browser gets only its own end and shared network jobs.
        core.transfers.retain(|t| !t.local);
        core.transfers.extend(session.peer.snapshot().transfers);
        core.transfers
            .sort_by_key(|t| std::cmp::Reverse(t.updated_ms));
        View {
            authenticated: true,
            web_url: self.network.read().urls[0].clone(),
            core,
            browser: BrowserDevice::from_peer(&session.peer),
            limits: *self.limits.read(),
            uploads: session.uploads.lock().values().cloned().collect(),
            downloads: include_downloads.then(|| session.downloads.lock().list()),
        }
    }
}
async fn api_state(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
) -> Json<View> {
    Json(state.view(&session, true))
}

struct Feed {
    state: WebState,
    session: Session,
    revision: watch::Receiver<u64>,
    file_version: Option<u64>,
    peer_changes: watch::Receiver<u64>,
    _online: access::StreamGuard,
    last_sync: Instant,
    last_json: String,
    tick: tokio::time::Interval,
    _permit: tokio::sync::OwnedSemaphorePermit,
}
impl Feed {
    async fn next(&mut self) -> Option<Result<Event, Infallible>> {
        loop {
            tokio::select! {
                biased;
                _=self.session.cancel.cancelled()=>return None,
                _=self.tick.tick()=>{}
            }
            let version = self.session.downloads.lock().version;
            let changed = self.file_version != Some(version);
            if !changed
                && self.session.uploads.lock().is_empty()
                && !self.revision.has_changed().unwrap_or(false)
                && !self.peer_changes.has_changed().unwrap_or(false)
                && self.last_sync.elapsed() < Duration::from_secs(1)
            {
                continue;
            }
            self.last_sync = Instant::now();
            self.revision.borrow_and_update();
            self.peer_changes.borrow_and_update();
            self.file_version = Some(version);
            let json = serde_json::to_string(&self.state.view(&self.session, changed)).ok()?;
            if !changed && json == self.last_json {
                continue;
            }
            self.last_json = json.clone();
            return Some(Ok(Event::default().data(json)));
        }
    }
}

#[derive(serde::Deserialize)]
struct FeedPage {
    page_id: Option<Uuid>,
}

async fn events(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Query(page): Query<FeedPage>,
) -> ApiResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let mut tick = tokio::time::interval(Duration::from_millis(125));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let feed = Feed {
        _permit: state
            .feeds
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::busy())?,
        _online: session.open_stream(page.page_id),
        peer_changes: session.peer.changes(),
        revision: state.core.changes(),
        state,
        session,
        file_version: None,
        last_sync: Instant::now(),
        last_json: String::new(),
        tick,
    };
    let stream = stream::unfold(feed, |mut feed| async move {
        feed.next().await.map(|event| (event, feed))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(8))))
}

async fn cancel(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    if !state.controller(&session, id)?.cancel_transfer(id) {
        return Err(ApiError::conflict());
    }
    Ok(Json(serde_json::json!({"cancelled":true})).into_response())
}
async fn reject(
    State(state): State<WebState>,
    Extension(session): Extension<Session>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    if !state.controller(&session, id)?.accept_transfer(id, false) {
        return Err(ApiError::conflict());
    }
    Ok(Json(serde_json::json!({"accepted":false})).into_response())
}
#[cfg(test)]
mod tests;
