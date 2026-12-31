#![windows_subsystem = "windows"]
mod actions;
mod adb;
mod agent_client;
mod components;
mod gateway;
mod network;
mod proxy_library;
use android_device::{adb_wire, bridge, inspector, state};
mod build_ui;
mod bulk;
mod control;
mod dashboard;
#[cfg(debug_assertions)]
mod demo;
mod jobs;
mod macros;
mod pairing;
mod pairing_ui;
mod preview;
mod theme;
mod tray;
mod wall;

use eframe::egui::*;
use serde::{Deserialize, Serialize};
use state::tool;
use std::{
    collections::{HashMap, HashSet},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};
use theme::{icon, pal, Tone};

const PROFILES: [(&str, u32, u32, u32); 3] = [
    ("Focus", 1920, 60, 8),
    ("Balanced", 1280, 30, 4),
    ("Economy", 640, 15, 1),
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tab {
    Devices,
    Network,
    Components,
    Tools,
    Build,
    Automation,
    Preferences,
}
impl Tab {
    /// Icon, title, and what the page is for.
    fn info(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Network => (
                icon::WIFI_HIGH,
                "Network",
                "Assign routes, verify phone IP and monitor traffic",
            ),
            Self::Components => (
                icon::ANDROID_LOGO,
                "Components",
                "Set up and repair helpers on selected devices",
            ),
            Self::Devices => (
                icon::DEVICE_MOBILE,
                "Devices",
                "Connect, mirror and record Android devices",
            ),
            Self::Tools => (
                icon::WRENCH,
                "Device tools",
                "Files, apps, controls and shell for one device",
            ),
            Self::Build => (
                icon::HAMMER,
                "Build & logs",
                "Build, check and inspect Android projects",
            ),
            Self::Automation => (
                icon::ROBOT,
                "AI Automation",
                "Connect AI clients and supervise their sessions",
            ),
            Self::Preferences => (
                icon::GEAR_SIX,
                "Preferences",
                "Appearance, mirroring and device names",
            ),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    wall: wall::Preferences,
    profile: usize,
    audio: bool,
    screen_off: bool,
    show_touches: bool,
    gpu: bool,
    top: bool,
    codec: String,
    aliases: HashMap<String, String>,
    groups: HashMap<String, String>,
    on_close: tray::OnClose,
    theme: theme::Mode,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            wall: Default::default(),
            profile: 1,
            audio: false,
            screen_off: false,
            show_touches: false,
            gpu: false,
            top: false,
            codec: "h264".into(),
            aliases: HashMap::new(),
            groups: HashMap::new(),
            on_close: tray::OnClose::Ask,
            theme: theme::Mode::System,
        }
    }
}
impl Settings {
    fn load(root: &std::path::Path) -> Self {
        let file = root.join("settings.json");
        let bytes = match std::fs::read(file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::read(root.with_file_name("EscrcpyNative").join("settings.json"))
            }
            result => result,
        };
        bytes
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default()
    }
    fn args(&self, id: &str) -> Vec<String> {
        let (_, size, fps, rate) = PROFILES[self.profile];
        let mut a = vec![
            "--serial".into(),
            id.into(),
            format!("--max-size={size}"),
            format!("--max-fps={fps}"),
            format!("--video-bit-rate={rate}M"),
            format!("--video-codec={}", self.codec),
        ];
        if self.screen_off {
            a.extend(["--turn-screen-off".into(), "--keep-active".into()]);
        } else {
            a.push("--no-power-on".into());
        }
        if self.show_touches {
            a.push("--show-touches".into());
        }
        if !self.audio {
            a.push("--no-audio".into())
        }
        if self.top {
            a.push("--always-on-top".into())
        }
        a
    }
    fn save(&self) -> std::io::Result<()> {
        let p = state::root().join("settings.json");
        std::fs::create_dir_all(p.parent().unwrap())?;
        let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, p)
    }
}
struct App {
    network: network::Network,
    components: components::Components,
    devices: Vec<adb::Device>,
    rx: mpsc::Receiver<Result<Vec<adb::Device>, String>>,
    selected: HashSet<String>,
    mirrors: HashMap<String, Child>,
    wall: wall::Wall,
    jobs: jobs::Jobs,
    macros: macros::Macros,
    bulk: bulk::Bulk,
    settings: Settings,
    actions: actions::Actions,
    dashboard: dashboard::Dashboard,
    build: build_ui::BuildUi,
    tray: tray::Tray,
    tab: Tab,
    logo: TextureHandle,
    /// Settings as last written to disk.
    saved: serde_json::Value,
    query: String,
    address: String,
    notice: String,
    connection: Option<mpsc::Receiver<String>>,
    pairing: pairing_ui::Pairing,
    grid: bool,
}
fn logo(ctx: &Context) -> TextureHandle {
    let image = image::load_from_memory(include_bytes!("../assets/logo.png"))
        .expect("bundled logo")
        .into_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    ctx.load_texture(
        "logo",
        ColorImage::from_rgba_unmultiplied(size, &image),
        TextureOptions::LINEAR.with_mipmap_mode(Some(TextureFilter::Linear)),
    )
}
fn battery_icon(level: &str) -> &'static str {
    match level.trim_end_matches('%').parse::<u8>() {
        Ok(80..) => icon::BATTERY_FULL,
        Ok(50..) => icon::BATTERY_HIGH,
        Ok(20..) => icon::BATTERY_MEDIUM,
        Ok(_) => icon::BATTERY_LOW,
        Err(_) => icon::BATTERY_WARNING,
    }
}
impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = &cc.egui_ctx;
        theme::install(ctx);
        let (tx, rx) = mpsc::channel();
        let mut settings = Settings::load(&state::root());
        if settings.profile >= PROFILES.len() {
            settings.profile = 1
        }
        settings.theme.apply(ctx);
        #[cfg(debug_assertions)]
        let live = !demo::enabled();
        #[cfg(not(debug_assertions))]
        let live = true;
        if live {
            adb::watch(tx, ctx.clone());
        }
        Self {
            logo: logo(ctx),
            saved: serde_json::to_value(&settings).unwrap_or_default(),
            settings,
            rx,
            devices: vec![],
            selected: HashSet::new(),
            mirrors: HashMap::new(),
            wall: Default::default(),
            jobs: Default::default(),
            macros: Default::default(),
            bulk: Default::default(),
            actions: Default::default(),
            dashboard: Default::default(),
            network: Default::default(),
            components: Default::default(),
            build: Default::default(),
            tray: tray::Tray::new(cc),
            tab: Tab::Devices,
            query: String::new(),
            address: String::new(),
            notice: "Waiting for ADB…".into(),
            connection: None,
            pairing: Default::default(),
            grid: false,
        }
    }
    fn sync(&mut self, ctx: &Context) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Ok(ds) => {
                    let first = self.devices.is_empty();
                    self.devices = ds;
                    self.devices.sort_by_key(|d| d.state != "device");
                    self.selected.retain(|id| {
                        self.devices
                            .iter()
                            .any(|d| &d.serial == id && d.state == "device")
                    });
                    if first && self.devices.iter().filter(|d| d.state == "device").count() == 1 {
                        self.selected.insert(self.devices[0].serial.clone());
                    }
                    self.notice = "ADB connected. Listening for device changes.".into();
                }
                Err(e) => {
                    self.devices.clear();
                    self.selected.clear();
                    self.notice = e;
                }
            }
        }
        if let Some(Ok(msg)) = self.connection.as_ref().map(|r| r.try_recv()) {
            self.notice = msg;
            self.connection = None;
        }
        self.mirrors.retain(|id, p| match p.try_wait() {
            Ok(None) => true,
            Ok(Some(s)) => {
                if !s.success() {
                    self.notice = format!(
                        "Mirror exited ({s}) on {id}. Check %LOCALAPPDATA%/RustAndroidScrcpy."
                    );
                }
                false
            }
            Err(e) => {
                self.notice = e.to_string();
                false
            }
        });
        if !self.mirrors.is_empty() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if !self.grid
            || self.tab != Tab::Devices
            || ctx.input(|i| i.viewport().minimized == Some(true))
        {
            self.wall.suspend();
        }
    }
    fn mirror(&mut self, id: &str, record: bool) {
        if self.mirrors.contains_key(id) {
            return;
        }
        let path = if record {
            let Some(path) = rfd::FileDialog::new()
                .set_file_name("capture.mp4")
                .add_filter("MP4", &["mp4"])
                .save_file()
            else {
                return;
            };
            Some(path)
        } else {
            None
        };
        self.spawn_mirror(id, path);
    }
    fn spawn_mirror(&mut self, id: &str, path: Option<std::path::PathBuf>) {
        let mut cmd = Command::new(tool("scrcpy"));
        cmd.args(self.settings.args(id))
            .env("ADB", tool("adb"))
            .creation_flags(0x08000000);
        if let Some(path) = path {
            cmd.arg("--record").arg(path);
        }
        let folder = state::root();
        if std::fs::create_dir_all(&folder).is_ok() {
            if let Ok(file) = std::fs::File::create(folder.join(format!(
                "mirror-{}.log",
                id.replace(|c: char| !c.is_ascii_alphanumeric(), "_")
            ))) {
                cmd.stderr(Stdio::from(file));
            }
        }
        match cmd.spawn() {
            Ok(child) => {
                self.mirrors.insert(id.into(), child);
                self.notice =
                    "Close the mirror window to end the session or finalize recording.".into();
            }
            Err(e) => self.notice = e.to_string(),
        }
    }
    fn connect(&mut self, ctx: Context) {
        let addr = self.address.trim().to_owned();
        if addr.parse::<std::net::SocketAddr>().is_err()
            && addr.parse::<std::net::Ipv4Addr>().is_err()
        {
            self.notice = "Enter an IP address with the wireless debugging port.".into();
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.connection = Some(rx);
        self.notice = "Connecting…".into();
        std::thread::spawn(move || {
            let result = adb::command()
                .args(["connect", &addr])
                .output()
                .map(|o| {
                    format!(
                        "{}{}",
                        String::from_utf8_lossy(&o.stdout),
                        String::from_utf8_lossy(&o.stderr)
                    )
                })
                .unwrap_or_else(|e| e.to_string());
            let _ = tx.send(result.trim().into());
            ctx.request_repaint();
        });
    }
    fn online(&self) -> usize {
        self.devices.iter().filter(|d| d.state == "device").count()
    }
    fn stats(&self, ui: &mut Ui) {
        let p = pal(ui);
        let online = self.online();
        let waiting = self.devices.len() - online;
        let width = (ui.available_width() - 3. * 10.) / 4.;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.;
            for (glyph, count, label, tone) in [
                (icon::PLUGS_CONNECTED, online, "Online", Tone::Good),
                (
                    icon::CHECK_SQUARE,
                    self.selected.len(),
                    "Selected",
                    Tone::Good,
                ),
                (
                    icon::SCREENCAST,
                    self.mirrors.len(),
                    "Mirroring",
                    Tone::Good,
                ),
                (icon::WARNING, waiting, "Not ready", Tone::Warn),
            ] {
                let (fg, bg) = if count == 0 { Tone::Neutral } else { tone }.colors(p);
                theme::card(ui).inner_margin(12).show(ui, |ui| {
                    ui.set_width(width - 26.);
                    ui.horizontal_top(|ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(36., 36.), Sense::hover());
                        ui.painter().rect_filled(rect, theme::RADIUS, bg);
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            glyph,
                            FontId::proportional(19.),
                            fg,
                        );
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.;
                            ui.label(theme::strong(count.to_string(), 18.));
                            ui.add(
                                Label::new(RichText::new(label).small().color(p.muted)).truncate(),
                            );
                        });
                    });
                });
            }
        });
    }
    fn devices_ui(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.grid, false, "Devices");
            ui.selectable_value(&mut self.grid, true, "Device Wall");
            ui.separator();
            if ui.ctx().screen_rect().width() < 1050. {
                ui.menu_button(
                    format!("Actions · {} targets", self.targets().len()),
                    |ui| {
                        self.bulk
                            .toolbar(ui, self.targets().len(), self.jobs.running());
                    },
                );
            } else {
                self.bulk
                    .toolbar(ui, self.targets().len(), self.jobs.running());
            }
        });
        if self.grid {
            if !ui.ctx().input(|i| i.viewport().minimized == Some(true)) {
                let old = serde_json::to_value((&self.settings.wall, &self.settings.aliases)).ok();
                self.wall.ui(
                    ui,
                    &self.devices,
                    &mut self.selected,
                    &mut self.settings.wall,
                    &mut self.settings.aliases,
                    self.settings.gpu,
                    &mut self.macros,
                    &self.network,
                );
                if let Some(page) = self.wall.open_page.take() {
                    self.tab = page;
                    self.network.focus_selection();
                }
                if old != serde_json::to_value((&self.settings.wall, &self.settings.aliases)).ok() {
                    self.save_wall();
                }
            }
            return;
        }
        if ui.available_height() > 440. {
            self.stats(ui);
            ui.add_space(4.);
        }
        let mut select_visible = false;
        ui.horizontal_wrapped(|ui| {
            ui.add(theme::input(
                &mut self.query,
                "Search model, IP, group or serial",
                230.,
            ));
            if theme::button(ui, icon::CHECKS, "Select visible").clicked() {
                select_visible = true;
            }
            let any = !self.selected.is_empty();
            if theme::button_if(ui, any, icon::X, "Clear").clicked() {
                self.selected.clear()
            }
            let label = format!("Mirror selected ({})", self.selected.len());
            if theme::primary_if(ui, any, icon::SCREENCAST, &label).clicked() {
                for id in self.selected.clone() {
                    self.mirror(&id, false);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.;
            theme::toggle(
                ui,
                &mut self.settings.screen_off,
                "Screen off in mirror",
                "Keep Android awake and controllable with the physical display off. Applies to new Mirror and Record sessions.",
            );
            ui.add_space(8.);
            theme::toggle(
                ui,
                &mut self.settings.show_touches,
                "Show touches",
                "Highlight touches on the phone, not mouse clicks. Applies to new sessions.",
            );
        });
        ui.add_space(4.);
        let q = self.query.to_lowercase();
        let devices: Vec<_> = self
            .devices
            .iter()
            .filter(|d| {
                format!(
                    "{} {} {} {} {}",
                    self.settings
                        .groups
                        .get(&d.serial)
                        .map(String::as_str)
                        .unwrap_or(""),
                    d.model,
                    d.ip,
                    d.serial,
                    self.settings
                        .aliases
                        .get(&d.identity)
                        .or_else(|| self.settings.aliases.get(&d.serial))
                        .map(String::as_str)
                        .unwrap_or("")
                )
                .to_lowercase()
                .contains(&q)
            })
            .cloned()
            .collect();
        if select_visible {
            self.selected = devices
                .iter()
                .filter(|d| d.state == "device")
                .map(|d| d.serial.clone())
                .collect();
        }
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if devices.is_empty() {
                    if self.devices.is_empty() {
                        theme::empty(
                            ui,
                            icon::USB,
                            "No devices yet",
                            "Plug in a phone with USB debugging on, or pair one over Wi-Fi below.",
                        );
                    } else {
                        theme::empty(
                            ui,
                            icon::MAGNIFYING_GLASS,
                            "No matching devices",
                            "Try another model, IP, group or serial.",
                        );
                    }
                    return;
                }
                let gap = 12.;
                let min = 340.;
                let cols = ((ui.available_width() + gap) / (min + gap)).floor().max(1.) as usize;
                let width = (ui.available_width() + gap) / cols as f32 - gap;
                ui.spacing_mut().item_spacing = vec2(gap, gap);
                for row in devices.chunks(cols) {
                    ui.horizontal_top(|ui| {
                        for d in row {
                            ui.push_id(&d.serial, |ui| self.device_card(ui, d, width));
                        }
                    });
                }
            });
    }
    fn device_card(&mut self, ui: &mut Ui, d: &adb::Device, width: f32) {
        let p = pal(ui);
        let id = &d.serial;
        let online = d.state == "device";
        let mirroring = self.mirrors.contains_key(id);
        let mut checked = self.selected.contains(id);
        let name = [
            self.settings
                .aliases
                .get(&d.identity)
                .or_else(|| self.settings.aliases.get(id)),
            Some(&d.model),
            Some(id),
        ]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .cloned()
        .unwrap_or_default();
        let mut frame = theme::card(ui);
        if checked {
            frame = frame.stroke(Stroke::new(1.5_f32, p.accent));
        }
        // The row this card sits in is horizontal.
        ui.vertical(|ui| frame.show(ui, |ui| {
            ui.set_width(width - 35.);
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            ui.horizontal(|ui| {
                let (tone, state) = match d.state.as_str() {
                    _ if mirroring => (Tone::Good, "Mirroring"),
                    "device" => (Tone::Good, "Online"),
                    "unauthorized" => (Tone::Warn, "Unauthorized"),
                    "offline" => (Tone::Neutral, "Offline"),
                    other => (Tone::Neutral, other),
                };
                let (fg, bg) = tone.colors(p);
                let (rect, _) = ui.allocate_exact_size(vec2(42., 42.), Sense::hover());
                ui.painter().rect_filled(rect, 10, bg);
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    icon::DEVICE_MOBILE,
                    FontId::proportional(24.),
                    fg,
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::check(ui, online, &mut checked, "Select device").changed() {
                        if checked {
                            self.selected.insert(id.clone());
                        } else {
                            self.selected.remove(id);
                        }
                    }
                    theme::pill(ui, tone, state);
                    ui.with_layout(Layout::top_down(Align::LEFT), |ui| {
                        ui.spacing_mut().item_spacing.y = 1.;
                        ui.add(Label::new(theme::strong(&name, 16.)).truncate());
                        ui.add(Label::new(RichText::new(id).small().color(p.muted)).truncate())
                            .on_hover_text(id);
                    });
                });
            });
            let group = self.settings.groups.get(id).filter(|g| !g.is_empty());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.;
                let (transport_icon, transport) = if wall::wireless(d) {
                    (icon::WIFI_HIGH, "Wi-Fi / TCP")
                } else if id.starts_with("emulator-") {
                    (icon::ANDROID_LOGO, "Emulator")
                } else {
                    (icon::USB, "USB")
                };
                theme::meta(ui, transport_icon, transport);
                if online {
                    theme::meta(ui, icon::ANDROID_LOGO, &format!("Android {}", d.android));
                    if !d.ip.is_empty() {
                        theme::meta(ui, icon::WIFI_HIGH, &d.ip);
                    }
                    if !d.battery.is_empty() {
                        theme::meta(ui, battery_icon(&d.battery), &d.battery);
                    }
                } else if d.state == "unauthorized" {
                    theme::muted(ui, "Unlock the phone and allow USB debugging.");
                }
                if let Some(group) = group {
                    theme::meta(ui, icon::TAG, group);
                }
                if let Some(status) = self.network.badge(d) {
                    theme::meta(ui, icon::WIFI_HIGH, &status);
                }
            });
            ui.add_enabled_ui(online, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled_ui(!mirroring, |ui| {
                        ui.horizontal(|ui| {
                            if theme::primary(ui, icon::SCREENCAST, "Mirror").clicked() {
                                self.mirror(id, false)
                            }
                            if theme::button(ui, icon::RECORD, "Record")
                                .on_hover_text("Mirror and save an MP4")
                                .clicked()
                            {
                                self.mirror(id, true)
                            }
                        });
                    });
                    if theme::button(ui, icon::WRENCH, "Tools").clicked() {
                        self.selected = HashSet::from([id.clone()]);
                        self.tab = Tab::Tools;
                    }
                    ui.menu_button("More", |ui| {
                        for tab in [Tab::Network, Tab::Components] {
                            if ui.button(tab.info().1).clicked() {
                                self.selected = HashSet::from([id.clone()]);
                                self.tab = tab;
                                self.network.focus_selection();
                                ui.close_menu();
                            }
                        }
                    });
                });
                if mirroring {
                    theme::muted(
                        ui,
                        "In mirror: Left Alt+O screen off, Left Alt+Shift+O screen on, Left Alt+R rotate",
                    );
                }
            });
        }));
    }
    fn save_wall(&mut self) {
        // Preserve uncommitted Preferences edits until the user explicitly saves them.
        let mut saved = self.saved.clone();
        saved["wall"] = serde_json::to_value(&self.settings.wall).unwrap_or_default();
        saved["aliases"] = serde_json::to_value(&self.settings.aliases).unwrap_or_default();
        if let Ok(settings) = serde_json::from_value::<Settings>(saved.clone()) {
            match settings.save() {
                Ok(()) => self.saved = saved,
                Err(e) => self.notice = format!("Could not save wall: {e}"),
            }
        }
    }
    fn targets(&self) -> Vec<String> {
        let ids = if self.grid {
            self.wall
                .visible_serials(&self.devices, &self.settings.wall)
        } else {
            self.devices.iter().map(|d| d.serial.clone()).collect()
        };
        let mut seen = HashSet::new();
        ids.into_iter()
            .filter(|id| {
                self.selected.contains(id)
                    && self.devices.iter().any(|d| {
                        d.serial == *id
                            && d.state == "device"
                            && seen.insert(if d.identity.is_empty() {
                                id.clone()
                            } else {
                                d.identity.clone()
                            })
                    })
            })
            .collect()
    }
    fn settings_ui(&mut self, ui: &mut Ui) {
        theme::panel(ui, |ui| {
            theme::section(ui, icon::PALETTE, "Appearance", "");
            if theme::segmented(
                ui,
                &mut self.settings.theme,
                &[
                    (theme::Mode::System, icon::DESKTOP, "System"),
                    (theme::Mode::Light, icon::SUN, "Light"),
                    (theme::Mode::Dark, icon::MOON, "Dark"),
                ],
            ) {
                self.settings.theme.apply(ui.ctx());
            }
        });
        theme::panel(ui, |ui| {
            theme::section(
                ui,
                icon::MONITOR_PLAY,
                "Mirror profile",
                "Applies to new windows. Size is the longest edge in pixels.",
            );
            self.profiles(ui);
            ui.add_space(4.);
            ui.horizontal(|ui| {
                ui.label("Codec");
                let mut codec = ["h264", "h265", "av1"]
                    .into_iter()
                    .find(|c| *c == self.settings.codec)
                    .unwrap_or("");
                if theme::segmented(
                    ui,
                    &mut codec,
                    &[
                        ("h264", "", "H.264"),
                        ("h265", "", "H.265"),
                        ("av1", "", "AV1"),
                    ],
                ) {
                    self.settings.codec = codec.into();
                }
            });
            ui.add_space(4.);
            theme::toggle(ui, &mut self.settings.audio, "Stream audio", "");
            theme::toggle(ui, &mut self.settings.top, "Keep mirror windows on top", "");
            theme::toggle(
                ui,
                &mut self.settings.gpu,
                "Decode grid previews on the GPU",
                "Tries D3D11VA and falls back to the CPU.",
            );
        });
        theme::panel(ui, |ui| {
            theme::section(ui, icon::APP_WINDOW, "Closing the window", "");
            self.settings.on_close.ui(ui);
        });
        theme::panel(ui, |ui| {
            theme::section(
                ui,
                icon::TAG,
                "Names and groups",
                "Search for a group on Devices, then choose Select visible.",
            );
            if self.devices.is_empty() {
                theme::muted(ui, "Connected devices appear here.");
            }
            for d in &self.devices {
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized(
                        [150., 32.],
                        Label::new(if d.model.is_empty() {
                            &d.serial
                        } else {
                            &d.model
                        })
                        .truncate()
                        .halign(Align::LEFT),
                    )
                    .on_hover_text(&d.serial);
                    for (map, hint) in [
                        (&mut self.settings.aliases, "Name"),
                        (&mut self.settings.groups, "Group"),
                    ] {
                        let key = if hint == "Name" && !d.identity.is_empty() {
                            &d.identity
                        } else {
                            &d.serial
                        };
                        let mut text = map
                            .get(key)
                            .or_else(|| map.get(&d.serial))
                            .cloned()
                            .unwrap_or_default();
                        if ui.add(theme::input(&mut text, hint, 140.)).changed() {
                            map.insert(key.clone(), text);
                        }
                    }
                });
            }
        });
    }
    fn profiles(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        let width = (ui.available_width() - 20.) / 3.;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.;
            for (i, (name, size, fps, rate)) in PROFILES.into_iter().enumerate() {
                let on = self.settings.profile == i;
                let (rect, r) = ui.allocate_exact_size(vec2(width, 82.), Sense::click());
                r.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, on, name));
                if r.clicked() {
                    self.settings.profile = i;
                }
                let edge = if on || r.has_focus() {
                    p.accent
                } else if r.hovered() {
                    p.muted
                } else {
                    p.border
                };
                ui.painter().rect(
                    rect,
                    10,
                    if on { p.accent_soft } else { p.raised },
                    Stroke::new(if on { 1.5 } else { 1_f32 }, edge),
                    StrokeKind::Inside,
                );
                let mut inner = ui.new_child(
                    UiBuilder::new()
                        .max_rect(rect.shrink2(vec2(12., 10.)))
                        .layout(Layout::top_down(Align::LEFT)),
                );
                inner.spacing_mut().item_spacing.y = 2.;
                for text in [
                    theme::strong(name, 15.).color(if on { p.accent } else { p.text }),
                    RichText::new(format!("{size} px, {fps} fps")).small(),
                    RichText::new(format!("{rate} Mbps")).small().color(p.muted),
                ] {
                    inner.add(Label::new(text).truncate().selectable(false));
                }
            }
        });
    }
    fn save(&mut self) {
        self.notice = match self.settings.save() {
            Ok(()) => {
                self.saved = serde_json::to_value(&self.settings).unwrap_or_default();
                "Preferences saved.".into()
            }
            Err(e) => e.to_string(),
        };
    }
    fn nav(&mut self, ui: &mut Ui, tab: Tab) {
        let p = pal(ui);
        let on = self.tab == tab;
        let (glyph, title, _) = tab.info();
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 38.), Sense::click());
        r.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, on, title));
        if r.clicked() {
            self.tab = tab;
        }
        let fill = if on {
            p.accent_soft
        } else if r.hovered() {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        let edge = if r.has_focus() { p.accent } else { fill };
        ui.painter().rect(
            rect,
            theme::RADIUS,
            fill,
            Stroke::new(1_f32, edge),
            StrokeKind::Inside,
        );
        let color = if on { p.accent } else { p.text };
        let text = |x, size, text: RichText| {
            let galley = WidgetText::from(text.color(color)).into_galley(
                ui,
                Some(TextWrapMode::Extend),
                f32::INFINITY,
                FontId::proportional(size),
            );
            let y = rect.center().y - galley.size().y / 2.;
            ui.painter().galley(pos2(rect.left() + x, y), galley, color);
        };
        text(11., 19., RichText::new(glyph).size(19.));
        text(
            40.,
            14.,
            if on {
                theme::strong(title, 14.)
            } else {
                RichText::new(title).size(14.)
            },
        );
    }
    fn sidebar(&mut self, ui: &mut Ui) {
        let p = pal(ui);
        ui.horizontal(|ui| {
            ui.add(Image::new(&self.logo).fit_to_exact_size(vec2(38., 38.)));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                ui.label(theme::strong("AndroidTools", 16.));
                theme::muted(ui, concat!("Version ", env!("CARGO_PKG_VERSION")));
            });
        });
        ui.add_space(14.);
        ui.spacing_mut().item_spacing.y = 4.;
        for (group, tabs) in [
            (
                "Device",
                &[Tab::Devices, Tab::Tools, Tab::Network, Tab::Components][..],
            ),
            ("Workspace", &[Tab::Build, Tab::Automation]),
            ("App", &[Tab::Preferences]),
        ] {
            ui.add_space(8.);
            ui.label(theme::strong(group, 12.).color(p.muted));
            for tab in tabs {
                self.nav(ui, *tab);
            }
        }
        ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
            let dark = ui.visuals().dark_mode;
            let (glyph, label, next) = if dark {
                (icon::SUN, "Light theme", theme::Mode::Light)
            } else {
                (icon::MOON, "Dark theme", theme::Mode::Dark)
            };
            if theme::button(ui, glyph, label).clicked() {
                self.settings.theme = next;
                next.apply(ui.ctx());
                // Persist only the theme: other edits wait for Save preferences.
                let mut saved = self.saved.clone();
                saved["theme"] = serde_json::to_value(next).unwrap_or_default();
                if let Ok(settings) = serde_json::from_value::<Settings>(saved.clone()) {
                    match settings.save() {
                        Ok(()) => self.saved = saved,
                        Err(e) => self.notice = e.to_string(),
                    }
                }
            }
        });
    }
    fn header(&mut self, ui: &mut Ui) {
        let (_, title, hint) = self.tab.info();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                ui.label(theme::strong(title, 24.));
                theme::muted(ui, hint);
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.tab == Tab::Preferences {
                    let changed =
                        serde_json::to_value(&self.settings).is_ok_and(|v| v != self.saved);
                    ui.add_enabled_ui(changed, |ui| {
                        if theme::primary(ui, icon::FLOPPY_DISK, "Save preferences").clicked() {
                            self.save();
                        }
                    });
                } else if self.tab == Tab::Devices {
                    theme::pill(
                        ui,
                        Tone::Neutral,
                        &format!("{} profile", PROFILES[self.settings.profile].0),
                    )
                    .on_hover_text("Change it in Preferences");
                }
            });
        });
        ui.add_space(8.);
    }
    fn footer(&mut self, ui: &mut Ui) {
        if self.tab == Tab::Devices && !self.grid {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::strong(
                    format!("{}  Wireless ADB", icon::WIFI_HIGH),
                    14.,
                ));
                ui.add(theme::input(&mut self.address, "IP:port", 130.));
                if theme::button_if(ui, self.connection.is_none(), icon::PLUGS, "Connect")
                    .on_hover_text("Use the port shown after pairing")
                    .clicked()
                {
                    self.connect(ui.ctx().clone())
                }
                if theme::button(ui, icon::QR_CODE, "Pair device").clicked() {
                    self.pairing.open = true;
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            if self.jobs.running() && ui.link("Tasks running").clicked() {
                self.bulk.page = Some(bulk::Page::Tasks);
            }
            self.macros.indicator(ui);
            theme::meta(ui, icon::INFO, &self.notice);
        });
    }
}
impl Drop for App {
    fn drop(&mut self) {
        self.macros.stop();
        self.wall.suspend();
        self.jobs.shutdown();
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.sync(ctx);
        self.jobs.poll();
        self.network.tick(ctx, &self.devices);
        self.components.tick(ctx);
        self.build.sync_deploy(&mut self.jobs);
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.macros.stop();
        }
        if self.jobs.running() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.build.sync(ctx, self.tab == Tab::Build);
        if self.pairing.open && ctx.input(|i| i.viewport().close_requested()) {
            self.pairing.close();
        }
        if self
            .tray
            .hidden(ctx, self.settings.on_close, &mut self.notice)
        {
            self.wall.suspend();
            return;
        }
        #[cfg(debug_assertions)]
        demo::step(self, ctx);
        let p = theme::pal_ctx(ctx);
        SidePanel::left("nav")
            .resizable(false)
            .exact_width(212.)
            .frame(Frame::new().fill(p.side).inner_margin(14))
            .show(ctx, |ui| {
                if ui.available_height() < 500. {
                    ScrollArea::vertical().show(ui, |ui| {
                        ui.allocate_ui(vec2(ui.available_width(), 500.), |ui| self.sidebar(ui))
                    });
                } else {
                    self.sidebar(ui);
                }
            });
        TopBottomPanel::bottom("status")
            .frame(
                Frame::new()
                    .fill(p.side)
                    .inner_margin(Margin::symmetric(24, 10)),
            )
            .show(ctx, |ui| self.footer(ui));
        CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: 24,
                right: 24,
                top: 18,
                bottom: 8,
            }))
            .show(ctx, |ui| {
                self.header(ui);
                match self.tab {
                    Tab::Devices => self.devices_ui(ui),
                    Tab::Network => {
                        self.network
                            .ui(ui, &self.devices, &self.targets(), &self.settings.groups)
                    }
                    Tab::Components => {
                        let targets = self.targets();
                        ScrollArea::vertical()
                            .id_salt("component-scroll")
                            .show(ui, |ui| {
                                self.components.ui(ui, &targets, &mut self.jobs);
                            });
                    }
                    Tab::Tools => {
                        let mut ids = self.targets();
                        ids.sort();
                        ScrollArea::vertical()
                            .id_salt("tools-scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.actions.ui(ui, &ids));
                    }
                    Tab::Automation => self.dashboard.ui(ui, &self.devices),
                    Tab::Build => self.build.ui(ui, &self.targets()),
                    Tab::Preferences => {
                        ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.settings_ui(ui));
                    }
                }
            });
        let targets = self.targets();
        self.bulk.show(
            ctx,
            &self.devices,
            &targets,
            &mut self.jobs,
            &mut self.macros,
        );
        if let Some(batch) = self.bulk.record.take() {
            for (id, path) in batch {
                if !self.mirrors.contains_key(&id) {
                    self.spawn_mirror(&id, Some(path));
                }
            }
        }
        self.pairing.show(ctx);
    }
}
fn main() -> eframe::Result {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("__worker") {
        let result = android_tools::jobs::worker(&serde_json::json!({"job":args.next()}));
        std::process::exit(if result.is_ok_and(|v| v["ok"] != false) {
            0
        } else {
            1
        });
    }
    #[cfg(debug_assertions)]
    demo::isolate();
    #[cfg(debug_assertions)]
    let size = demo::size();
    #[cfg(not(debug_assertions))]
    let size = [1160., 780.];
    let result = eframe::run_native(
        "AndroidTools",
        eframe::NativeOptions {
            viewport: ViewportBuilder::default()
                .with_inner_size(size)
                .with_min_inner_size([780., 550.])
                .with_icon(
                    eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo.png"))
                        .expect("bundled logo"),
                ),
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    );
    control::shutdown();
    preview::shutdown();
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_settings_only_when_new_file_is_absent() -> std::io::Result<()> {
        use std::fs;
        let root = std::env::temp_dir().join(format!("ras-settings-{}", std::process::id()));
        fs::create_dir(&root)?;
        let old = root.join("EscrcpyNative");
        let new = root.join("RustAndroidScrcpy");
        fs::create_dir(&old)?;
        fs::write(old.join("settings.json"), r#"{"profile":2}"#)?;
        assert_eq!(Settings::load(&new).profile, 2);
        fs::create_dir(&new)?;
        fs::write(new.join("settings.json"), r#"{"profile":0}"#)?;
        assert_eq!(Settings::load(&new).profile, 0);
        fs::remove_dir_all(root)
    }

    #[test]
    fn screen_off_keeps_control_and_prevents_idle_sleep() {
        let mut settings = Settings::default();
        let normal = settings.args("phone");
        assert!(normal.iter().any(|a| a == "--no-power-on"));
        settings.screen_off = true;
        settings.show_touches = true;
        let dark = settings.args("phone");
        for flag in ["--turn-screen-off", "--keep-active", "--show-touches"] {
            assert!(!normal.iter().any(|a| a == flag));
            assert!(dark.iter().any(|a| a == flag));
        }
        assert!(!dark
            .iter()
            .any(|a| a == "--no-power-on" || a == "--no-control"));
    }

    #[test]
    fn profile_flags() {
        let mut s = Settings::default();
        for (i, (_, size, fps, rate)) in PROFILES.iter().enumerate() {
            s.profile = i;
            let args = s.args("device-1");
            assert_eq!(args[1], "device-1");
            for flag in [
                format!("--max-size={size}"),
                format!("--max-fps={fps}"),
                format!("--video-bit-rate={rate}M"),
                "--no-audio".into(),
            ] {
                assert!(args.contains(&flag));
            }
        }
    }
}
