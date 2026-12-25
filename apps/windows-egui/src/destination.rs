//! Folder selection and free-space reads can touch slow or removable drives.
//! They run outside the egui update loop; only the native UI may change paths.
use super::*;

#[derive(Default)]
pub(super) struct Destination {
    available: Option<u64>,
    updated: Option<Instant>,
    reading: Option<mpsc::Receiver<Option<u64>>>,
    choosing: Option<mpsc::Receiver<Option<PathBuf>>>,
    saving: Option<mpsc::Receiver<anyhow::Result<()>>>,
}
impl App {
    fn in_use(&self) -> bool {
        self.web.as_ref().is_some_and(WebService::uploading)
            || self
                .core
                .snapshot()
                .transfers
                .iter()
                .any(|t| !t.phase.finished())
    }
    pub(super) fn poll_destination(&mut self, ctx: &Context) {
        if let Some(result) = self.destination.choosing.as_ref().map(|rx| rx.try_recv()) {
            if !matches!(result, Err(mpsc::TryRecvError::Empty)) {
                self.destination.choosing = None;
                if let Ok(Some(dir)) = result {
                    if self.in_use() {
                        self.notify("正在传输，请稍后再更换接收目录");
                    } else {
                        let wake = ctx.clone();
                        let core = self.core.clone();
                        let (tx, rx) = mpsc::channel();
                        self.destination.saving = Some(rx);
                        std::thread::spawn(move || {
                            let _ = tx.send(core.set_download_dir(dir));
                            wake.request_repaint();
                        });
                    }
                }
            }
        }
        if let Some(result) = self.destination.saving.as_ref().map(|rx| rx.try_recv()) {
            match result {
                Ok(Ok(())) => {
                    self.destination = Destination::default();
                    self.notify("接收目录已更新，Web 缓存也将使用该位置");
                }
                Err(mpsc::TryRecvError::Empty) => {}
                _ => {
                    self.destination.saving = None;
                    self.notify("无法更换接收目录，请检查写入权限");
                }
            }
        }
        let dest = &mut self.destination;
        if let Some(rx) = &dest.reading {
            match rx.try_recv() {
                Ok(size) => {
                    dest.available = size;
                    dest.reading = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => dest.reading = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if dest.reading.is_none()
            && dest
                .updated
                .is_none_or(|t| t.elapsed() > Duration::from_secs(10))
        {
            let path = self.core.download_dir();
            let (tx, rx) = mpsc::channel();
            dest.updated = Some(Instant::now());
            dest.reading = Some(rx);
            let wake = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(landrop_core::usable_bytes(&path).ok());
                wake.request_repaint();
            });
        }
    }

    pub(super) fn directory_actions(&mut self, ui: &mut Ui, content: Rect, start: f32) {
        let dir = self.core.download_dir();
        let open = centered(content.right_top() + vec2(-65., 31.), 130., 34.);
        let change = centered(open.left_center() - vec2(54., 0.), 90., 34.);
        let width = change.left() - content.left() - start - 10.;
        let space = self
            .destination
            .available
            .map(|b| format!("可用 {}", desk::bytes(b)))
            .unwrap_or_else(|| "未获取可用空间".into());
        let desc = if width > 310. {
            format!("{}  ·  {space}", dir.display())
        } else {
            space
        };
        let tag = strip(content, start, 31., width);
        label_align(ui, tag, &desc, 12.5, false, MUTED, Align::Max);
        if width <= 310. {
            ui.interact(tag, ui.make_persistent_id("dirInfo"), Sense::hover())
                .on_hover_text(dir.display().to_string());
        }
        let busy = self.destination.choosing.is_some() || self.destination.saving.is_some();
        if button(
            ui,
            change,
            "changeDirectory",
            "更换目录",
            if busy { Kind::Disabled } else { Kind::Subtle },
            None,
        ) {
            if self.in_use() {
                self.notify("请先完成传输，再更换接收目录");
            } else {
                let wake = ui.ctx().clone();
                let (tx, rx) = mpsc::channel();
                self.destination.choosing = Some(rx);
                let current = dir.clone();
                std::thread::spawn(move || {
                    let path = rfd::FileDialog::new()
                        .set_title("选择接收目录与 Web 临时缓存位置")
                        .set_directory(current)
                        .pick_folder();
                    let _ = tx.send(path);
                    wake.request_repaint();
                });
            }
        }
        if button(
            ui,
            open,
            "openDirectory",
            "打开接收目录",
            Kind::Subtle,
            Some(Icon::Folder),
        ) {
            if let Err(e) = std::process::Command::new("explorer.exe").arg(&dir).spawn() {
                self.notify(format!("无法打开接收目录：{e}"));
            }
        }
    }
}
