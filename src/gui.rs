//! hscope GUI — a minimal standalone window: Connect, watch decrypted packets.
//!
//! Click Connect; the relay listens and, once the AIR client connects and sends
//! its first encrypted packet, scrapes the RC4 key from the client's memory and
//! streams decrypted packets into the list.
//!
//! The Extensions panel runs a G-Earth-compatible extension server, so G-Python
//! scripts can watch, edit, block and send packets.

#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui::{self, Color32, RichText, Stroke};
use hscope::hotels::{self, Settings};
use hscope::extensions::{ExtEvent, ExtInfo, ExtensionHost};
use hscope::headers::Dir;
use hscope::{Event, LogEntry};
use hscope::store;
use std::collections::{HashSet, VecDeque};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;

const MAX_ROWS: usize = 50_000;
const ICON_PNG: &[u8] = include_bytes!("../assets/icon-256.png");

fn main() -> eframe::Result {
    // Need admin for process-memory reads and the hosts redirect: relaunch
    // through UAC if we aren't elevated, then let this instance exit.
    #[cfg(windows)]
    if !hscope::elevate::ensure_elevated() {
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1040.0, 680.0])
            .with_title("hscope")
            .with_icon(Arc::new(eframe::icon_data::from_png_bytes(ICON_PNG).unwrap_or_default())),
        ..Default::default()
    };
    eframe::run_native(
        "hscope",
        options,
        Box::new(|cc| {
            habbo::apply(&cc.egui_ctx);
            Ok(Box::new(App::new()))
        }),
    )
}

struct App {
    tx: Sender<Event>,
    rx: Receiver<Event>,
    rt: Option<tokio::runtime::Runtime>,
    rows: VecDeque<LogEntry>,
    status: String,
    connected: bool,

    listen: String,
    settings: Settings,
    process: String,
    redirect_host: Option<String>,

    filter: String,
    show_out: bool,
    show_in: bool,
    autoscroll: bool,
    selected: Option<u64>,

    /// Extension server; lives for the whole app, connected to a game or not.
    _ext_rt: Option<tokio::runtime::Runtime>,
    ext: Option<Arc<ExtensionHost>>,
    ext_list: Vec<ExtInfo>,
    view: View,
    scripts: Vec<hscope::extensions::Script>,
    ext_tab: ExtTab,
    store: StoreState,
    python_ok: bool,
    logo: Option<egui::TextureHandle>,
}

impl App {
    fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Event>();
        let mut status = "idle — click Connect (run as administrator)".to_string();
        let (ext_rt, ext) = match tokio::runtime::Runtime::new() {
            Ok(rt) => {
                let host = ExtensionHost::new(tx.clone());
                match rt.block_on(host.start(hscope::extensions::DEFAULT_PORT)) {
                    Ok(_) => (Some(rt), Some(host)),
                    Err(e) => {
                        status = format!("extensions unavailable: {e:#}");
                        (None, None)
                    }
                }
            }
            Err(e) => {
                status = format!("extensions unavailable: {e}");
                (None, None)
            }
        };
        // Bring packet names up to date with the installed client, in the background.
        let info_tx = tx.clone();
        std::thread::spawn(move || {
            let _ = info_tx.send(Event::Info(hscope::sulek::update_headers_message()));
        });
        Self {
            tx,
            rx,
            rt: None,
            rows: VecDeque::new(),
            status,
            connected: false,
            listen: "127.0.0.1:30000".into(),
            settings: Settings::load(),
            process: "Habbo.exe".into(),
            redirect_host: None,
            filter: String::new(),
            show_out: true,
            show_in: true,
            autoscroll: true,
            selected: None,
            _ext_rt: ext_rt,
            ext,
            ext_list: Vec::new(),
            view: View::Packets,
            scripts: hscope::extensions::installed_scripts(),
            logo: None,
            ext_tab: ExtTab::Mine,
            store: StoreState::new(),
            python_ok: hscope::launch::find_python().is_some(),
        }
    }

    fn connect(&mut self) {
        #[cfg(not(windows))]
        {
            self.status = "relay is Windows-only".into();
        }
        #[cfg(windows)]
        {
            use hscope::relay::{handle_client, RelayCtx};
            use std::sync::atomic::AtomicU64;
            use std::sync::Arc;
            use tokio::net::TcpListener;

            let hotel = hotels::find(&self.settings.hotel);
            let rt = match tokio::runtime::Runtime::new() {
                Ok(rt) => rt,
                Err(e) => {
                    self.status = format!("runtime error: {e}");
                    return;
                }
            };
            let Some(extensions) = self.ext.clone() else {
                self.status = "extension server is not running (port 9092 busy?)".into();
                return;
            };
            let listen = self.listen.clone();
            let process = self.process.clone();
            let host = hotel.host.to_string();
            let port = hotels::GAME_PORT;
            let release = String::from("unknown");
            self.redirect_host = Some(host.clone());
            let tx2 = self.tx.clone();

            rt.spawn(async move {
                // Packet names for the installed client, in case it updated
                // since hscope started.
                let names = tokio::task::spawn_blocking(|| {
                    (hscope::sulek::update_headers_message(), hscope::sulek::installed_release().ok())
                })
                .await;
                let release = match names {
                    Ok((msg, installed)) => {
                        let _ = tx2.send(Event::Info(msg));
                        installed.unwrap_or(release)
                    }
                    Err(_) => release,
                };
                let ctx = Arc::new(RelayCtx {
                    headers: hscope::headers::HeaderMap::load(),
                    process,
                    seq: AtomicU64::new(1),
                    sink: tx2,
                    extensions,
                    game_host: host.clone(),
                    game_port: port,
                    release,
                });

                // 1. Figure out the real server, 2. install the redirect — all
                // on Connect, so the only user action is clicking the button.
                let setup = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
                    hscope::hosts::remove_redirect().ok();
                    let ip = hscope::hosts::resolve_real_ip(&host, port)?;
                    let upstream = format!("{ip}:{port}");
                    hscope::hosts::add_redirect(&[&host])?;
                    Ok(upstream)
                })
                .await;
                let upstream = match setup {
                    Ok(Ok(u)) => u,
                    Ok(Err(e)) => {
                        ctx.status(format!("setup failed: {e:#} (run as administrator)"));
                        return;
                    }
                    Err(e) => {
                        ctx.status(format!("setup task failed: {e}"));
                        return;
                    }
                };
                ctx.status(format!("redirect installed; bridging to {upstream}"));

                let listener = match TcpListener::bind(&listen).await {
                    Ok(l) => l,
                    Err(e) => {
                        ctx.status(format!("cannot bind {listen}: {e}"));
                        return;
                    }
                };
                ctx.status("ready — launch the AIR client now".to_string());
                loop {
                    match listener.accept().await {
                        Ok((client, peer)) => {
                            ctx.status(format!("client connected from {peer}"));
                            let (upstream, ctx) = (upstream.clone(), ctx.clone());
                            tokio::spawn(async move {
                                if let Err(e) = handle_client(client, &upstream, &ctx).await {
                                    ctx.status(format!("session error: {e:#}"));
                                }
                            });
                        }
                        Err(e) => {
                            ctx.status(format!("accept error: {e}"));
                            break;
                        }
                    }
                }
            });
            self.rt = Some(rt);
            self.connected = true;
            self.status = "setting up…".into();
        }
    }

    fn disconnect(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
        self.connected = false;
        // Extensions stop with the session.
        if let Some(ext) = &self.ext {
            ext.stop_all();
        }
        #[cfg(windows)]
        if self.redirect_host.take().is_some() {
            let _ = hscope::hosts::remove_redirect();
        }
        self.status = "disconnected".into();
    }

    fn drain(&mut self) {
        self.drain_store();
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                // A late status from a relay that was just shut down.
                Event::Status(_) if !self.connected => {}
                Event::Status(s) | Event::Info(s) => self.status = s,
                Event::Ext(ExtEvent::List(list)) => self.ext_list = list,
                Event::Ext(ExtEvent::Log(_)) => {}
                Event::Packet(p) => {
                    self.rows.push_back(p);
                    if self.rows.len() > MAX_ROWS {
                        self.rows.pop_front();
                    }
                }
            }
        }
    }

    fn passes(&self, e: &LogEntry) -> bool {
        match e.dir {
            Dir::Out if !self.show_out => return false,
            Dir::In if !self.show_in => return false,
            _ => {}
        }
        if self.filter.trim().is_empty() {
            return true;
        }
        let f = self.filter.to_lowercase();
        e.header.to_string().contains(&f)
            || e.name.as_deref().map_or(false, |n| n.to_lowercase().contains(&f))
            || e.values.to_lowercase().contains(&f)
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain();
        ctx.request_repaint_after(std::time::Duration::from_millis(120));

        // Title bar: the blue Habbo window header, with the main actions on it.
        egui::TopBottomPanel::top("top")
            .frame(egui::Frame::new().fill(habbo::BLUE).inner_margin(egui::Margin::symmetric(10, 7)).stroke(Stroke::new(1.0_f32, habbo::BLUE_DARK)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if self.logo.is_none() {
                        if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON_PNG) {
                            let img = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
                            self.logo = Some(ctx.load_texture("logo", img, egui::TextureOptions::NEAREST));
                        }
                    }
                    if let Some(logo) = &self.logo {
                        ui.image((logo.id(), egui::vec2(28.0, 28.0)));
                    }
                    ui.label(habbo::bold("hscope", 20.0).color(Color32::WHITE));
                    ui.label(RichText::new("packet scope").color(habbo::YELLOW).size(11.0));
                    ui.add_space(12.0);
                    if !self.connected {
                        if habbo::button(ui, "Connect", habbo::GREEN, habbo::GREEN_DARK).clicked() {
                            self.connect();
                        }
                    } else if habbo::button(ui, "Disconnect", habbo::RED, habbo::RED_DARK).clicked() {
                        self.disconnect();
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new("Hotel").color(Color32::WHITE));
                    let current = hotels::find(&self.settings.hotel);
                    ui.add_enabled_ui(!self.connected, |ui| {
                        egui::ComboBox::from_id_salt("hotel").selected_text(current.name).show_ui(ui, |ui| {
                            for h in hotels::HOTELS {
                                if ui.selectable_label(h.code == current.code, h.name).clicked() {
                                    self.settings.hotel = h.code.into();
                                    self.settings.save();
                                }
                            }
                        });
                    })
                    .response
                    .on_hover_text("The hotel you play on. Change it while disconnected.");

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Right to left, so Packets ends up first.
                        let tabs = [(View::Extensions, format!("Extensions ({})", self.ext_list.len())), (View::Packets, "Packets".to_string())];
                        for (view, label) in tabs {
                            let (fill, edge) = if self.view == view { (habbo::YELLOW, habbo::YELLOW_DARK) } else { (habbo::BLUE_LIGHT, habbo::BLUE_DARK) };
                            if habbo::button(ui, &label, fill, edge).clicked() && self.view != view {
                                self.view = view;
                                if view == View::Extensions {
                                    self.scripts = hscope::extensions::installed_scripts();
                                }
                            }
                        }
                    });
                });
            });

        if self.view == View::Packets {
        egui::TopBottomPanel::top("filters")
            .frame(egui::Frame::new().fill(habbo::PANEL).inner_margin(egui::Margin::symmetric(10, 6)).stroke(Stroke::new(1.0_f32, habbo::EDGE)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(habbo::bold("Filter", 12.0));
                    ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(220.0).hint_text("header / name / text"));
                    ui.checkbox(&mut self.show_out, "Outgoing");
                    ui.checkbox(&mut self.show_in, "Incoming");
                    ui.checkbox(&mut self.autoscroll, "Follow");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if habbo::small_button(ui, "Clear", habbo::GREY, habbo::INK).clicked() {
                            self.rows.clear();
                            self.selected = None;
                        }
                        ui.label(RichText::new(format!("{} packets", self.rows.len())).color(habbo::INK_SOFT));
                    });
                });
            });
        }

        // Status strip: the dark Habbo toolbar.
        egui::TopBottomPanel::bottom("status")
            .frame(egui::Frame::new().fill(habbo::TOOLBAR).inner_margin(egui::Margin::symmetric(10, 5)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let dot = if self.connected { habbo::GREEN } else { Color32::from_gray(120) };
                    ui.label(RichText::new("●").color(dot).size(14.0));
                    ui.label(RichText::new(&self.status).color(Color32::WHITE));
                });
            });

        if self.view == View::Extensions {
            self.extensions_panel(ctx);
            return;
        }

        // Detail pane for the selected packet.
        if let Some(sel) = self.selected {
            if let Some(e) = self.rows.iter().find(|e| e.seq == sel) {
                let hex = hscope::packet::hex_dump(&e.body);
                let name = e.name.as_deref().unwrap_or("unknown");
                let title = format!("#{}  {}  {} ({})", e.seq, dir_label(e.dir), name, e.header);
                let vals = e.values.clone();
                egui::TopBottomPanel::bottom("detail")
                    .resizable(true)
                    .default_height(170.0)
                    .frame(egui::Frame::new().fill(habbo::PANEL).inner_margin(egui::Margin::same(8)))
                    .show(ctx, |ui| {
                        habbo::title_bar(ui, &title);
                        ui.add_space(4.0);
                        habbo::card(ui, |ui| {
                            ui.label(RichText::new(vals).monospace());
                        });
                        ui.add_space(4.0);
                        habbo::card(ui, |ui| {
                            egui::ScrollArea::vertical().id_salt("hex").auto_shrink([false, true]).show(ui, |ui| {
                                ui.label(RichText::new(hex).monospace().color(habbo::INK_SOFT));
                            });
                        });
                    });
            }
        }

        // The packet log, as chat bubbles over a sky-blue "room".
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(habbo::ROOM).inner_margin(egui::Margin::symmetric(10, 8)))
            .show(ctx, |ui| {
                let idx: Vec<usize> = (0..self.rows.len()).filter(|&i| self.passes(&self.rows[i])).collect();
                if idx.is_empty() {
                    ui.centered_and_justified(|ui| {
                        let hint = if self.connected { "Waiting for packets..." } else { "Click Connect, then launch the game." };
                        ui.label(habbo::bold(hint, 15.0).color(habbo::BLUE_DARK));
                    });
                    return;
                }
                let row_h = 26.0;
                let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                if self.autoscroll {
                    area = area.stick_to_bottom(true);
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                area.show_rows(ui, row_h, idx.len(), |ui, range| {
                    for vi in range {
                        let e = &self.rows[idx[vi]];
                        let selected = self.selected == Some(e.seq);
                        if habbo::bubble_row(ui, e, selected, row_h).clicked() {
                            self.selected = if selected { None } else { Some(e.seq) };
                        }
                    }
                });
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(ext) = &self.ext {
            ext.stop_all();
        }
        // Never leave a dangling hosts redirect behind.
        #[cfg(windows)]
        if self.redirect_host.take().is_some() {
            let _ = hscope::hosts::remove_redirect();
        }
    }
}

impl App {
    fn extensions_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(habbo::ROOM).inner_margin(egui::Margin::symmetric(16, 12)))
            .show(ctx, |ui| {
                ui.set_max_width(720.0);
                habbo::title_bar(ui, "Extensions");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    for (tab, label) in [(ExtTab::Mine, "My extensions"), (ExtTab::Store, "Store")] {
                        let on = self.ext_tab == tab;
                        let (fill, edge) = if on { (habbo::BLUE, habbo::BLUE_DARK) } else { (habbo::GREY, habbo::INK) };
                        if habbo::small_button(ui, label, fill, edge).clicked() && !on {
                            self.ext_tab = tab;
                            if tab == ExtTab::Store && self.store.listings.is_none() {
                                self.refresh_store();
                            }
                        }
                    }
                });
                ui.add_space(6.0);
                if self.ext.is_none() {
                    ui.label(RichText::new("Extensions are unavailable: port 9092 is in use (is G-Earth running?)").color(habbo::RED_DARK));
                    return;
                }
                if !self.python_ok {
                    habbo::card(ui, |ui| {
                        ui.label(habbo::bold("Extensions need Python", 12.0));
                        ui.label(RichText::new("Install Python 3, then come back here.").size(11.0));
                        ui.horizontal(|ui| {
                            if habbo::small_button(ui, "Get Python", habbo::GREEN, habbo::GREEN_DARK).clicked() {
                                hscope::launch::open_url("https://www.python.org/downloads/");
                            }
                            if habbo::small_button(ui, "Check again", habbo::GREY, habbo::INK).clicked() {
                                self.python_ok = hscope::launch::find_python().is_some();
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
                egui::ScrollArea::vertical().id_salt("extpanel").auto_shrink([false, false]).show(ui, |ui| match self.ext_tab {
                    ExtTab::Mine => self.mine_tab(ui),
                    ExtTab::Store => self.store_tab(ui),
                });
            });
        self.store_dialog(ctx);
    }

    fn mine_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(habbo::bold("Running", 13.0));
        if self.ext_list.is_empty() {
            ui.label(RichText::new("Nothing running. Start one below.").color(habbo::INK_SOFT).size(11.0));
        }
        let mut click = None;
        let mut stop = None;
        for e in &self.ext_list {
            habbo::card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(habbo::bold(&e.title, 13.0));
                    ui.label(RichText::new(format!("v{} by {}", e.version, e.author)).color(habbo::INK_SOFT).size(11.0));
                });
                if !e.description.is_empty() {
                    ui.label(&e.description);
                }
                ui.horizontal(|ui| {
                    if e.click_trigger && habbo::small_button(ui, "Open", habbo::BLUE_LIGHT, habbo::BLUE_DARK).clicked() {
                        click = Some(e.id);
                    }
                    if habbo::small_button(ui, "Stop", habbo::RED, habbo::RED_DARK).clicked() {
                        stop = Some(e.id);
                    }
                });
            });
            ui.add_space(4.0);
        }
        if let Some(ext) = &self.ext {
            if let Some(id) = click {
                ext.click(id);
            }
            if let Some(id) = stop {
                ext.disconnect(id);
            }
        }
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.label(habbo::bold("Installed", 13.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if habbo::small_button(ui, "Open folder", habbo::GREY, habbo::INK).clicked() {
                    let dir = hscope::extensions::extension_dirs().remove(0);
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new("explorer").arg(&dir).spawn();
                }
                if habbo::small_button(ui, "Refresh", habbo::GREY, habbo::INK).clicked() {
                    self.scripts = hscope::extensions::installed_scripts();
                }
            });
        });
        let running: HashSet<String> = self.ext_list.iter().filter_map(|e| e.file.clone()).collect();
        let mut launch = None;
        habbo::card(ui, |ui| {
            if self.scripts.is_empty() {
                ui.label(RichText::new("No extensions yet. Get some from the Store tab.").color(habbo::INK_SOFT).size(11.0));
            }
            for script in &self.scripts {
                ui.horizontal(|ui| {
                    let is_running = running.contains(&script.path.display().to_string());
                    if is_running {
                        ui.label(RichText::new("running").color(habbo::GREEN_DARK).size(11.0));
                    } else if habbo::small_button(ui, "Run", habbo::GREEN, habbo::GREEN_DARK).clicked() {
                        launch = Some(script.clone());
                    }
                    ui.label(&script.name).on_hover_text(script.path.display().to_string());
                    if let Some(meta) = &script.store {
                        ui.label(RichText::new(format!("v{}", meta.version)).color(habbo::INK_SOFT).size(11.0));
                    }
                });
            }
        });
        if let (Some(script), Some(ext)) = (launch, &self.ext) {
            if let Err(e) = ext.launch(&script.path) {
                self.status = format!("could not start {}: {e:#}", script.name);
            }
        }
    }

    fn store_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Reviewed extensions you can install with one click.").color(habbo::INK_SOFT).size(11.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.store.loading && habbo::small_button(ui, "Refresh", habbo::GREY, habbo::INK).clicked() {
                    self.refresh_store();
                }
            });
        });
        ui.add_space(4.0);
        if self.store.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading the store...");
            });
        }
        let listings = match &self.store.listings {
            Some(Ok(l)) => l.clone(),
            Some(Err(e)) => {
                ui.label(RichText::new(format!("Could not load the store: {e}")).color(habbo::RED_DARK));
                Vec::new()
            }
            None => Vec::new(),
        };
        for l in &listings {
            let installed = store::installed(&l.id);
            let busy = self.store.busy.contains(&l.id);
            habbo::card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(habbo::bold(&l.name, 13.0));
                    ui.label(RichText::new(format!("v{} by {}", l.version, l.author)).color(habbo::INK_SOFT).size(11.0));
                });
                ui.label(&l.description);
                ui.horizontal(|ui| {
                    if busy {
                        ui.spinner();
                        ui.label(RichText::new("working...").size(11.0));
                    } else {
                        match &installed {
                            None => {
                                if habbo::small_button(ui, "Install", habbo::GREEN, habbo::GREEN_DARK).clicked() {
                                    self.store.confirm = Some(Confirm::Install(l.clone()));
                                }
                            }
                            Some(m) => {
                                if m.version != l.version {
                                    if habbo::small_button(ui, &format!("Update to v{}", l.version), habbo::YELLOW, habbo::YELLOW_DARK).clicked() {
                                        self.store.confirm = Some(Confirm::Install(l.clone()));
                                    }
                                } else {
                                    ui.label(RichText::new("Installed").color(habbo::GREEN_DARK).size(11.0));
                                }
                                if habbo::small_button(ui, "Remove", habbo::RED, habbo::RED_DARK).clicked() {
                                    self.store.confirm = Some(Confirm::Remove { id: l.id.clone(), name: l.name.clone() });
                                }
                            }
                        }
                    }
                    if let Some(home) = &l.homepage {
                        if habbo::small_button(ui, "Details", habbo::GREY, habbo::INK).clicked() {
                            hscope::launch::open_url(home);
                        }
                    }
                });
            });
            ui.add_space(4.0);
        }
        if matches!(&self.store.listings, Some(Ok(l)) if l.is_empty()) {
            ui.label(RichText::new("The store is empty right now.").color(habbo::INK_SOFT));
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Made an extension?").size(11.0));
            if habbo::small_button(ui, "Publish it", habbo::BLUE_LIGHT, habbo::BLUE_DARK).clicked() {
                hscope::launch::open_url(store::STORE_PAGE);
            }
        });
    }

    fn refresh_store(&mut self) {
        self.store.loading = true;
        self.python_ok = hscope::launch::find_python().is_some();
        let tx = self.store.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(StoreMsg::Index(store::fetch_index().map_err(|e| format!("{e:#}"))));
        });
    }

    /// The confirmation shown before installing, updating or removing.
    fn store_dialog(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.store.confirm.clone() else { return };
        let mut decision = None;
        let title = match &confirm {
            Confirm::Install(l) if store::installed(&l.id).is_some() => format!("Update {}", l.name),
            Confirm::Install(l) => format!("Install {}", l.name),
            Confirm::Remove { name, .. } => format!("Remove {name}"),
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(340.0)
            .show(ctx, |ui| {
                match &confirm {
                    Confirm::Install(l) => {
                        ui.label(habbo::bold(format!("{} v{}", l.name, l.version), 13.0));
                        ui.label(RichText::new(format!("by {}", l.author)).color(habbo::INK_SOFT));
                        ui.add_space(4.0);
                        ui.label(&l.description);
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "Extensions are programs that run on your computer. This one was reviewed for the hscope store \
                                 and runs without administrator rights. Only install extensions you trust.",
                            )
                            .size(11.0)
                            .color(habbo::INK_SOFT),
                        );
                    }
                    Confirm::Remove { name, .. } => {
                        ui.label(format!("{name} and its settings will be deleted from this computer."));
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let (label, fill, edge) = match &confirm {
                        Confirm::Install(_) => ("Install", habbo::GREEN, habbo::GREEN_DARK),
                        Confirm::Remove { .. } => ("Remove", habbo::RED, habbo::RED_DARK),
                    };
                    if habbo::button(ui, label, fill, edge).clicked() {
                        decision = Some(true);
                    }
                    if habbo::button(ui, "Cancel", habbo::GREY, habbo::INK).clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.store.confirm = None;
                self.run_store_action(confirm);
            }
            Some(false) => self.store.confirm = None,
            None => {}
        }
    }

    fn run_store_action(&mut self, action: Confirm) {
        let id = match &action {
            Confirm::Install(l) => l.id.clone(),
            Confirm::Remove { id, .. } => id.clone(),
        };
        // It can't be replaced or deleted while it runs.
        if let Some(ext) = &self.ext {
            ext.stop_under(&store::install_root().join(&id));
        }
        self.store.busy.insert(id.clone());
        let tx = self.store.tx.clone();
        std::thread::spawn(move || {
            let (name, what, result) = match action {
                Confirm::Install(l) => {
                    let what = if store::installed(&l.id).is_some() { "updated" } else { "installed" };
                    (l.name.clone(), what, store::install(&l))
                }
                Confirm::Remove { id, name } => (name, "removed", store::uninstall(&id)),
            };
            let _ = tx.send(StoreMsg::Done { id, name, what, result: result.map_err(|e| format!("{e:#}")) });
        });
    }

    fn drain_store(&mut self) {
        while let Ok(msg) = self.store.rx.try_recv() {
            match msg {
                StoreMsg::Index(r) => {
                    self.store.loading = false;
                    self.store.listings = Some(r);
                }
                StoreMsg::Done { id, name, what, result } => {
                    self.store.busy.remove(&id);
                    self.scripts = hscope::extensions::installed_scripts();
                    self.status = match result {
                        Ok(()) if what == "removed" => format!("{name} removed"),
                        Ok(()) => format!("{name} {what}. Start it from My extensions"),
                        Err(e) => format!("{name} was not {what}: {e}"),
                    };
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Extensions,
    Packets,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExtTab {
    Mine,
    Store,
}

#[derive(Clone)]
enum Confirm {
    Install(store::Listing),
    Remove { id: String, name: String },
}

enum StoreMsg {
    Index(Result<Vec<store::Listing>, String>),
    Done { id: String, name: String, what: &'static str, result: Result<(), String> },
}

struct StoreState {
    listings: Option<Result<Vec<store::Listing>, String>>,
    loading: bool,
    busy: HashSet<String>,
    confirm: Option<Confirm>,
    tx: Sender<StoreMsg>,
    rx: Receiver<StoreMsg>,
}

impl StoreState {
    fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self { listings: None, loading: false, busy: HashSet::new(), confirm: None, tx, rx }
    }
}

fn dir_label(d: Dir) -> &'static str {
    match d {
        Dir::Out => "Outgoing",
        Dir::In => "Incoming",
    }
}

/// The Habbo hotel look: blue title bars, warm-grey panels with dark outlines,
/// rounded pill buttons, white chat bubbles and Verdana text.
mod habbo {
    use super::LogEntry;
    use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, RichText, Stroke};
    use hscope::headers::Dir;

    pub const BLUE: Color32 = Color32::from_rgb(0x1e, 0x72, 0x95);
    pub const BLUE_LIGHT: Color32 = Color32::from_rgb(0x3a, 0x9b, 0xd1);
    pub const BLUE_DARK: Color32 = Color32::from_rgb(0x0f, 0x46, 0x5e);
    pub const GREEN: Color32 = Color32::from_rgb(0x4b, 0xb5, 0x3f);
    pub const GREEN_DARK: Color32 = Color32::from_rgb(0x2a, 0x6e, 0x22);
    pub const RED: Color32 = Color32::from_rgb(0xd0, 0x33, 0x2c);
    pub const RED_DARK: Color32 = Color32::from_rgb(0x82, 0x1b, 0x16);
    pub const YELLOW: Color32 = Color32::from_rgb(0xff, 0xcc, 0x00);
    pub const YELLOW_DARK: Color32 = Color32::from_rgb(0x9a, 0x74, 0x00);
    pub const GREY: Color32 = Color32::from_rgb(0x8f, 0x8d, 0x84);
    pub const PANEL: Color32 = Color32::from_rgb(0xec, 0xea, 0xe0);
    pub const EDGE: Color32 = Color32::from_rgb(0x9e, 0x9c, 0x92);
    pub const ROOM: Color32 = Color32::from_rgb(0xc4, 0xe4, 0xf1);
    pub const TOOLBAR: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x2a);
    pub const INK: Color32 = Color32::from_rgb(0x1b, 0x1b, 0x1b);
    pub const INK_SOFT: Color32 = Color32::from_rgb(0x6a, 0x68, 0x60);
    const SELECTED: Color32 = Color32::from_rgb(0xff, 0xf3, 0xb0);

    fn bold_family() -> FontFamily {
        FontFamily::Name("bold".into())
    }

    pub fn bold(text: impl Into<String>, size: f32) -> RichText {
        RichText::new(text.into()).family(bold_family()).size(size).color(INK)
    }

    pub fn apply(ctx: &egui::Context) {
        // Verdana was the classic Habbo UI font; use it when Windows has it.
        let mut fonts = egui::FontDefinitions::default();
        let mut bold_fonts = Vec::new();
        for (name, file, bold) in [("verdana", "verdana.ttf", false), ("verdana-bold", "verdanab.ttf", true)] {
            let path = std::path::Path::new(r"C:\Windows\Fonts").join(file);
            if let Ok(bytes) = std::fs::read(path) {
                fonts.font_data.insert(name.into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
                if bold {
                    bold_fonts.push(name.to_string());
                } else {
                    fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, name.into());
                }
            }
        }
        bold_fonts.extend(fonts.families[&FontFamily::Proportional].clone());
        fonts.families.insert(bold_family(), bold_fonts);
        ctx.set_fonts(fonts);

        let mut v = egui::Visuals::light();
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = Color32::WHITE;
        v.faint_bg_color = Color32::from_rgb(0xdd, 0xdb, 0xd0);
        v.override_text_color = Some(INK);
        v.selection.bg_fill = Color32::from_rgb(0x8c, 0xd1, 0xf2);
        v.selection.stroke = Stroke::new(1.0_f32, BLUE_DARK);
        v.hyperlink_color = BLUE;
        let r = CornerRadius::same(5);
        v.window_corner_radius = r;
        v.window_stroke = Stroke::new(1.0_f32, INK);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0_f32, EDGE);
        w.noninteractive.fg_stroke = Stroke::new(1.0_f32, INK);
        w.inactive.bg_fill = Color32::from_rgb(0xd9, 0xd8, 0xcf);
        w.inactive.weak_bg_fill = w.inactive.bg_fill;
        w.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x3a, 0x3a, 0x36));
        w.inactive.fg_stroke = Stroke::new(1.0_f32, INK);
        w.hovered.bg_fill = Color32::from_rgb(0xf4, 0xf3, 0xec);
        w.hovered.weak_bg_fill = w.hovered.bg_fill;
        w.hovered.bg_stroke = Stroke::new(1.5_f32, INK);
        w.hovered.fg_stroke = Stroke::new(1.5_f32, INK);
        w.hovered.expansion = 0.0;
        w.active.bg_fill = Color32::from_rgb(0xbe, 0xbd, 0xb3);
        w.active.weak_bg_fill = w.active.bg_fill;
        w.active.bg_stroke = Stroke::new(1.5_f32, INK);
        w.active.expansion = 0.0;
        for wv in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            wv.corner_radius = r;
        }
        ctx.set_visuals(v);

        ctx.style_mut(|s| {
            s.spacing.item_spacing = egui::vec2(7.0, 5.0);
            s.spacing.button_padding = egui::vec2(10.0, 4.0);
            s.spacing.interact_size.y = 22.0;
        });
    }

    /// A chunky pill button with white bold text, like Habbo's green "OK".
    pub fn button(ui: &mut egui::Ui, text: &str, fill: Color32, edge: Color32) -> egui::Response {
        let label = RichText::new(text).family(bold_family()).size(12.5).color(Color32::WHITE);
        ui.add(egui::Button::new(label).fill(fill).stroke(Stroke::new(1.5_f32, edge)).corner_radius(CornerRadius::same(7)).min_size(egui::vec2(0.0, 26.0)))
    }

    pub fn small_button(ui: &mut egui::Ui, text: &str, fill: Color32, edge: Color32) -> egui::Response {
        let label = RichText::new(text).family(bold_family()).size(11.0).color(Color32::WHITE);
        ui.add(egui::Button::new(label).fill(fill).stroke(Stroke::new(1.0_f32, edge)).corner_radius(CornerRadius::same(6)))
    }

    /// The blue header strip on top of every Habbo window.
    pub fn title_bar(ui: &mut egui::Ui, title: &str) {
        egui::Frame::new()
            .fill(BLUE)
            .stroke(Stroke::new(1.0_f32, BLUE_DARK))
            .corner_radius(CornerRadius::same(5))
            .inner_margin(egui::Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(bold(title, 13.0).color(Color32::WHITE));
            });
    }

    /// A white, black-outlined box, like a Habbo chat bubble or info card.
    pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
        egui::Frame::new()
            .fill(Color32::WHITE)
            .stroke(Stroke::new(1.0_f32, INK))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(ui)
            })
            .inner
    }

    /// One packet, drawn as a chat bubble: direction tag, header, name, values.
    pub fn bubble_row(ui: &mut egui::Ui, e: &LogEntry, selected: bool, height: f32) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::click());
        if !ui.is_rect_visible(rect) {
            return resp;
        }
        let bubble = rect.shrink2(egui::vec2(2.0, 2.0));
        let fill = if selected { SELECTED } else { Color32::WHITE };
        let stroke = Stroke::new(if resp.hovered() || selected { 1.8_f32 } else { 1.0 }, INK);
        let painter = ui.painter_at(rect);
        painter.rect(bubble, CornerRadius::same(7), fill, stroke, egui::StrokeKind::Inside);

        // Direction tag.
        let (tag, tag_fill) = match e.dir {
            Dir::Out => ("OUT", BLUE_LIGHT),
            Dir::In => ("IN", GREEN),
        };
        let tag_rect = egui::Rect::from_min_size(bubble.min + egui::vec2(4.0, 3.0), egui::vec2(34.0, bubble.height() - 6.0));
        painter.rect_filled(tag_rect, CornerRadius::same(5), tag_fill);
        painter.text(tag_rect.center(), egui::Align2::CENTER_CENTER, tag, FontId::new(10.0, bold_family()), Color32::WHITE);

        let mut x = tag_rect.max.x + 8.0;
        let y = bubble.center().y;
        let mut put = |text: String, font: FontId, color: Color32, min_w: f32| {
            let g = painter.layout_no_wrap(text, font, color);
            let w = g.size().x;
            painter.galley(egui::pos2(x, y - g.size().y / 2.0), g, color);
            x += w.max(min_w) + 8.0;
        };
        put(format!("#{}", e.seq), FontId::proportional(10.5), INK_SOFT, 44.0);
        put(e.header.to_string(), FontId::monospace(12.0), INK_SOFT, 36.0);
        put(e.name.clone().unwrap_or_else(|| "?".into()), FontId::new(12.0, bold_family()), INK, 110.0);
        if let Some(note) = e.note {
            let color = match note {
                "blocked" => RED,
                "edited" => Color32::from_rgb(0xe0, 0x7b, 0x00),
                _ => Color32::from_rgb(0x8a, 0x3f, 0xc2),
            };
            put(note.to_uppercase(), FontId::new(10.0, bold_family()), color, 0.0);
        }
        put(e.values.clone(), FontId::monospace(12.0), INK, 0.0);
        resp
    }
}
