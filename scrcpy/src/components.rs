mod device;

use crate::{
    jobs::{Jobs, Step},
    theme::{self, icon, Tone},
};
use eframe::egui::{self, Ui};
use std::{collections::HashMap, path::PathBuf, sync::mpsc, time::Instant};

pub(crate) use device::scrcpy_copy;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Component {
    Scrcpy,
    Inspector,
    Shizuku,
    Agent,
}

impl Component {
    const ALL: [Self; 4] = [Self::Agent, Self::Scrcpy, Self::Inspector, Self::Shizuku];

    fn name(self) -> &'static str {
        match self {
            Self::Scrcpy => "scrcpy server",
            Self::Inspector => "ras-inspector",
            Self::Shizuku => "Shizuku",
            Self::Agent => "AndroidTools Agent",
        }
    }

    fn summary(self) -> &'static str {
        match self {
            Self::Scrcpy => "Preview and input transport. The managed copy is optional; a fresh session can still upload the server.",
            Self::Inspector => "Read-only UI helper for automation; runs over ADB without installing an app.",
            Self::Shizuku => "Optional. Starts an existing Shizuku installation; does not install or remove it.",
            Self::Agent => "Optional debug APK for VPN routing and device telemetry.",
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Action {
    Check,
    Setup,
    Repair,
    Restart,
    Stop,
    Cleanup,
    Uninstall,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Check => "Check",
            Self::Setup => "Setup",
            Self::Repair => "Repair",
            Self::Restart => "Restart",
            Self::Stop => "Stop",
            Self::Cleanup => "Clean up",
            Self::Uninstall => "Uninstall",
        }
    }
}

struct Health {
    state: &'static str,
    detail: String,
    tone: Tone,
}

impl Health {
    fn ready(detail: impl Into<String>) -> Self {
        Self {
            state: "Ready",
            detail: detail.into(),
            tone: Tone::Good,
        }
    }

    fn missing(detail: impl Into<String>) -> Self {
        Self {
            state: "Not set up",
            detail: detail.into(),
            tone: Tone::Neutral,
        }
    }

    fn attention(detail: impl Into<String>) -> Self {
        Self {
            state: "Needs attention",
            detail: detail.into(),
            tone: Tone::Warn,
        }
    }

    fn failed(detail: String) -> Self {
        Self {
            state: "Failed",
            detail,
            tone: Tone::Bad,
        }
    }
}

struct Report {
    serial: String,
    component: Component,
    health: Health,
    when: Instant,
}

struct Confirmation {
    component: Component,
    action: Action,
    serials: Vec<String>,
    consequence: &'static str,
    apk: Option<PathBuf>,
}

pub struct Components {
    device: Option<String>,
    apk: Option<PathBuf>,
    recommend_agent: bool,
    reports: HashMap<(String, Component), Report>,
    tx: mpsc::Sender<Report>,
    rx: mpsc::Receiver<Report>,
    pending: Option<Confirmation>,
    notice: String,
}

impl Default for Components {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            device: None,
            apk: None,
            recommend_agent: false,
            reports: HashMap::new(),
            tx,
            rx,
            pending: None,
            notice: String::new(),
        }
    }
}

impl Components {
    pub fn tick(&mut self, ctx: &egui::Context) {
        for report in self.rx.try_iter() {
            self.reports
                .insert((report.serial.clone(), report.component), report);
            ctx.request_repaint();
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, serials: &[String], jobs: &mut Jobs) {
        if self
            .device
            .as_ref()
            .is_some_and(|serial| !serials.contains(serial))
        {
            self.device = None;
        }
        #[cfg(debug_assertions)]
        let live = !crate::demo::enabled();
        #[cfg(not(debug_assertions))]
        let live = true;
        theme::panel(ui, |ui| {
            theme::section(
                ui,
                icon::PACKAGE,
                "Device Components",
                "Manage Android-side helpers on selected devices.",
            );
            if serials.is_empty() {
                theme::muted(ui, "Select at least one online device.");
            } else {
                ui.horizontal_wrapped(|ui| {
                    egui::ComboBox::from_id_salt("components-target")
                        .selected_text(
                            self.device
                                .clone()
                                .unwrap_or_else(|| format!("Selected devices ({})", serials.len())),
                        )
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.device, None, "Selected devices");
                            for serial in serials {
                                ui.selectable_value(&mut self.device, Some(serial.clone()), serial);
                            }
                        });
                    if ui
                        .add_enabled(live, egui::Button::new("Check all components"))
                        .clicked()
                    {
                        let targets = self.targets(serials);
                        self.enqueue(
                            ui.ctx(),
                            jobs,
                            &Component::ALL,
                            Action::Check,
                            targets,
                            None,
                        );
                    }
                    if ui
                        .add_enabled(live, egui::Button::new("Setup Recommended"))
                        .clicked()
                    {
                        let mut recommended = vec![Component::Scrcpy, Component::Inspector];
                        if self.recommend_agent {
                            recommended.push(Component::Agent);
                        }
                        self.enqueue(
                            ui.ctx(),
                            jobs,
                            &recommended,
                            Action::Setup,
                            self.targets(serials),
                            self.apk.clone(),
                        );
                    }
                });
                ui.checkbox(
                    &mut self.recommend_agent,
                    "Include optional AndroidTools Agent in recommended setup",
                );
            }
            if !self.notice.is_empty() {
                theme::muted(ui, &self.notice);
            }
        });

        for component in Component::ALL {
            let targets = self.targets(serials);
            theme::panel(ui, |ui| {
                theme::section(ui, icon::PACKAGE, component.name(), component.summary());
                if component == Component::Agent {
                    self.apk_picker(ui);
                }
                ui.horizontal_wrapped(|ui| {
                    for action in [
                        Action::Check,
                        Action::Setup,
                        Action::Repair,
                        Action::Restart,
                        Action::Stop,
                        Action::Cleanup,
                        Action::Uninstall,
                    ] {
                        if !Self::supports(component, action) {
                            continue;
                        }
                        let response = ui.add_enabled(
                                live && !targets.is_empty(),
                                egui::Button::new(action.name()),
                            );
                        let response = if component == Component::Scrcpy && action == Action::Restart {
                            response.on_hover_text("Starts a fresh test session without interrupting active mirrors or previews.")
                        } else {
                            response
                        };
                        if response.clicked() {
                            let apk = self.apk.clone();
                            if let Some(consequence) = Self::consequence(component, action) {
                                self.pending = Some(Confirmation {
                                    component,
                                    action,
                                    serials: targets.clone(),
                                    consequence,
                                    apk,
                                });
                            } else {
                                self.enqueue(
                                    ui.ctx(),
                                    jobs,
                                    &[component],
                                    action,
                                    targets.clone(),
                                    apk,
                                );
                            }
                        }
                    }
                });
                for serial in &targets {
                    self.report_ui(ui, serial, component, targets.len() > 1);
                }
            });
        }
        self.confirm(ui.ctx(), jobs);
    }

    fn targets(&self, selected: &[String]) -> Vec<String> {
        self.device
            .as_ref()
            .map_or_else(|| selected.to_vec(), |serial| vec![serial.clone()])
    }

    fn supports(component: Component, action: Action) -> bool {
        match action {
            Action::Uninstall => component == Component::Agent,
            Action::Restart => component != Component::Shizuku,
            Action::Cleanup => component == Component::Scrcpy,
            Action::Stop => matches!(component, Component::Inspector | Component::Agent),
            _ => true,
        }
    }

    fn consequence(component: Component, action: Action) -> Option<&'static str> {
        match (component, action) {
            (Component::Agent, Action::Uninstall) => {
                Some("Removes the agent and its app data and stops its VPN.")
            }
            (Component::Agent, Action::Stop | Action::Repair | Action::Restart) => {
                Some("Stops the agent and disconnects its VPN if one is running.")
            }
            (Component::Inspector, Action::Stop | Action::Repair | Action::Restart) => {
                Some("Interrupts clients using the persistent inspector on these devices.")
            }
            _ => None,
        }
    }

    fn apk_picker(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            theme::muted(
                ui,
                if self.apk.is_some() {
                    "Selected debug APK"
                } else {
                    "Packaged or locally built debug APK"
                },
            );
            if ui.button("Choose APK…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Android package", &["apk"])
                    .pick_file()
                {
                    self.apk = Some(path);
                }
            }
            if self.apk.is_some() && ui.button("Use default").clicked() {
                self.apk = None;
            }
        });
        if let Some(path) = &self.apk {
            theme::muted(ui, &path.to_string_lossy());
        }
    }

    fn report_ui(&self, ui: &mut Ui, serial: &str, component: Component, show_serial: bool) {
        ui.horizontal_wrapped(|ui| {
            if show_serial {
                ui.label(serial);
            }
            if let Some(report) = self.reports.get(&(serial.to_owned(), component)) {
                theme::pill(ui, report.health.tone, report.health.state);
                ui.label(&report.health.detail);
                theme::muted(ui, &format!("{}s ago", report.when.elapsed().as_secs()));
            } else {
                theme::muted(ui, "Not checked");
            }
        });
    }

    fn confirm(&mut self, ctx: &egui::Context, jobs: &mut Jobs) {
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        let mut confirmed = false;
        let mut dismissed = false;
        egui::Window::new(format!(
            "{} {}",
            pending.action.name(),
            pending.component.name()
        ))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(pending.consequence);
            ui.label(format!("Devices: {}", pending.serials.join(", ")));
            ui.horizontal(|ui| {
                confirmed = ui.button(pending.action.name()).clicked();
                dismissed = ui.button("Cancel").clicked();
            });
        });
        if confirmed {
            let pending = self.pending.take().unwrap();
            self.enqueue(
                ctx,
                jobs,
                &[pending.component],
                pending.action,
                pending.serials,
                pending.apk,
            );
        } else if dismissed {
            self.pending = None;
        }
    }

    fn enqueue(
        &mut self,
        ctx: &egui::Context,
        jobs: &mut Jobs,
        components: &[Component],
        action: Action,
        serials: Vec<String>,
        apk: Option<PathBuf>,
    ) {
        let steps = components
            .iter()
            .map(|&component| {
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                let apk = apk.clone();
                Step::cancellable(
                    format!("{} · {}", component.name(), action.name()),
                    move |serial, stop| {
                        let result = device::run(serial, component, action, apk.as_deref(), stop);
                        if matches!(&result, Err(error) if error == "Cancelled") {
                            return Err("Cancelled".into());
                        }
                        let (health, outcome) = match result {
                            Ok(health) => {
                                let outcome = format!("{} · {}", health.state, health.detail);
                                (health, Ok(outcome))
                            }
                            Err(error) => (Health::failed(error.clone()), Err(error)),
                        };
                        let _ = tx.send(Report {
                            serial: serial.into(),
                            component,
                            health,
                            when: Instant::now(),
                        });
                        ctx.request_repaint();
                        outcome
                    },
                )
            })
            .collect();
        if jobs.enqueue(
            format!("Device Components · {}", action.name()),
            serials,
            steps,
            true,
        ) {
            self.notice = "Queued. Open Jobs for progress, retry, or cancellation.".into();
        }
    }
}
