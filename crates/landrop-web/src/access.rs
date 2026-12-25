use super::{files::Downloads, ApiError, ApiResult, WebState};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Extension, Json,
};
use if_addrs::IfAddr;
use landrop_core::Core;
use parking_lot::Mutex;
use serde::Deserialize;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SESSION_TTL: Duration = Duration::from_secs(8 * 3600);
const MAX_SESSIONS: usize = 16;
pub(super) const QR_TTL: Duration = Duration::from_secs(90);

pub(super) struct Network {
    pub urls: Vec<String>,
    subnets: Vec<(Ipv4Addr, Ipv4Addr)>,
    pub cookie: String,
    port: u16,
}

impl Network {
    pub fn new(port: u16) -> Self {
        let mut interfaces = Vec::new();
        for ifc in if_addrs::get_if_addrs().unwrap_or_default() {
            let IfAddr::V4(addr) = ifc.addr else { continue };
            let ip = addr.ip;
            if !ip.is_private() || addr.prefixlen == 0 {
                continue;
            }
            let name = ifc.name.to_ascii_lowercase();
            let virtual_nic = [
                "vethernet",
                "virtual",
                "vmware",
                "docker",
                "wsl",
                "vpn",
                "tunnel",
                "zerotier",
            ]
            .iter()
            .any(|s| name.contains(s));
            interfaces.push((virtual_nic, ip, addr.netmask));
        }
        interfaces.sort_unstable_by_key(|(virtual_nic, ip, _)| {
            (*virtual_nic, ip.octets()[0] != 192, *ip)
        });
        interfaces.dedup_by_key(|(_, ip, _)| *ip);
        let mut urls: Vec<_> = interfaces
            .iter()
            .map(|(_, ip, _)| format!("http://{ip}:{port}"))
            .collect();
        urls.push(format!("http://127.0.0.1:{port}"));
        let subnets = interfaces
            .into_iter()
            .map(|(_, ip, mask)| (ip, mask))
            .collect();
        Self {
            urls,
            subnets,
            cookie: format!("landrop_{port}"),
            port,
        }
    }
    fn permits(&self, ip: IpAddr) -> bool {
        if ip.is_loopback() {
            return true;
        }
        let IpAddr::V4(v4) = ip else {
            return false;
        };
        v4.is_private()
            && self.subnets.iter().any(|(host, mask)| {
                let mask = u32::from(*mask);
                u32::from(v4) & mask == u32::from(*host) & mask
            })
    }
    fn valid_host(&self, host: &str) -> bool {
        host == format!("localhost:{}", self.port)
            || self
                .urls
                .iter()
                .any(|url| url.strip_prefix("http://") == Some(host))
    }
}

pub(super) fn random_key() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[derive(Clone)]
pub(super) struct Session {
    key: String,
    pub cancel: CancellationToken,
    pub downloads: Arc<Mutex<Downloads>>,
    pub uploads: super::files::Uploads,
    pub offers: super::files::Offers,
    expires: Instant,
    pub peer: Arc<Core>,
    streams: Streams,
}

// Cookies are shared by tabs, but a selected File belongs to one document.
// Count overlapping feeds so reconnecting a tab cannot invalidate the new feed.
type Streams = Arc<Mutex<HashMap<Option<Uuid>, usize>>>;

impl Session {
    fn new(host: &Core, platform: &str) -> Self {
        Self {
            key: random_key(),
            peer: Arc::new(host.browser_endpoint(platform)),
            streams: Arc::default(),
            cancel: CancellationToken::new(),
            downloads: Arc::default(),
            uploads: Default::default(),
            offers: Default::default(),
            expires: Instant::now() + SESSION_TTL,
        }
    }
    pub fn open_stream(&self, page: Option<Uuid>) -> StreamGuard {
        *self.streams.lock().entry(page).or_default() += 1;
        StreamGuard(self.streams.clone(), page)
    }
    fn online(&self) -> bool {
        !self.streams.lock().is_empty()
            && !self.cancel.is_cancelled()
            && self.expires > Instant::now()
    }
    fn prune_offers(&self, now: Instant) {
        let streams = self.streams.lock();
        self.offers
            .lock()
            .retain(|_, offer| offer.keep_connected(now, |page| streams.contains_key(&Some(page))));
    }
    fn revoke(&self) {
        self.cancel.cancel();
        self.peer.disconnect_browser();
        self.offers.lock().clear();
        self.downloads.lock().clear();
    }
}

pub(super) struct StreamGuard(Streams, Option<Uuid>);
impl Drop for StreamGuard {
    fn drop(&mut self) {
        let mut feeds = self.0.lock();
        if let Some(count) = feeds.get_mut(&self.1) {
            *count -= 1;
            if *count == 0 {
                feeds.remove(&self.1);
            }
        }
    }
}

pub(super) struct Access {
    token: String,
    ticket: Option<(String, Instant)>,
    sessions: HashMap<String, Session>,
}

impl Access {
    pub fn new(token: String) -> Self {
        Self {
            token,
            ticket: None,
            sessions: HashMap::new(),
        }
    }
    pub fn ticket(&mut self) -> String {
        let secret = Uuid::new_v4().simple().to_string();
        self.ticket = Some((secret.clone(), Instant::now() + QR_TTL));
        secret
    }
    pub fn revoke_ticket(&mut self) {
        self.ticket = None;
    }
    pub fn has_ticket(&self) -> bool {
        self.ticket
            .as_ref()
            .is_some_and(|(_, end)| *end > Instant::now())
    }
    pub fn reset(&mut self, new_token: String) {
        for (_, session) in self.sessions.drain() {
            session.revoke();
        }
        self.ticket = None;
        self.token = new_token;
    }
    pub fn prune(&mut self) {
        let now = Instant::now();
        self.sessions.retain(|_, s| {
            if now >= s.expires {
                s.revoke();
                false
            } else {
                s.downloads.lock().prune(now);
                s.prune_offers(now);
                true
            }
        });
        if self.ticket.as_ref().is_some_and(|(_, t)| now >= *t) {
            self.ticket = None;
        }
    }
    pub fn count(&self) -> usize {
        self.sessions.len()
    }
    pub fn uploading(&self) -> bool {
        self.sessions.values().any(|s| !s.uploads.lock().is_empty())
    }
    pub fn browsers(&self) -> impl Iterator<Item = &Core> {
        self.sessions
            .values()
            .filter(|s| s.online())
            .map(|s| s.peer.as_ref())
    }
    fn login(
        &mut self,
        key: &str,
        old: Option<&str>,
        host: &Core,
        platform: &str,
    ) -> ApiResult<Session> {
        self.prune();
        let one_time = self.ticket.as_ref().is_some_and(|(t, _)| t == key);
        if key.is_empty() || !(key == self.token || one_time) {
            return Err(ApiError::unauthorized("访问令牌不正确，或二维码已失效"));
        }
        // Re-scanning on a logged-in browser must not discard pending downloads.
        if let Some(s) = self.session(old) {
            if one_time {
                self.ticket = None;
            }
            return Ok(s);
        }
        if self.sessions.len() >= MAX_SESSIONS {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "浏览器连接过多，请在电脑端重置令牌".into(),
            ));
        }
        if one_time {
            self.ticket = None;
        }
        let session = Session::new(host, platform);
        self.sessions.insert(session.key.clone(), session.clone());
        Ok(session)
    }
    fn logout(&mut self, key: &str) {
        if let Some(session) = self.sessions.remove(key) {
            session.revoke();
        }
    }
    fn session(&self, key: Option<&str>) -> Option<Session> {
        self.sessions
            .get(key?)
            .filter(|s| s.expires > Instant::now() && !s.cancel.is_cancelled())
            .cloned()
    }
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .find_map(|(k, v)| (k == name).then_some(v))
}

fn validate(state: &WebState, req: &mut Request) -> ApiResult<()> {
    let headers = req.headers();
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let origin = headers.get(header::ORIGIN);
    if !state.network.valid_host(host)
        || !req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .is_some_and(|a| state.network.permits(a.0.ip()))
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "仅允许从本机或同一私有子网访问".into(),
        ));
    }
    let api = req.uri().path().starts_with("/api/");
    if (req.method() != Method::GET && req.method() != Method::HEAD || origin.is_some())
        && (headers.get_all(header::ORIGIN).iter().count() != 1
            || origin.and_then(|h| h.to_str().ok()) != Some(format!("http://{host}").as_str()))
    {
        return Err(ApiError(StatusCode::FORBIDDEN, "需要有效的同源请求".into()));
    }
    if api
        && headers
            .get("sec-fetch-site")
            .is_some_and(|s| s != "same-origin" && s != "none")
    {
        return Err(ApiError(StatusCode::FORBIDDEN, "无法跨站访问".into()));
    }
    if api && !(req.uri().path() == "/api/session" && req.method() == Method::POST) {
        let session = state
            .access
            .lock()
            .session(cookie(headers, &state.network.cookie))
            .ok_or_else(|| ApiError::unauthorized("请使用电脑端的 Web 访问令牌连接"))?;
        req.extensions_mut().insert(session);
    }
    Ok(())
}

pub(super) async fn middleware(
    State(state): State<WebState>,
    mut req: Request,
    next: Next,
) -> Response {
    // Run before body extractors: invalid clients never reach the multipart or JSON parser.
    let mut response = match validate(&state, &mut req) {
        Ok(()) => next.run(req).await,
        Err(e) => e.into_response(),
    };
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; img-src 'self' data:"));
    response
}

#[derive(Deserialize, Default)]
pub(super) struct Login {
    token: String,
}

pub(super) async fn login(
    State(state): State<WebState>,
    headers: HeaderMap,
    body: Option<Json<Login>>,
) -> ApiResult<Response> {
    let key = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .or_else(|| body.as_ref().map(|j| j.token.as_str()))
        .unwrap_or("");
    let name = &state.network.cookie;
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let platform = if ua.contains("Android") {
        "Android 浏览器"
    } else if ua.contains("iPhone") {
        "iPhone"
    } else if ua.contains("iPad") {
        "iPad"
    } else if ua.contains("Windows") {
        "Windows 浏览器"
    } else {
        "Web 浏览器"
    };
    let session = state
        .access
        .lock()
        .login(key, cookie(&headers, name), &state.core, platform)?;
    let value = format!(
        "{name}={}; Path=/api; HttpOnly; SameSite=Strict; Max-Age={}",
        session.key,
        SESSION_TTL.as_secs()
    );
    Ok((
        [(header::SET_COOKIE, value)],
        Json(serde_json::json!({"authenticated":true})),
    )
        .into_response())
}

pub(super) async fn logout(
    State(state): State<WebState>,
    Extension(s): Extension<Session>,
) -> Response {
    state.access.lock().logout(&s.key);
    let value = format!(
        "{}=; Path=/api; HttpOnly; SameSite=Strict; Max-Age=0",
        state.network.cookie
    );
    (
        [(header::SET_COOKIE, value)],
        Json(serde_json::json!({"authenticated":false})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_and_single_use_grants() {
        let tmp = tempfile::tempdir().unwrap();
        let host = Core::new_with_download_dir("test", tmp.path(), tmp.path()).unwrap();
        let mut a = Access::new("primary".into());
        let ticket = a.ticket();
        let s = a.login(&ticket, None, &host, "Web").unwrap();
        assert_ne!(s.key, "primary");
        assert!(a.login(&ticket, None, &host, "Web").is_err());
        a.sessions.get_mut(&s.key).unwrap().expires = Instant::now();
        a.prune();
        assert!(s.cancel.is_cancelled());
        let ticket = a.ticket();
        a.ticket.as_mut().unwrap().1 = Instant::now();
        assert!(a.login(&ticket, None, &host, "Web").is_err());
    }
    #[test]
    fn subnet_gate_excludes_routed_and_public_clients() {
        let n = Network {
            urls: vec![],
            cookie: "test".into(),
            port: 8080,
            subnets: vec![(
                "192.168.42.12".parse().unwrap(),
                "255.255.255.0".parse().unwrap(),
            )],
        };
        for addr in ["192.168.42.4", "127.0.0.1"] {
            assert!(n.permits(addr.parse().unwrap()));
        }
        for addr in ["192.168.41.1", "172.19.0.1", "203.0.113.1"] {
            assert!(!n.permits(addr.parse().unwrap()));
        }
    }
}
