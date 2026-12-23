use crate::{card, primary, MUTED, TEAL};
use eframe::egui::{self, Color32, ComboBox, ScrollArea, TextEdit, Ui};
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
    ui.label(key.replace('_', " "));
    let items = choices(tool, key, schema);
    if schema["type"] == "boolean" || !items.is_empty() {
        let options = if schema["type"] == "boolean" {
            vec!["true".into(), "false".into()]
        } else {
            items
        };
        ComboBox::from_id_salt((tool, key))
            .width(185.)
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
            ui.add(
                TextEdit::singleline(input)
                    .desired_width(225.)
                    .hint_text("Optional"),
            );
            if matches!(key, "path" | "other" | "module_dir") && ui.small_button("Browse").clicked()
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
    ui.end_row();
}

fn active(status: &Value) -> bool {
    matches!(status["status"].as_str(), Some("queued" | "running"))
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
        card().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("Selected build job");
                let old = self.job.clone();
                ui.add(
                    TextEdit::singleline(&mut self.job)
                        .hint_text("Job ID")
                        .desired_width(245.),
                );
                if old != self.job {
                    self.job_status = Value::Null;
                    self.last_poll = None;
                }
                if ui
                    .add_enabled(
                        !self.job.is_empty() && self.request.is_none(),
                        egui::Button::new("Status"),
                    )
                    .clicked()
                {
                    self.start(ui.ctx(), "job", json!({"job":self.job,"action":"status"}));
                }
                if ui
                    .add_enabled(
                        active(&self.job_status) && self.request.is_none(),
                        egui::Button::new("Cancel"),
                    )
                    .clicked()
                {
                    self.start(ui.ctx(), "job", json!({"job":self.job,"action":"cancel"}));
                }
                if ui
                    .add_enabled(
                        !self.job.is_empty() && self.request.is_none(),
                        egui::Button::new("View logs"),
                    )
                    .clicked()
                {
                    self.tool = 6;
                    self.read_logs(ui.ctx());
                }
            });
            if let Some(status) = self.job_status["status"].as_str() {
                ui.horizontal_wrapped(|ui| {
                    let color = if self.job_status["ok"] == false {
                        Color32::DARK_RED
                    } else {
                        TEAL
                    };
                    ui.colored_label(color, status.to_uppercase());
                    if let Some(seconds) = self.job_status["elapsed_s"].as_u64() {
                        ui.label(format!("{seconds}s"));
                    }
                    if let Some(task) = self.job_status["task"].as_str() {
                        ui.label(task);
                    }
                    if let Some(code) = self.job_status["exit_code"].as_i64() {
                        ui.label(format!("Exit {code}"));
                    }
                });
                if self.job_status["verification"].is_object() {
                    ui.label(format!(
                        "Artifact verification: {}",
                        if self.job_status["verification"]["ok"] == true {
                            "passed"
                        } else {
                            "not passed"
                        }
                    ));
                }
                ui.collapsing("Job details & verification", |ui| {
                    json_result(ui, &self.job_status)
                });
            } else if let Some(error) = self.job_status["error"].as_str() {
                ui.colored_label(Color32::DARK_RED, error);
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
        card().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Recent jobs");
                if ui.small_button("Refresh").clicked() {
                    self.last_poll = None;
                }
            });
            let mut selected = None;
            if let Some(jobs) = self.history["jobs"].as_array() {
                if jobs.is_empty() {
                    ui.label("No build jobs yet.");
                }
                for job in jobs {
                    let id = job["job"].as_str().unwrap_or_default();
                    let caption = format!(
                        "{}   •   {}   •   {}",
                        job["status"].as_str().unwrap_or("unknown"),
                        job["variant"].as_str().unwrap_or("—"),
                        job["cwd"].as_str().unwrap_or("")
                    );
                    if ui
                        .selectable_label(id == self.job, caption)
                        .on_hover_text(id)
                        .clicked()
                    {
                        selected = Some(id.to_owned());
                    }
                }
            } else {
                ui.label(
                    self.history["error"]
                        .as_str()
                        .unwrap_or("Loading job history…"),
                );
            }
            if let Some(job) = selected {
                self.select_job(job);
            }
        });
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for (index, (_, label)) in TOOLS.iter().enumerate() {
                if ui.selectable_value(&mut self.tool, index, *label).clicked() {
                    self.last_poll = None;
                }
            }
        });
        ui.separator();
        ScrollArea::vertical().id_salt("build-workspace").show(ui, |ui| {
            card().show(ui, |ui| {
                ui.strong("Android project");
                ui.horizontal(|ui| {
                    ui.add(TextEdit::singleline(&mut self.project).hint_text("Absolute project or Gradle root path").desired_width((ui.available_width() - 100.).max(150.)));
                    if ui.button("Browse").clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_folder() { self.project = path.to_string_lossy().into_owned(); }
                    }
                });
                ui.small("Choose trusted projects: build, checks, dependencies and deep inspection execute project code.");
            });
            self.job_card(ui);
            let (tool, label) = TOOLS[self.tool];
            if matches!(tool, "job" | "history") { self.recent_jobs(ui); }
            let schema = self.schemas.iter().find(|s| s["name"] == tool).unwrap().clone();
            let empty = Value::Null;
            let hints = self.results.get("inspect").filter(|r| r.args["project"].as_str().unwrap_or_default() == self.project).map(|r| &r.value).unwrap_or(&empty);
            let props = schema["inputSchema"]["properties"].as_object().unwrap();
            let input = self.fields.entry(tool.into()).or_default();
            let mut run = false;
            card().show(ui, |ui| {
                ui.strong(label);
                ui.colored_label(MUTED, schema["description"].as_str().unwrap_or_default());
                egui::Grid::new(("build-main", tool)).num_columns(2).spacing([18., 7.]).show(ui, |ui| {
                    for key in MAIN_FIELDS {
                        if let Some(prop) = props.get(*key) { field(ui, tool, key, prop, input.entry((*key).to_owned()).or_default(), hints); }
                    }
                });
                let advanced: Vec<_> = props.iter().filter(|(key, _)| !matches!(key.as_str(), "project" | "job") && !MAIN_FIELDS.contains(&key.as_str())).collect();
                if !advanced.is_empty() {
                    ui.collapsing("Advanced options", |ui| {
                        egui::Grid::new(("build-advanced", tool)).num_columns(2).spacing([18., 7.]).show(ui, |ui| {
                            for (key, prop) in advanced { field(ui, tool, key, prop, input.entry(key.clone()).or_default(), hints); }
                        });
                    });
                }
                if tool == "logs" { ui.checkbox(&mut self.live_logs, "Refresh logs every 5 seconds"); }
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(self.request.is_none(), |ui| {
                        run = primary(ui, if tool == "build" && input.get("plan").is_some_and(|s| s == "true") { "Preview build plan" } else { label }).clicked();
                    });
                    if ui.small_button("Reset options").clicked() { input.clear(); }
                    if self.request.is_some() { ui.spinner(); ui.label("Working…"); }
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
            if !self.notice.is_empty() { ui.colored_label(Color32::DARK_RED, &self.notice); }
            let mut page = None;
            if let Some(result) = self.results.get(tool) {
                card().show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("Result");
                        if result.value["ok"] == false { ui.colored_label(Color32::DARK_RED, "Not successful"); }
                        else if result.value["ok"] == true { ui.colored_label(TEAL, "Successful"); }
                        if ui.small_button("Copy JSON").clicked() { ui.ctx().copy_text(serde_json::to_string_pretty(&result.value).unwrap_or_default()); }
                    });
                    if tool == "logs" {
                        let offset = result.args["offset"].as_u64().unwrap_or(0);
                        let rows = if result.args["detail"] == "full" { &result.value["lines"] } else { &result.value["issues"] };
                        let count = rows.as_array().map_or(0, |rows| rows.len() as u64);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(format!("Offset {offset} • {count} entries"));
                            if ui.add_enabled(offset > 0 && self.request.is_none(), egui::Button::new("Previous page")).clicked() { page = Some(offset.saturating_sub(result.args["limit"].as_u64().unwrap_or(if result.args["detail"] == "full" {80} else {5}))); }
                            if ui.add_enabled(count > 0 && result.value["truncated"] == true && self.request.is_none(), egui::Button::new("Next page")).clicked() { page = Some(offset + count); }
                            if result.value["truncated"] == true { ui.colored_label(MUTED, "More data available"); }
                        });
                        if result.value["errors"].is_number() {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(Color32::DARK_RED, format!("{} errors", result.value["errors"]));
                                ui.colored_label(MUTED, format!("{} warnings", result.value["warnings"]));
                            });
                        }
                        if let Some(issues) = result.value["issues"].as_array() {
                            for issue in issues {
                                ui.separator();
                                ui.horizontal_wrapped(|ui| {
                                    let color = if issue["severity"] == "error" { Color32::DARK_RED } else { MUTED };
                                    ui.colored_label(color, format!("{} ×{} • line {}", issue["severity"].as_str().unwrap_or("issue"), issue["count"], issue["log_line"]));
                                    ui.label(issue["task"].as_str().unwrap_or_default());
                                });
                                ui.label(issue["message"].as_str().unwrap_or_default());
                                if let Some(hint) = issue["hint"].as_str() { ui.colored_label(MUTED, hint); }
                            }
                        }
                        if let Some(lines) = result.value["lines"].as_array() {
                            for line in lines { ui.monospace(format!("{:>6}  {}", line[0].as_u64().unwrap_or(0), line[1].as_str().unwrap_or_default())); }
                        }
                    }
                    ui.collapsing("Submitted arguments", |ui| json_result(ui, &result.args));
                    if tool == "logs" && (result.value["lines"].is_array() || result.value["issues"].is_array()) {
                        ui.collapsing("Full response", |ui| json_result(ui, &result.value));
                    } else { json_result(ui, &result.value); }
                });
            }
            if let Some(offset) = page {
                self.fields.entry("logs".into()).or_default().insert("offset".into(), offset.to_string());
                self.read_logs(ui.ctx());
            }
        });
    }
}

fn json_result(ui: &mut Ui, reply: &Value) {
    let content = serde_json::to_string_pretty(reply).unwrap_or_default();
    ui.add(
        TextEdit::multiline(&mut content.as_str())
            .font(egui::TextStyle::Monospace)
            .desired_width(f32::INFINITY)
            .desired_rows(1),
    );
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
