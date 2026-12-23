use crate::theme::{self, icon, pal, Tone};
use eframe::egui::{
    self, vec2, Align, ComboBox, Label, Layout, RichText, ScrollArea, Sense, Stroke, StrokeKind,
    Ui, UiBuilder, WidgetInfo, WidgetType,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const TOOLS: [(&str, &str); 9] = [
    ("inspect", "Inspect"),
    ("doctor", "Doctor"),
    ("build", "Build"),
    ("check", "Checks"),
    ("dependencies", "Dependencies"),
    ("job", "Jobs"),
    ("logs", "Logs"),
    ("history", "History"),
    ("artifact", "Artifacts"),
];
// Same order as TOOLS.
const TOOL_ICONS: [&str; 9] = [
    icon::MAGNIFYING_GLASS,
    icon::STETHOSCOPE,
    icon::HAMMER,
    icon::CHECKS,
    icon::PACKAGE,
    icon::QUEUE,
    icon::SCROLL,
    icon::CLOCK_COUNTER_CLOCKWISE,
    icon::ARCHIVE,
];
const MAIN_FIELDS: &[&str] = &[
    "action",
    "module",
    "profile",
    "variant",
    "flavor",
    "format",
    "abi",
    "check",
    "configuration",
    "dependency",
    "path",
    "other",
    "detail",
    "since",
    "task",
    "offset",
    "limit",
    "deep",
    "offline",
    "plan",
];

type Fields = BTreeMap<String, String>;
struct Response {
    tool: String,
    args: Value,
    value: Value,
}
struct Poll {
    job: String,
    status: Option<Value>,
    history: Option<Value>,
}

pub struct BuildUi {
    tool: usize,
    schemas: Vec<Value>,
    project: String,
    job: String,
    fields: BTreeMap<String, Fields>,
    results: BTreeMap<String, Response>,
    request: Option<Receiver<Response>>,
    poll: Option<Receiver<Poll>>,
    last_poll: Option<Instant>,
    live_logs: bool,
    last_log_poll: Option<Instant>,
    job_status: Value,
    history: Value,
    notice: String,
}

impl Default for BuildUi {
    fn default() -> Self {
        Self {
            tool: 2,
            schemas: android_tools::tools(),
            project: String::new(),
            job: String::new(),
            fields: BTreeMap::new(),
            results: BTreeMap::new(),
            request: None,
            poll: None,
            last_poll: None,
            live_logs: false,
            last_log_poll: None,
            job_status: Value::Null,
            history: Value::Null,
            notice: String::new(),
        }
    }
}

fn value(tool: &str, args: Value) -> Value {
    android_tools::run(tool, args)
        .unwrap_or_else(|e| json!({"ok":false,"error":android_tools::diagnostics::redact(&e)}))
}

fn arguments(schema: &Value, fields: &Fields, project: &str, job: &str) -> Result<Value, String> {
    let mut args = json!({});
    for (key, prop) in schema["inputSchema"]["properties"].as_object().unwrap() {
        let text = match key.as_str() {
            "project" => project,
            "job" => job,
            _ => fields.get(key).map(String::as_str).unwrap_or_default(),
        };
        if text.is_empty() {
            continue;
        }
        args[key] = match prop["type"].as_str() {
            Some("integer") => json!(text
                .parse::<u32>()
                .map_err(|_| format!("{key} must be a nonnegative integer"))?),
            Some("boolean") => json!(text == "true"),
            _ => json!(text),
        };
    }
    if matches!(
        schema["name"].as_str(),
        Some("build" | "check" | "dependencies")
    ) && args["background"].is_null()
    {
        args["background"] = json!(true);
    }
    Ok(args)
}

fn choices(tool: &str, key: &str, schema: &Value) -> Vec<String> {
    if let Some(items) = schema["enum"].as_array() {
        return items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
    }
    let items: &[&str] = match (tool, key) {
        ("job", "action") => &["status", "wait", "cancel", "list"],
        ("history", "action") => &["list", "compare"],
        ("artifact", "action") => &["inspect", "verify", "release", "diff", "list"],
        (_, "format") => &["apk", "aab"],
        (_, "abi") => &["arm64-v8a", "armeabi-v7a", "x86_64", "x86", "riscv64"],
        ("logs", "detail") => &["summary", "normal", "full"],
        ("artifact", "detail") => &["summary", "full"],
        _ => &[],
    };
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn field(ui: &mut Ui, tool: &str, key: &str, schema: &Value, input: &mut String, hints: &Value) {
    theme::meta(ui, "", &human(key));
    let items = choices(tool, key, schema);
    if schema["type"] == "boolean" || !items.is_empty() {
        let options = if schema["type"] == "boolean" {
            vec!["true".into(), "false".into()]
        } else {
            items
        };
        ComboBox::from_id_salt((tool, key))
            .width(210.)
            .selected_text(if input.is_empty() {
                if key == "background" {
                    "Default (true)"
                } else {
                    "Default"
                }
            } else {
                input.as_str()
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(input, String::new(), "Default");
                for option in options {
                    ui.selectable_value(input, option.clone(), option);
                }
            });
    } else {
        ui.horizontal(|ui| {
            ui.add(theme::input(input, "Optional", 190.));
            if matches!(key, "path" | "other" | "module_dir")
                && theme::button(ui, icon::FOLDER_OPEN, "Browse").clicked()
            {
                let dialog = rfd::FileDialog::new();
                let path = if key == "module_dir" {
                    dialog.pick_folder()
                } else {
                    dialog
                        .add_filter("Android package", &["apk", "aab"])
                        .pick_file()
                };
                if let Some(path) = path {
                    *input = path.to_string_lossy().into_owned();
                }
            }
            let hint_key = match key {
                "module" => "modules",
                "variant" => "variants",
                "flavor" => "flavors",
                "profile" => "profiles",
                _ => "",
            };
            if let Some(items) = hints[hint_key].as_array().filter(|a| !a.is_empty()) {
                ComboBox::from_id_salt(("suggestions", tool, key))
                    .selected_text("Detected")
                    .show_ui(ui, |ui| {
                        for item in items.iter().filter_map(Value::as_str) {
                            ui.selectable_value(input, item.to_owned(), item);
                        }
                    });
            }
        });
    }
}

/// Labelled fields, two per row where they fit.
fn form<'a>(
    ui: &mut Ui,
    id: &str,
    tool: &str,
    items: impl Iterator<Item = (&'a str, &'a Value)>,
    input: &mut Fields,
    hints: &Value,
) {
    let pairs = if ui.available_width() > 700. { 2 } else { 1 };
    egui::Grid::new((id, tool, pairs))
        .num_columns(2 * pairs)
        .spacing([18., 8.])
        .show(ui, |ui| {
            for (i, (key, prop)) in items.enumerate() {
                field(ui, tool, key, prop, input.entry(key.to_owned()).or_default(), hints);
                if (i + 1) % pairs == 0 {
                    ui.end_row();
                }
            }
        });
}

fn active(status: &Value) -> bool {
    matches!(status["status"].as_str(), Some("queued" | "running"))
}

fn human(key: &str) -> String {
    if key == "abi" {
        return "ABI".into();
    }
    let text = key.replace('_', " ");
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn status_tone(status: &str, ok: &Value) -> Tone {
    match status {
        "queued" | "cancelled" => Tone::Neutral,
        _ if *ok == false => Tone::Bad,
        "failed" | "verification_failed" | "timeout" | "idle_timeout" => Tone::Bad,
        "running" | "verifying" | "succeeded" => Tone::Good,
        _ => Tone::Neutral,
    }
}

/// One clickable history entry, as wide as its parent.
fn job_row(ui: &mut Ui, job: &Value, selected: bool) -> egui::Response {
    let p = pal(ui);
    let id = job["job"].as_str().unwrap_or_default();
    let status = job["status"].as_str().unwrap_or("unknown");
    let variant = job["variant"].as_str().unwrap_or("—");
    let cwd = job["cwd"].as_str().unwrap_or("");
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::SelectableLabel,
            true,
            selected,
            format!("{status} {variant} {cwd}"),
        )
    });
    let fill = if response.hovered() {
        p.hover
    } else if selected {
        p.raised
    } else {
        p.surface
    };
    let edge = if selected || response.has_focus() {
        p.accent
    } else {
        p.border
    };
    ui.painter().rect(
        rect,
        theme::RADIUS,
        fill,
        Stroke::new(1_f32, edge),
        StrokeKind::Inside,
    );
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(8., 0.)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    // Selectable labels would take the click away from the row.
    row.style_mut().interaction.selectable_labels = false;
    theme::pill(&mut row, status_tone(status, &job["ok"]), &human(status));
    row.label(theme::strong(variant, 13.));
    row.add(
        Label::new(RichText::new(cwd).small().color(p.muted))
            .truncate()
    );
    response.on_hover_text(format!("{cwd}\nJob {id}"))
}

impl BuildUi {
    fn start(&mut self, ctx: &egui::Context, tool: &str, args: Value) {
        if self.request.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.request = Some(rx);
        let ctx = ctx.clone();
        let tool = tool.to_owned();
        self.notice.clear();
        std::thread::spawn(move || {
            let result = value(&tool, args.clone());
            let _ = tx.send(Response {
                tool,
                args,
                value: result,
            });
            ctx.request_repaint();
        });
    }

    fn select_job(&mut self, job: String) {
        if job != self.job {
            self.job = job;
            self.job_status = Value::Null;
            self.last_poll = None;
        }
    }

    pub fn sync(&mut self, ctx: &egui::Context, visible: bool) {
        if let Some(rx) = &self.request {
            match rx.try_recv() {
                Ok(response) => {
                    self.request = None;
                    if response.value["status"].is_string() {
                        if let Some(job) = response.value["job"].as_str() {
                            self.select_job(job.to_owned());
                            self.job_status = response.value.clone();
                        }
                    }
                    self.results.insert(response.tool.clone(), response);
                    self.last_poll = None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.notice = "Build request ended without a response.".into();
                    self.request = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.poll {
            match rx.try_recv() {
                Ok(poll) => {
                    self.poll = None;
                    if poll.job == self.job {
                        if let Some(status) = poll.status {
                            self.job_status = status;
                        }
                    }
                    if let Some(history) = poll.history {
                        self.history = history;
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.poll = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if visible {
            ctx.request_repaint_after(Duration::from_secs(2));
            if self.poll.is_none()
                && self
                    .last_poll
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
            {
                self.last_poll = Some(Instant::now());
                let job = self.job.clone();
                let (tx, rx) = mpsc::channel();
                self.poll = Some(rx);
                let ctx = ctx.clone();
                let read_history =
                    matches!(TOOLS[self.tool].0, "job" | "history") || self.history.is_null();
                std::thread::spawn(move || {
                    let status = (!job.is_empty())
                        .then(|| value("job", json!({"job":job,"action":"status"})));
                    let history = read_history.then(|| value("history", json!({"limit":20})));
                    let _ = tx.send(Poll {
                        job,
                        status,
                        history,
                    });
                    ctx.request_repaint();
                });
            }
            if self.tool == 6
                && self.live_logs
                && !self.job.is_empty()
                && self.request.is_none()
                && self
                    .last_log_poll
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
            {
                self.last_log_poll = Some(Instant::now());
                self.read_logs(ctx);
            }
        }
    }

    fn job_card(&mut self, ui: &mut Ui) {
        theme::panel(ui, |ui| {
            theme::section(ui, icon::BRIEFCASE, "Selected build job", "");
            let old = self.job.clone();
            let width = (ui.available_width() - 20.).min(360.);
            ui.add(theme::input(&mut self.job, "Job ID", width));
            if old != self.job {
                self.job_status = Value::Null;
                self.last_poll = None;
            }
            ui.horizontal(|ui| {
                let ready = !self.job.is_empty() && self.request.is_none();
                if ui
                    .add_enabled_ui(ready, |ui| theme::button(ui, icon::INFO, "Status"))
                    .inner
                    .clicked()
                {
                    self.start(ui.ctx(), "job", json!({"job":self.job,"action":"status"}));
                }
                let cancellable = active(&self.job_status) && self.request.is_none();
                if ui
                    .add_enabled_ui(cancellable, |ui| theme::danger(ui, icon::PROHIBIT, "Cancel"))
                    .inner
                    .clicked()
                {
                    self.start(ui.ctx(), "job", json!({"job":self.job,"action":"cancel"}));
                }
                let ready = !self.job.is_empty() && self.request.is_none();
                if ui
                    .add_enabled_ui(ready, |ui| theme::button(ui, icon::SCROLL, "View logs"))
                    .inner
                    .clicked()
                {
                    self.tool = 6;
                    self.read_logs(ui.ctx());
                }
            });
            if let Some(status) = self.job_status["status"].as_str() {
                ui.horizontal_wrapped(|ui| {
                    theme::pill(
                        ui,
                        status_tone(status, &self.job_status["ok"]),
                        &human(status),
                    );
                    if let Some(seconds) = self.job_status["elapsed_s"].as_u64() {
                        theme::meta(ui, icon::TIMER, &format!("{seconds}s"));
                    }
                    if let Some(task) = self.job_status["task"].as_str() {
                        theme::meta(ui, icon::TERMINAL_WINDOW, task);
                    }
                    if let Some(code) = self.job_status["exit_code"].as_i64() {
                        theme::meta(ui, icon::SIGN_OUT, &format!("Exit {code}"));
                    }
                });
                if self.job_status["verification"].is_object() {
                    let passed = self.job_status["verification"]["ok"] == true;
                    theme::pill(
                        ui,
                        if passed { Tone::Good } else { Tone::Bad },
                        if passed {
                            "Artifact verification: passed"
                        } else {
                            "Artifact verification: not passed"
                        },
                    );
                }
                ui.collapsing("Job details & verification", |ui| {
                    json_result(ui, "job-details", &self.job_status)
                });
            } else if let Some(error) = self.job_status["error"].as_str() {
                theme::banner(ui, Tone::Bad, error);
            }
        });
    }

    fn read_logs(&mut self, ctx: &egui::Context) {
        let schema = self.schemas.iter().find(|s| s["name"] == "logs").unwrap();
        match arguments(
            schema,
            self.fields.entry("logs".into()).or_default(),
            &self.project,
            &self.job,
        ) {
            Ok(args) => self.start(ctx, "logs", args),
            Err(e) => self.notice = e,
        }
    }

    fn recent_jobs(&mut self, ui: &mut Ui) {
        theme::panel(ui, |ui| {
            ui.horizontal(|ui| {
                let accent = pal(ui).accent;
                ui.label(
                    RichText::new(icon::CLOCK_COUNTER_CLOCKWISE)
                        .size(18.)
                        .color(accent),
                );
                ui.label(RichText::new("Recent jobs").heading());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::button(ui, icon::ARROWS_CLOCKWISE, "Refresh").clicked() {
                        self.last_poll = None;
                    }
                });
            });
            let mut selected = None;
            if let Some(jobs) = self.history["jobs"].as_array() {
                if jobs.is_empty() {
                    theme::empty(
                        ui,
                        icon::QUEUE,
                        "No build jobs yet",
                        "Started build jobs appear here.",
                    );
                }
                for job in jobs {
                    let id = job["job"].as_str().unwrap_or_default();
                    if job_row(ui, job, id == self.job).clicked() {
                        selected = Some(id.to_owned());
                    }
                }
            } else if let Some(error) = self.history["error"].as_str() {
                theme::banner(ui, Tone::Bad, error);
            } else {
                theme::muted(ui, "Loading job history…");
            }
            if let Some(job) = selected {
                self.select_job(job);
            }
        });
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let tabs: [(usize, &str, &str); 9] =
            std::array::from_fn(|i| (i, TOOL_ICONS[i], TOOLS[i].1));
        if theme::segmented(ui, &mut self.tool, &tabs) {
            self.last_poll = None;
        }
        ui.add_space(4.);
        ScrollArea::vertical().id_salt("build-workspace").show(ui, |ui| {
            theme::panel(ui, |ui| {
                theme::section(ui, icon::FOLDER, "Android project", "");
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 130.).max(150.);
                    ui.add(theme::input(&mut self.project, "Absolute project or Gradle root path", width));
                    if theme::button(ui, icon::FOLDER_OPEN, "Browse").clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_folder() { self.project = path.to_string_lossy().into_owned(); }
                    }
                });
                theme::muted(ui, "Choose trusted projects: build, checks, dependencies and deep inspection execute project code.");
            });
            self.job_card(ui);
            let (tool, label) = TOOLS[self.tool];
            let glyph = TOOL_ICONS[self.tool];
            if matches!(tool, "job" | "history") { self.recent_jobs(ui); }
            let schema = self.schemas.iter().find(|s| s["name"] == tool).unwrap().clone();
            let empty = Value::Null;
            let hints = self.results.get("inspect").filter(|r| r.args["project"].as_str().unwrap_or_default() == self.project).map(|r| &r.value).unwrap_or(&empty);
            let props = schema["inputSchema"]["properties"].as_object().unwrap();
            let input = self.fields.entry(tool.into()).or_default();
            let mut run = false;
            theme::panel(ui, |ui| {
                theme::section(ui, glyph, label, schema["description"].as_str().unwrap_or_default());
                let main = MAIN_FIELDS.iter().filter_map(|key| Some((*key, props.get(*key)?)));
                form(ui, "build-main", tool, main, input, hints);
                let advanced: Vec<_> = props.iter().filter(|(key, _)| !matches!(key.as_str(), "project" | "job") && !MAIN_FIELDS.contains(&key.as_str())).collect();
                if !advanced.is_empty() {
                    ui.collapsing("Advanced options", |ui| {
                        let advanced = advanced.into_iter().map(|(key, prop)| (key.as_str(), prop));
                        form(ui, "build-advanced", tool, advanced, input, hints);
                    });
                }
                if tool == "logs" { theme::toggle(ui, &mut self.live_logs, "Refresh logs every 5 seconds", ""); }
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(self.request.is_none(), |ui| {
                        let preview = tool == "build" && input.get("plan").is_some_and(|s| s == "true");
                        let (glyph, text) = if preview { (icon::EYE, "Preview build plan") } else { (icon::PLAY, label) };
                        run = theme::primary(ui, glyph, text).clicked();
                    });
                    if theme::button(ui, icon::ARROW_COUNTER_CLOCKWISE, "Reset options").clicked() { input.clear(); }
                    if self.request.is_some() { ui.spinner(); theme::muted(ui, "Working…"); }
                });
            });
            if run {
                if props.contains_key("project") && self.project.trim().is_empty() && matches!(tool, "inspect" | "doctor" | "build" | "check" | "dependencies") {
                    self.notice = "Choose a project directory first.".into();
                } else {
                    match arguments(&schema, input, &self.project, &self.job) {
                        Ok(args) => self.start(ui.ctx(), tool, args),
                        Err(e) => self.notice = e,
                    }
                }
            }
            if !self.notice.is_empty() { theme::banner(ui, Tone::Bad, &self.notice); }
            let mut page = None;
            if let Some(result) = self.results.get(tool) {
                theme::panel(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Result").heading());
                        if result.value["ok"] == false { theme::pill(ui, Tone::Bad, "Not successful"); }
                        else if result.value["ok"] == true { theme::pill(ui, Tone::Good, "Successful"); }
                        if theme::button(ui, icon::COPY, "Copy JSON").clicked() { ui.ctx().copy_text(serde_json::to_string_pretty(&result.value).unwrap_or_default()); }
                    });
                    if tool == "logs" {
                        page = log_result(ui, result, self.request.is_none());
                    }
                    ui.collapsing("Submitted arguments", |ui| json_result(ui, "arguments", &result.args));
                    if tool == "logs" && (result.value["lines"].is_array() || result.value["issues"].is_array()) {
                        ui.collapsing("Full response", |ui| json_result(ui, "full-response", &result.value));
                    } else { json_result(ui, "result", &result.value); }
                });
            }
            if let Some(offset) = page {
                self.fields.entry("logs".into()).or_default().insert("offset".into(), offset.to_string());
                self.read_logs(ui.ctx());
            }
        });
    }
}

/// Pager, counts, issues and raw lines. Returns the offset of a requested page.
fn log_result(ui: &mut Ui, result: &Response, idle: bool) -> Option<u64> {
    let mut page = None;
    let offset = result.args["offset"].as_u64().unwrap_or(0);
    let full = result.args["detail"] == "full";
    let rows = if full {
        &result.value["lines"]
    } else {
        &result.value["issues"]
    };
    let count = rows.as_array().map_or(0, |rows| rows.len() as u64);
    ui.horizontal(|ui| {
        theme::meta(ui, "", &format!("Offset {offset} • {count} entries"));
        let previous = ui
            .add_enabled_ui(offset > 0 && idle, |ui| {
                theme::button(ui, icon::CARET_LEFT, "Previous page")
            })
            .inner;
        if previous.clicked() {
            let limit = result.args["limit"]
                .as_u64()
                .unwrap_or(if full { 80 } else { 5 });
            page = Some(offset.saturating_sub(limit));
        }
        let more = count > 0 && result.value["truncated"] == true && idle;
        let next = ui
            .add_enabled_ui(more, |ui| {
                theme::button(ui, "", &format!("Next page  {}", icon::CARET_RIGHT))
            })
            .inner;
        if next.clicked() {
            page = Some(offset + count);
        }
    });
    if result.value["truncated"] == true {
        theme::muted(ui, "More data available");
    }
    if result.value["errors"].is_number() {
        ui.horizontal_wrapped(|ui| {
            let tone = |n: &Value, tone| if *n == 0 { Tone::Neutral } else { tone };
            let errors = &result.value["errors"];
            let warnings = &result.value["warnings"];
            theme::pill(ui, tone(errors, Tone::Bad), &format!("{errors} errors"));
            theme::pill(
                ui,
                tone(warnings, Tone::Warn),
                &format!("{warnings} warnings"),
            );
        });
    }
    if let Some(issues) = result.value["issues"].as_array() {
        for issue in issues {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                let severity = issue["severity"].as_str().unwrap_or("issue");
                let tone = match severity {
                    "error" => Tone::Bad,
                    "warning" => Tone::Warn,
                    _ => Tone::Neutral,
                };
                theme::pill(ui, tone, &human(severity));
                theme::meta(
                    ui,
                    "",
                    &format!("×{} • line {}", issue["count"], issue["log_line"]),
                );
                if let Some(task) = issue["task"].as_str() {
                    theme::meta(ui, icon::TERMINAL_WINDOW, task);
                }
            });
            ui.label(issue["message"].as_str().unwrap_or_default());
            if let Some(hint) = issue["hint"].as_str() {
                theme::muted(ui, hint);
            }
        }
    }
    if let Some(lines) = result.value["lines"].as_array() {
        let text: Vec<String> = lines
            .iter()
            .map(|line| {
                format!(
                    "{:>6}  {}",
                    line[0].as_u64().unwrap_or(0),
                    line[1].as_str().unwrap_or_default()
                )
            })
            .collect();
        theme::console(ui, "log-lines", &text.join("\n"), 420.);
    }
    page
}

fn json_result(ui: &mut Ui, id: &str, reply: &Value) {
    let content = serde_json::to_string_pretty(reply).unwrap_or_default();
    theme::console(ui, id, &content, 420.);
}

#[cfg(debug_assertions)]
impl BuildUi {
    /// Sample jobs for the demo pictures.
    pub fn demo(&mut self) {
        let job = |id: &str, status: &str, variant: &str, ok: Value| json!({"job":id,"status":status,"variant":variant,"ok":ok,"cwd":"C:\\work\\shop-android"});
        self.history = json!({"jobs":[
            job("b3", "running", "debug", Value::Null),
            job("b2", "succeeded", "release", json!(true)),
            job("b1", "failed", "release", json!(false)),
        ]});
        self.tool = 5;
        self.job = "b3".into();
        self.job_status = json!({"job":"b3","status":"running","elapsed_s":42,"task":":app:compileDebugKotlin"});
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn build_form_preserves_types_and_omits_default_options() {
        let schema = android_tools::tools()
            .into_iter()
            .find(|s| s["name"] == "build")
            .unwrap();
        let fields = Fields::from([
            ("timeout_s".into(), "10".into()),
            ("offline".into(), "false".into()),
            ("module".into(), ":app".into()),
        ]);
        let args = arguments(&schema, &fields, "C:/work", "unused").unwrap();
        assert_eq!(
            args,
            json!({"project":"C:/work","module":":app","timeout_s":10,"offline":false,"background":true})
        );
        assert_eq!(TOOLS.len(), android_tools::tools().len());
        for (tool, _) in TOOLS {
            assert!(android_tools::tools()
                .iter()
                .any(|schema| schema["name"] == tool));
        }
    }
}
