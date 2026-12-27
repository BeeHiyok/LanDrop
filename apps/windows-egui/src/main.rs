#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod capacity;
mod connect;
mod desk;
mod destination;
mod network;
mod pin;
#[cfg(windows)]
mod single;
mod style;
#[cfg(test)]
mod tests;

use eframe::egui::*;
use landrop_core::{Core, Phase, Snapshot};
use landrop_web::WebService;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};
use style::*;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Dialog {
    Settings,
    Network,
    Diagnostic,
    Manual,
    Pair(Uuid),
    Incoming(Uuid),
}

struct Target {
    id: Uuid,
    name: String,
    hint: String,
    browser: bool,
    paired: bool,
}

struct Item {
    path: PathBuf,
    size: Option<u64>,
}

type Selection = Result<Vec<Item>, String>;

#[derive(Default)]
struct Basket {
    items: Vec<Item>,
    revision: u64,
    // A completed transfer clears only the selection it actually sent.
    sending: HashMap<Uuid, u64>,
    picking: Option<mpsc::Receiver<Selection>>,
}
impl Basket {
    fn edit(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
    fn busy(&self) -> bool {
        self.picking.is_some() || self.sending.values().any(|r| *r == self.revision)
    }
    fn reconcile(&mut self, snapshot: &Snapshot) {
        let mut clear = false;
        self.sending.retain(|id, r| {
            let Some(job) = snapshot.transfers.iter().find(|job| job.transfer_id == *id) else {
                return false;
            };
            if job.phase == Phase::Completed && *r == self.revision {
                clear = true;
            }
            !job.phase.finished()
        });
        if clear {
            self.items.clear();
            self.edit();
        }
    }
    fn add(&mut self, items: Vec<Item>) {
        let mut seen: HashSet<_> = self.items.iter().map(|i| i.path.clone()).collect();
        let old = self.items.len();
        self.items
            .extend(items.into_iter().filter(|i| seen.insert(i.path.clone())));
        if self.items.len() != old {
            self.edit();
        }
    }
    fn choose(&mut self, ctx: &Context, source: impl FnOnce() -> Vec<PathBuf> + Send + 'static) {
        if self.picking.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake = ctx.clone();
        self.picking = Some(rx);
        // A network drive or the OS picker must not stall incoming offers.
        std::thread::spawn(move || {
            let result = source()
                .into_iter()
                .map(|path| {
                    let meta = path
                        .symlink_metadata()
                        .map_err(|_| format!("无法读取 {}", path.display()))?;
                    if meta.is_symlink() || !(meta.is_file() || meta.is_dir()) {
                        return Err("请选择常规文件或文件夹，不支持符号链接".into());
                    }
                    Ok(Item {
                        path,
                        size: meta.is_file().then_some(meta.len()),
                    })
                })
                .collect();
            let _ = tx.send(result);
            wake.request_repaint();
        });
    }
    fn update(&mut self) -> Option<String> {
        let result = self.picking.as_ref()?.try_recv();
        if matches!(result, Err(mpsc::TryRecvError::Empty)) {
            return None;
        }
        self.picking = None;
        match result {
            Ok(Ok(items)) => {
                self.add(items);
                None
            }
            Ok(Err(err)) => Some(err),
            Err(_) => Some("未能打开文件选择器".into()),
        }
    }
}

struct App {
    web: Option<WebService>,
    web_error: Option<String>,
    core: Arc<Core>,
    settings: connect::Settings,
    selected: Option<Uuid>,
    basket: Basket,
    destination: destination::Destination,
    dialog: Option<Dialog>,
    pin: String,
    focus_pin: bool,
    pair_job: Option<Uuid>,
    pair_error: String,
    net: network::Panel,
    #[cfg(windows)]
    instance: Option<single::Instance>,
    shown: HashSet<Uuid>,
    notice: Option<(String, Instant)>,
    reveal_activity: bool,
}
impl App {
    fn new() -> anyhow::Result<Self> {
        let core = if let Some(home) = std::env::var_os("LANDROP_HOME").filter(|s| !s.is_empty()) {
            // Portable / integration-test profile. Stay out of the user's existing store.
            let root = PathBuf::from(home);
            anyhow::ensure!(root.is_absolute(), "LANDROP_HOME 需要绝对路径");
            Core::new_with_download_dir(
                "Windows 电脑",
                root.join("config"),
                root.join("downloads"),
            )?
        } else {
            let store = dirs::data_local_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("LanDrop");
            Core::new("Windows 电脑", store)?
        };
        let core = Arc::new(core);
        core.start();
        Ok(Self::with_core(core))
    }
    fn with_core(core: Arc<Core>) -> Self {
        let mut app = Self {
            core,
            web: None,
            web_error: None,
            settings: Default::default(),
            selected: None,
            basket: Basket::default(),
            destination: Default::default(),
            dialog: None,
            pin: String::new(),
            focus_pin: false,
            pair_job: None,
            pair_error: String::new(),
            net: network::Panel::default(),
            #[cfg(windows)]
            instance: None,
            shown: HashSet::new(),
            notice: None,
            reveal_activity: false,
        };
        if let Err(e) = app.core.restore_download_dir() {
            app.notify(format!("接收目录设置不可用，使用默认位置：{e}"));
        }
        app.start_web();
        app
    }
    fn start_web(&mut self) {
        if self.web.as_ref().is_some_and(WebService::is_running) {
            return;
        }
        self.settings = Default::default();
        match WebService::start(self.core.clone()) {
            Ok(service) => {
                self.web = Some(service);
                self.web_error = None;
            }
            Err(err) => {
                let why = format!("Web 启动失败：{err}");
                self.core.record_service(&why);
                self.web_error = Some(why);
            }
        }
    }
    fn targets(&self, snapshot: &Snapshot) -> Vec<Target> {
        let mut targets: Vec<_> = self
            .web
            .iter()
            .flat_map(WebService::browsers)
            .map(|b| Target {
                id: b.id,
                name: b.name,
                hint: "浏览器直连 · 已授权".into(),
                paired: true,
                browser: true,
            })
            .collect();
        targets.extend(snapshot.devices.iter().map(|d| {
            let trust = if d.paired { "已配对" } else { "未配对" };
            Target {
                id: d.id,
                name: d.name.clone(),
                hint: format!("{trust} · {}", d.address.ip()),
                paired: d.paired,
                browser: false,
            }
        }));
        targets
    }
    fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now() + Duration::from_millis(3300)));
    }
    fn close(&mut self) {
        if self.dialog == Some(Dialog::Settings) {
            if let Some(web) = &self.web {
                web.revoke_link();
            }
            self.settings.clear_private();
        }
        if self.dialog == Some(Dialog::Settings) {
            self.core.revoke_native_link();
        }
        self.net.pin.clear();
        self.dialog = None;
        self.pair_job = None;
        self.pair_error.clear();
        self.pin.clear();
        self.focus_pin = false;
    }
    fn show_settings(&mut self) {
        self.close();
        self.dialog = Some(Dialog::Settings);
        if let Some(web) = &self.web {
            self.settings.issue(web);
        } else {
            self.settings.issue_offline(&self.core);
        }
    }
    fn send(&mut self, t: &Target) {
        if self.basket.items.is_empty() || self.basket.busy() {
            return;
        }
        if !t.paired && self.dialog != Some(Dialog::Pair(t.id)) {
            self.pin.clear();
            self.focus_pin = true;
            self.dialog = Some(Dialog::Pair(t.id));
            return;
        }
        let paths = self.basket.items.iter().map(|i| i.path.clone()).collect();
        let id = if t.browser {
            let Some(id) = self
                .web
                .as_ref()
                .and_then(|w| w.send_to_browser(t.id, paths))
            else {
                self.notify("浏览器已离线，请重新连接");
                return;
            };
            id
        } else {
            let device = match self.core.resolve_device(t.id, &self.pin) {
                Ok(d) => d,
                Err(e) => {
                    self.notify(e.to_string());
                    return;
                }
            };
            self.core.send_selection(device, paths)
        };
        self.basket.sending.insert(id, self.basket.revision);
        self.reveal_activity = true;
        if self.dialog == Some(Dialog::Pair(t.id)) {
            self.pair_job = Some(id);
            self.pin.clear();
            self.pair_error.clear();
        } else {
            self.close();
        }
    }
    fn decide(&mut self, id: Uuid, accept: bool) {
        if !self.core.accept_transfer(id, accept) {
            self.notify("此请求已在其他窗口处理或已结束");
        }
        self.reveal_activity = true;
        self.close();
    }
    fn refresh(&mut self, ctx: &Context, s: &Snapshot, targets: &[Target]) {
        self.poll_destination(ctx);
        self.network_tick();
        if let Some(id) = self.pair_job {
            if let Some(job) = s.transfers.iter().find(|j| j.transfer_id == id) {
                if job.phase == Phase::Failed {
                    self.pair_job = None;
                    self.pin.clear();
                    self.focus_pin = true;
                    self.pair_error = job.message.clone();
                } else if job.phase != Phase::Preparing {
                    self.close();
                }
            }
        }
        if self.web.as_ref().is_some_and(|w| !w.is_running()) {
            self.web = None;
            self.web_error = Some("Web 服务已中断，请重新启动".into());
            self.settings.clear_private();
        }
        if self
            .selected
            .is_some_and(|id| !targets.iter().any(|t| t.id == id))
        {
            self.selected = None;
            if matches!(self.dialog, Some(Dialog::Pair(_))) {
                self.close();
            }
            self.notify("所选设备已离线");
        }
        self.basket.reconcile(s);
        if let Some(err) = self.basket.update() {
            self.notify(err);
        }
        let pending: Vec<_> = s
            .transfers
            .iter()
            .rev()
            .filter(|j| j.phase == Phase::Pending)
            .map(|j| j.transfer_id)
            .collect();
        self.shown.retain(|id| pending.contains(id));
        if let Some(Dialog::Incoming(id)) = self.dialog {
            if !pending.contains(&id) {
                self.close();
            }
        }
        if self.dialog.is_none() {
            if let Some(id) = pending.into_iter().find(|id| !self.shown.contains(id)) {
                self.shown.insert(id);
                self.dialog = Some(Dialog::Incoming(id));
            }
        }
        let dropped = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect::<Vec<_>>()
        });
        if !dropped.is_empty() {
            if self.dialog.is_none() && self.basket.picking.is_none() {
                self.basket.choose(ctx, move || dropped);
            } else {
                self.notify("请先关闭当前面板，再拖放文件");
            }
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.close();
        }
    }
    fn render(&mut self, ctx: &Context) {
        let snapshot = self.core.snapshot();
        let targets = self.targets(&snapshot);
        self.refresh(ctx, &snapshot, &targets);
        let active = snapshot.transfers.iter().any(|j| !j.phase.finished());
        ctx.request_repaint_after(Duration::from_millis(if active { 125 } else { 400 }));
        CentralPanel::default()
            .frame(Frame::none().fill(BG))
            .show(ctx, |ui| {
                if self.dialog.is_some() {
                    ui.disable();
                }
                self.desktop(ui, &snapshot, &targets);
            });
        if let Some(dialog) = self.dialog {
            self.overlay(ctx, dialog, &snapshot, &targets);
        }
        if let Some((text, until)) = &self.notice {
            if *until > Instant::now() {
                let p = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("notice")));
                let screen = ctx.screen_rect();
                let width = (p
                    .layout_no_wrap(text.to_owned(), font(14., true), WHITE)
                    .size()
                    .x
                    + 36.)
                    .min(screen.width() - 36.);
                let r = centered(screen.center_bottom() - vec2(0., 39.), width, 40.);
                shadow(&p, r, 12., 30);
                p.rect_filled(r, 12., INK);
                p.with_clip_rect(r.shrink(4.)).text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    text,
                    font(14., true),
                    WHITE,
                );
            } else {
                self.notice = None;
            }
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        #[cfg(windows)]
        if self
            .instance
            .as_ref()
            .is_some_and(single::Instance::requested)
        {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        self.render(ctx);
    }
}

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    let instance = match single::Instance::acquire() {
        Ok(Some(guard)) => guard,
        Ok(None) => return Ok(()),
        Err(e) => {
            rfd::MessageDialog::new()
                .set_title("LanDrop")
                .set_description(format!("无法检查已有窗口：{e}"))
                .show();
            return Ok(());
        }
    };
    let app = match App::new() {
        Ok(app) => app,
        Err(e) => {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("LanDrop 启动失败")
                .set_description(format!("请检查本机数据目录和下载目录是否可写。\n{e:#}"))
                .show();
            return Ok(());
        }
    };
    eframe::run_native(
        "LanDrop",
        eframe::NativeOptions {
            // A Windows move event requests a repaint on the window thread.
            // Let the desktop compositor pace presentation without blocking that thread.
            #[cfg(windows)]
            vsync: false,
            viewport: ViewportBuilder::default()
                .with_inner_size([1040., 736.])
                .with_min_inner_size([740., 536.])
                .with_drag_and_drop(true)
                .with_icon(app_icon()),
            ..Default::default()
        },
        Box::new(move |creation| {
            configure(&creation.egui_ctx);
            #[cfg(windows)]
            let app = {
                let mut app = app;
                instance.attach();
                app.instance = Some(instance);
                app
            };
            Ok(Box::new(app))
        }),
    )
}
