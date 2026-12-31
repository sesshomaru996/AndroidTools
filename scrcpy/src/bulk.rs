mod actions;
mod text;
mod wifi;
use crate::{
    adb,
    control::{self, Input},
    jobs::{Jobs, Step},
    macros::Macros,
    theme,
};
use eframe::egui::*;
use std::{path::PathBuf, sync::mpsc};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Page {
    Install,
    Text,
    Gesture,
    Actions,
    Wifi,
    Capture,
    Macros,
    Tasks,
}
const PAGES: [(Page, &str); 8] = [
    (Page::Install, "Install APK"),
    (Page::Text, "Input text"),
    (Page::Gesture, "Tap / swipe"),
    (Page::Actions, "More actions"),
    (Page::Wifi, "Quick Wi-Fi"),
    (Page::Capture, "Capture"),
    (Page::Macros, "Macros"),
    (Page::Tasks, "Tasks"),
];
#[derive(Default)]
pub struct Bulk {
    pub(super) page: Option<Page>,
    text: text::Text,
    actions: actions::Actions,
    wifi: wifi::Wifi,
    gesture: Gesture,
    pictures: Vec<(String, TextureHandle)>,
    pending: Option<mpsc::Receiver<actions::Picture>>,
    error: String,
    pub record: Option<Vec<(String, PathBuf)>>,
}
struct Gesture {
    from: [u16; 2],
    to: [u16; 2],
    duration: u64,
    pixels: bool,
    kind: usize,
}
impl Default for Gesture {
    fn default() -> Self {
        Self {
            from: [50, 75],
            to: [50, 25],
            duration: 500,
            pixels: false,
            kind: 0,
        }
    }
}
impl Gesture {
    fn ui(
        &mut self,
        ui: &mut Ui,
        targets: &[String],
        jobs: &mut Jobs,
        macros: &mut Macros,
    ) -> bool {
        ui.horizontal_wrapped(|ui| {
            for (i, label) in ["Tap", "Double tap", "Long press", "Swipe"]
                .iter()
                .enumerate()
            {
                ui.selectable_value(&mut self.kind, i, *label);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.pixels, false, "Relative (%)");
            ui.selectable_value(&mut self.pixels, true, "Absolute (px)");
        });
        let max = if self.pixels { u16::MAX } else { 100 };
        for (label, point) in [("Start", &mut self.from), ("End", &mut self.to)]
            .into_iter()
            .take(if self.kind == 3 { 2 } else { 1 })
        {
            ui.horizontal(|ui| {
                ui.label(label);
                for (axis, value) in ["X", "Y"].into_iter().zip(point) {
                    ui.label(axis);
                    ui.add(DragValue::new(value).range(0..=max));
                }
            });
        }
        if self.kind >= 2 {
            ui.add(
                DragValue::new(&mut self.duration)
                    .range(1..=60000)
                    .suffix(" ms"),
            );
        }
        if self.pixels {
            ui.small("Pixels use Android display coordinates. Absolute actions are not recorded in relative macros.");
        }
        if !ui.button("Send gesture").clicked() {
            return false;
        }
        let title = ["Tap", "Double tap", "Long press", "Swipe"][self.kind];
        let to = if self.kind == 2 { self.from } else { self.to };
        let step = if self.pixels {
            let [x, y] = self.from;
            let cmd = match self.kind {
                0 => format!("input tap {x} {y}"),
                1 => format!("input tap {x} {y} && input tap {x} {y}"),
                _ => format!("input swipe {x} {y} {} {} {}", to[0], to[1], self.duration),
            };
            actions::shell(cmd)
        } else {
            let from = self.from.map(|n| f32::from(n.min(100)) / 100.);
            let inputs = match self.kind {
                0 | 1 => vec![Input::Tap { point: from }; self.kind + 1],
                _ => vec![Input::Swipe {
                    from,
                    to: to.map(|n| f32::from(n.min(100)) / 100.),
                    duration_ms: self.duration,
                }],
            };
            for input in &inputs {
                macros.record_input(input);
            }
            Step::cancellable(title, move |id, stop| {
                control::send_batch_cancelled(id, inputs.clone(), stop).map(|_| "Sent".to_string())
            })
        };
        jobs.enqueue(title, targets.to_vec(), vec![step], false)
    }
}
impl Bulk {
    pub fn toolbar(&mut self, ui: &mut Ui, count: usize, running: bool) {
        ui.label(theme::strong(format!("{count} target(s)"), 13.));
        for (page, label) in PAGES {
            if ui
                .selectable_label(self.page == Some(page), label)
                .clicked()
            {
                self.page = Some(page);
                if ui.ctx().screen_rect().width() < 1050. {
                    ui.close_menu();
                }
            }
        }
        if running {
            ui.spinner();
        }
    }

    fn capture(&mut self, ui: &mut Ui, ids: &[String], jobs: &mut Jobs, macros: &mut Macros) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!ids.is_empty(), Button::new("Save screenshots & compare…"))
                .clicked()
            {
                if let Some(base) = rfd::FileDialog::new().pick_folder() {
                    let (tx, rx) = mpsc::channel();
                    match actions::capture(&base, ids.to_vec(), tx) {
                        Ok(step) => {
                            self.pending = Some(rx);
                            self.pictures.clear();
                            self.error.clear();
                            macros.record(crate::macros::Step::Screenshot);
                            jobs.enqueue("Screenshots", ids.to_vec(), vec![step], false);
                        }
                        Err(e) => self.error = e,
                    }
                }
            }
            if ui
                .add_enabled(!ids.is_empty(), Button::new("Record MP4…"))
                .clicked()
            {
                if let Some(base) = rfd::FileDialog::new().pick_folder() {
                    match actions::output_folder(&base) {
                        Ok(dir) => {
                            self.record = Some(
                                ids.iter()
                                    .enumerate()
                                    .map(|(i, id)| {
                                        (
                                            id.clone(),
                                            dir.join(format!("{}.mp4", actions::filename(i, id))),
                                        )
                                    })
                                    .collect(),
                            )
                        }
                        Err(e) => self.error = e,
                    }
                }
            }
        });
        ui.small("Record starts a separate mirror for each idle device. Close each mirror to finalize the MP4.");
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        if let Some(rx) = &self.pending {
            for (id, image) in rx.try_iter() {
                self.pictures.push((
                    id.clone(),
                    ui.ctx().load_texture(id, image, TextureOptions::LINEAR),
                ));
            }
            self.pictures.sort_by(|a, b| a.0.cmp(&b.0));
        }
        ScrollArea::horizontal().show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (id, tex) in &self.pictures {
                    ui.vertical(|ui| {
                        ui.label(id);
                        ui.add(Image::new(tex).max_size(vec2(320., 440.)));
                    });
                }
            });
        });
    }
    pub fn show(
        &mut self,
        ctx: &Context,
        devices: &[adb::Device],
        targets: &[String],
        jobs: &mut Jobs,
        macros: &mut Macros,
    ) {
        let files = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .filter(|p| p.extension().is_some_and(|v| v.eq_ignore_ascii_case("apk")))
                .collect::<Vec<_>>()
        });
        if !files.is_empty() {
            jobs.add_apks(files);
            self.page = Some(Page::Install);
        }
        let Some(mut page) = self.page else { return };
        let mut open = true;
        Window::new("Device actions")
            .open(&mut open)
            .default_width(680.)
            .default_height(480.)
            .max_width((ctx.screen_rect().width() - 40.).max(320.))
            .max_height((ctx.screen_rect().height() - 90.).max(200.))
            .resizable(true)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (p, label) in PAGES {
                        ui.selectable_value(&mut page, p, label);
                    }
                });
                ui.separator();
                if !matches!(page, Page::Tasks | Page::Wifi) {
                    ui.collapsing(
                        format!("{} online target(s) · review selection", targets.len()),
                        |ui| {
                            for (i, id) in targets.iter().enumerate() {
                                ui.label(format!("{:02}  {id}", i + 1));
                            }
                        },
                    );
                    if targets.is_empty() {
                        ui.label("Select online devices in Devices or Device Wall.");
                    }
                }
                let mut queued = false;
                ui.push_id(page, |ui| match page {
                    Page::Install => jobs.show_installer(ui, devices, targets),
                    Page::Tasks => jobs.show_monitor(ui),
                    Page::Macros => macros.ui(ui, targets),
                    Page::Capture => self.capture(ui, targets, jobs, macros),
                    Page::Wifi => queued = self.wifi.ui(ui, devices, jobs),
                    _ => {
                        queued = ui
                            .add_enabled_ui(!targets.is_empty(), |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    for (label, code) in [
                                        ("Home", 3),
                                        ("Back", 4),
                                        ("Recent", 187),
                                        ("Power", 26),
                                        ("Vol +", 24),
                                        ("Vol −", 25),
                                        ("Enter", 66),
                                        ("Delete", 67),
                                    ] {
                                        if ui.button(label).clicked() {
                                            macros.record_input(&Input::KeyPress(code));
                                            jobs.enqueue(
                                                label,
                                                targets.to_vec(),
                                                vec![actions::shell(format!(
                                                    "input keyevent {code}"
                                                ))],
                                                false,
                                            );
                                        }
                                    }
                                });
                                ui.separator();
                                match page {
                                    Page::Text => self.text.ui(ui, targets, devices, jobs, macros),
                                    Page::Gesture => self.gesture.ui(ui, targets, jobs, macros),
                                    _ => self.actions.ui(ui, targets, jobs, macros),
                                }
                            })
                            .inner;
                    }
                });
                if queued {
                    page = Page::Tasks;
                }
                if jobs.running() && page != Page::Tasks {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        if ui.link("View running tasks").clicked() {
                            page = Page::Tasks;
                        }
                    });
                }
            });
        if !open || page != Page::Wifi {
            self.wifi.clear_password(ctx);
        }
        self.page = open.then_some(page);
    }
}
