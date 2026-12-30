use crate::{
    bridge,
    control::{self, Input, Phase},
    inspector::{self, Selector, SelectorKind},
    state, theme,
};
use eframe::egui::{ComboBox, DragValue, Ui};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_STEPS: usize = 512;
const MAX_FILE: u64 = 16 * 1024 * 1024;
const MAX_WAIT: u64 = 120_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Step {
    Tap {
        x: f32,
        y: f32,
    },
    Swipe {
        from: [f32; 2],
        to: [f32; 2],
        duration_ms: u64,
    },
    Scroll {
        point: [f32; 2],
        delta: [f32; 2],
    },
    Text {
        text: String,
        #[serde(default)]
        type_text: bool,
    },
    Key {
        code: u16,
        #[serde(default)]
        meta: u32,
    },
    Delay {
        duration_ms: u64,
    },
    Wait {
        selector: Selector,
        timeout_ms: u64,
    },
    ElementTap {
        selector: Selector,
        timeout_ms: u64,
    },
    Screenshot,
    Launch {
        package: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Script {
    version: u16,
    stop_on_error: bool,
    steps: Vec<Step>,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            version: 1,
            stop_on_error: true,
            steps: Vec::new(),
        }
    }
}

fn point_ok(point: [f32; 2]) -> bool {
    point.into_iter().all(|v| (0.0..=1.0).contains(&v))
}

impl Script {
    fn validate(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err(format!("Unsupported macro version {}", self.version));
        }
        if !(1..=MAX_STEPS).contains(&self.steps.len()) {
            return Err(format!("A macro needs 1–{MAX_STEPS} steps"));
        }
        for (i, step) in self.steps.iter().enumerate() {
            let valid = match step {
                Step::Tap { x, y } => point_ok([*x, *y]),
                Step::Swipe {
                    from,
                    to,
                    duration_ms,
                } => point_ok(*from) && point_ok(*to) && (1..=10_000).contains(duration_ms),
                Step::Scroll { point, delta } => {
                    point_ok(*point) && delta.iter().all(|v| v.is_finite() && v.abs() <= 10_000.0)
                }
                Step::Text { text, .. } => {
                    !text.is_empty() && !text.contains('\0') && text.len() <= 10_000
                }
                Step::Key { .. } | Step::Screenshot => true,
                Step::Delay { duration_ms } => (1..=MAX_WAIT).contains(duration_ms),
                Step::Wait {
                    selector,
                    timeout_ms,
                }
                | Step::ElementTap {
                    selector,
                    timeout_ms,
                } => {
                    !selector.value.trim().is_empty()
                        && selector.value.len() <= 1024
                        && selector.package.len() <= 255
                        && (1..=MAX_WAIT).contains(timeout_ms)
                }
                Step::Launch { package } => {
                    package.len() <= 255
                        && package.starts_with(|c: char| c.is_ascii_alphabetic())
                        && package
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._".contains(&b))
                }
            };
            if !valid {
                return Err(format!("Invalid step {} ({})", i + 1, step.label()));
            }
        }
        Ok(())
    }
}

fn folder() -> PathBuf {
    state::root().join("macros")
}

fn named_path(name: &str) -> Result<PathBuf, String> {
    if !(1..=64).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err("Use 1–64 letters, digits, hyphens or underscores for the name".into());
    }
    Ok(folder().join(format!("macro-{name}.json")))
}

pub fn names() -> Result<Vec<String>, String> {
    let entries = match fs::read_dir(folder()) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_file() {
            continue;
        }
        let filename = entry.file_name();
        if let Some(name) = filename
            .to_str()
            .and_then(|s| s.strip_prefix("macro-"))
            .and_then(|s| s.strip_suffix(".json"))
            .filter(|name| named_path(name).is_ok())
        {
            names.push(name.to_owned());
        }
    }
    names.sort_unstable();
    Ok(names)
}

fn load(path: &Path) -> Result<Script, String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("Macro file exceeds 16 MiB".into());
    }
    let script: Script = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    script.validate()?;
    Ok(script)
}

fn save(path: &Path, script: &Script) -> Result<(), String> {
    script.validate()?;
    let bytes = serde_json::to_vec_pretty(script).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("Macro file exceeds 16 MiB".into());
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), stamp));
    let mut file = fs::File::create_new(&tmp).map_err(|e| e.to_string())?;
    let result = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| e.to_string())
}

fn cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Cancelled".into())
    } else {
        Ok(())
    }
}

fn wait_until(deadline: Instant, cancel: &AtomicBool) -> Result<(), String> {
    loop {
        cancelled(cancel)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        thread::sleep(remaining.min(Duration::from_millis(40)));
    }
}

// A device hierarchy dump may itself block. Isolate the read so neither the configured
// wait nor Cancel is held hostage by an unhealthy device. No worker here sends input.
fn inspect<T: Send + 'static>(
    serial: &str,
    deadline: Instant,
    cancel: &AtomicBool,
    timeout: &str,
    work: impl FnOnce(String, Arc<AtomicBool>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    static ACTIVE: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let active = ACTIVE.get_or_init(Default::default);
    let serial = serial.to_owned();
    loop {
        cancelled(cancel)?;
        if Instant::now() >= deadline {
            return Err(timeout.into());
        }
        if active.lock().unwrap().insert(serial.clone()) {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    struct Inspection(String);
    impl Drop for Inspection {
        fn drop(&mut self) {
            ACTIVE.get().unwrap().lock().unwrap().remove(&self.0);
        }
    }
    let lease = Inspection(serial.clone());
    let (tx, rx) = mpsc::sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    thread::spawn(move || {
        let result = work(serial, worker_stop);
        drop(lease);
        let _ = tx.send(result);
    });
    let result = loop {
        if let Err(e) = cancelled(cancel) {
            break Err(e);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break Err(timeout.into());
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(40))) {
            Ok(value) if Instant::now() < deadline => break value,
            Ok(_) => break Err(timeout.into()),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break Err("Inspector worker stopped".into())
            }
        }
    };
    stop.store(true, Ordering::Relaxed);
    cancelled(cancel)?;
    result
}

fn wait_selector(
    serial: &str,
    selector: &Selector,
    deadline: Instant,
    cancel: &AtomicBool,
    for_tap: bool,
) -> Result<[f32; 2], String> {
    let timeout = format!(
        "Timed out waiting for {} {:?}",
        selector.kind.attribute(),
        selector.value
    );
    let selector = selector.clone();
    inspect(serial, deadline, cancel, &timeout, move |serial, stop| {
        loop {
            cancelled(&stop)?;
            if let Some(point) = inspector::locate_selector(&serial, &selector)? {
                cancelled(&stop)?;
                return if for_tap {
                    inspector::normalize_point(&serial, point)
                } else {
                    Ok([0.0; 2])
                };
            }
            wait_until(Instant::now() + Duration::from_millis(160), &stop)?;
        }
    })
}

fn replay_input<'a>(
    session: &mut Option<control::InputSession<'a>>,
    serial: &'a str,
    cancel: &'a AtomicBool,
    inputs: impl IntoIterator<Item = Input>,
) -> Result<(), String> {
    let connection = match session {
        Some(connection) => connection,
        slot @ None => slot.insert(control::InputSession::open(serial, cancel)?),
    };
    for input in inputs {
        connection.send(input)?;
    }
    Ok(())
}

fn drive_step<'a>(
    session: &mut Option<control::InputSession<'a>>,
    serial: &'a str,
    step: &Step,
    cancel: &'a AtomicBool,
) -> Result<Option<String>, String> {
    cancelled(cancel)?;
    bridge::check(serial)?;
    let input = match step {
        Step::Tap { x, y } => Input::Tap { point: [*x, *y] },
        Step::Swipe {
            from,
            to,
            duration_ms,
        } => Input::Swipe {
            from: *from,
            to: *to,
            duration_ms: *duration_ms,
        },
        Step::Scroll { point, delta } => Input::Scroll {
            point: *point,
            delta: *delta,
        },
        Step::Key { code, meta } => {
            let input = |pressed| Input::Key {
                code: *code,
                pressed,
                repeat: 0,
                meta: *meta,
            };
            replay_input(session, serial, cancel, [input(true), input(false)])?;
            return Ok(None);
        }
        Step::Text { text, type_text } => {
            if *type_text {
                Input::TypeText(text.clone())
            } else {
                Input::Text(text.clone())
            }
        }
        Step::Delay { duration_ms } => {
            wait_until(Instant::now() + Duration::from_millis(*duration_ms), cancel)?;
            return Ok(None);
        }
        Step::Wait {
            selector,
            timeout_ms,
        }
        | Step::ElementTap {
            selector,
            timeout_ms,
        } => {
            let for_tap = matches!(step, Step::ElementTap { .. });
            let point = wait_selector(
                serial,
                selector,
                Instant::now() + Duration::from_millis(*timeout_ms),
                cancel,
                for_tap,
            )?;
            if for_tap {
                replay_input(session, serial, cancel, [Input::Tap { point }])?;
            }
            return Ok(None);
        }
        Step::Screenshot => {
            let shot = bridge::step(serial, "screenshot", &json!({"mode":"original"}))?;
            return Ok(shot["path"].as_str().map(str::to_owned));
        }
        Step::Launch { package } => {
            fs::create_dir_all(state::dir(serial)).map_err(|e| e.to_string())?;
            bridge::step(serial, "app", &json!({"action":"launch","package":package}))?;
            return Ok(None);
        }
    };
    replay_input(session, serial, cancel, [input])?;
    Ok(None)
}

fn run_script(
    script: &Script,
    serial: &str,
    cancel: &AtomicBool,
    mut progress: impl FnMut(String),
) -> Result<(), String> {
    let mut errors = Vec::new();
    let mut session = None;
    for (i, step) in script.steps.iter().enumerate() {
        cancelled(cancel)?;
        progress(format!(
            "Step {}/{} · {}",
            i + 1,
            script.steps.len(),
            step.label()
        ));
        match drive_step(&mut session, serial, step, cancel) {
            Ok(Some(path)) => progress(format!("Screenshot: {path}")),
            Ok(None) => (),
            Err(e) => {
                session = None;
                cancelled(cancel)?;
                errors.push(format!("Step {}: {e}", i + 1));
                if script.stop_on_error {
                    break;
                }
            }
        }
    }
    cancelled(cancel)?;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

pub fn run_named(name: &str, serial: &str, cancel: &AtomicBool) -> Result<(), String> {
    let script = load(&named_path(name)?)?;
    run_script(&script, serial, cancel, |_| {})
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mismatch {
    Skip,
    Fallback,
    Abort,
}

impl Mismatch {
    fn label(self) -> &'static str {
        match self {
            Self::Skip => "Skip mismatched devices",
            Self::Fallback => "Use normalized tap",
            Self::Abort => "Abort the whole tap",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SmartSettings {
    pub enabled: bool,
    pub timeout_ms: u64,
    mismatch: Mismatch,
}

impl Default for SmartSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_ms: 5000,
            mismatch: Mismatch::Skip,
        }
    }
}

pub struct SmartTap {
    pub results: Vec<(String, Result<(), String>)>,
    pub recorded: Option<Step>,
    pub fallback: Vec<String>,
}

/// Resolve independently on each phone before sending anything. Abort mode does not
/// tap even the leader if any peer cannot uniquely identify the same element.
pub fn smart_tap(
    source: &str,
    targets: Vec<String>,
    point: [f32; 2],
    settings: SmartSettings,
    cancel: &AtomicBool,
) -> SmartTap {
    let mut seen = HashSet::new();
    let serials: Vec<_> = std::iter::once(source.to_owned())
        .chain(targets)
        .filter(|serial| !serial.is_empty() && seen.insert(serial.clone()))
        .collect();
    if source.is_empty() || serials.len() == 1 {
        let result = if source.is_empty() {
            Err("No leader device".into())
        } else {
            send_normalized_tap(source, point, cancel)
        };
        return SmartTap {
            recorded: result.is_ok().then_some(Step::Tap {
                x: point[0],
                y: point[1],
            }),
            results: vec![(source.into(), result)],
            fallback: Vec::new(),
        };
    }
    let deadline = Instant::now() + Duration::from_millis(settings.timeout_ms.clamp(1, MAX_WAIT));
    let selector = inspect(
        source,
        deadline,
        cancel,
        "Timed out inspecting the leader",
        move |serial, stop| {
            cancelled(&stop)?;
            inspector::selector_at_point(&serial, point)?
                .ok_or("No unique element at the leader touch".into())
        },
    );
    let positions: Vec<_> = thread::scope(|scope| {
        serials
            .iter()
            .map(|serial| {
                let selector = &selector;
                scope.spawn(move || {
                    if serial == source {
                        Ok(None)
                    } else {
                        let selector = selector.as_ref().map_err(Clone::clone)?;
                        wait_selector(serial, selector, deadline, cancel, true).map(Some)
                    }
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|job| {
                job.join()
                    .unwrap_or_else(|_| Err("Element lookup failed".into()))
            })
            .collect()
    });
    let failed = positions.iter().any(Result::is_err);
    let fallback = if settings.mismatch == Mismatch::Fallback {
        serials
            .iter()
            .zip(&positions)
            .filter(|(_, position)| position.is_err())
            .map(|(serial, _)| serial.clone())
            .collect()
    } else {
        Vec::new()
    };
    let results: Vec<_> = thread::scope(|scope| {
        serials
            .into_iter()
            .zip(positions)
            .map(|(serial, position)| {
                scope.spawn(move || {
                    let result = cancelled(cancel).and_then(|()| match position {
                        Err(e) if settings.mismatch != Mismatch::Fallback => Err(e),
                        _ if failed && settings.mismatch == Mismatch::Abort => {
                            Err("Smart tap aborted: a device did not match".into())
                        }
                        Ok(Some(at)) => send_normalized_tap(&serial, at, cancel),
                        _ => send_normalized_tap(&serial, point, cancel),
                    });
                    (serial, result)
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|job| {
                job.join()
                    .unwrap_or_else(|_| ("Unknown device".into(), Err("Smart tap failed".into())))
            })
            .collect()
    });
    let recorded = results
        .iter()
        .any(|(serial, result)| serial == source && result.is_ok())
        .then(|| match selector {
            Ok(selector) => Step::ElementTap {
                selector,
                timeout_ms: settings.timeout_ms.clamp(1, MAX_WAIT),
            },
            Err(_) => Step::Tap {
                x: point[0],
                y: point[1],
            },
        });
    SmartTap {
        results,
        recorded,
        fallback,
    }
}

fn send_normalized_tap(serial: &str, point: [f32; 2], cancel: &AtomicBool) -> Result<(), String> {
    cancelled(cancel)?;
    bridge::check(serial)?;
    control::send_cancelled(serial, Input::Tap { point }, cancel)
}

#[derive(Default)]
pub struct Macros {
    pub smart: SmartSettings,
    script: Script,
    name: String,
    recording: bool,
    last_action: Option<Instant>,
    touch: Option<([f32; 2], Instant)>,
    status: String,
    run: Option<Run>,
    outcomes: Vec<String>,
}

struct Run {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Update>,
}

enum Update {
    Message(String),
    Done,
}

impl Macros {
    pub fn record_input(&mut self, input: &Input) {
        if !self.recording {
            return;
        }
        match input {
            Input::Touch {
                phase: Phase::Down,
                point,
            } => self.touch = Some((*point, Instant::now())),
            Input::Release
            | Input::Touch {
                phase: Phase::Cancel,
                ..
            } => self.touch = None,
            Input::Touch {
                phase: Phase::Up,
                point,
            } => {
                if let Some((from, started)) = self.touch.take() {
                    let duration_ms = started.elapsed().as_millis().clamp(1, 10_000) as u64;
                    let moved = (point[0] - from[0]).hypot(point[1] - from[1]) > 0.008;
                    let step = if moved || duration_ms >= 500 {
                        Step::Swipe {
                            from,
                            to: *point,
                            duration_ms,
                        }
                    } else {
                        Step::Tap {
                            x: point[0],
                            y: point[1],
                        }
                    };
                    self.record_at(step, started);
                }
            }
            Input::Tap { point } => self.record(Step::Tap {
                x: point[0],
                y: point[1],
            }),
            Input::Swipe {
                from,
                to,
                duration_ms,
            } => self.record(Step::Swipe {
                from: *from,
                to: *to,
                duration_ms: *duration_ms,
            }),
            Input::Scroll { point, delta } => self.record(Step::Scroll {
                point: *point,
                delta: *delta,
            }),
            Input::Text(text) | Input::TypeText(text) => self.record(Step::Text {
                text: text.clone(),
                type_text: matches!(input, Input::TypeText(_)),
            }),
            Input::Key {
                code,
                pressed: true,
                repeat: 0,
                meta,
            } => self.record(Step::Key {
                code: *code,
                meta: *meta,
            }),
            Input::KeyPress(code) => self.record(Step::Key {
                code: *code,
                meta: 0,
            }),
            _ => (),
        }
    }

    pub fn record(&mut self, step: Step) {
        self.record_at(step, Instant::now());
    }

    fn record_at(&mut self, step: Step, started: Instant) {
        if !self.recording {
            return;
        }
        if self.script.steps.len() >= MAX_STEPS {
            self.recording = false;
            self.status = "Recording stopped: step limit reached".into();
            return;
        }
        if self.script.steps.len() + 1 < MAX_STEPS {
            if let Some(previous) = self.last_action {
                let delay = started
                    .saturating_duration_since(previous)
                    .as_millis()
                    .min(MAX_WAIT as u128) as u64;
                if delay >= 80 {
                    self.script.steps.push(Step::Delay { duration_ms: delay });
                }
            }
        }
        self.script.steps.push(step);
        self.last_action = Some(Instant::now());
        self.status = format!("Recording · {} steps", self.script.steps.len());
    }

    pub fn stop(&mut self) {
        if let Some(run) = &self.run {
            run.cancel.store(true, Ordering::Release);
        }
        self.recording = false;
        self.last_action = None;
        self.touch = None;
    }
    pub fn indicator(&mut self, ui: &mut Ui) {
        self.poll();
        if self.recording {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                format!("Recording · {} steps", self.script.steps.len()),
            );
            if ui.button("Stop recording (Esc)").clicked() {
                self.stop();
            }
        } else if self.run.is_some() && ui.button("Cancel macro (Esc)").clicked() {
            self.stop();
        }
    }
    pub fn smart_ui(&mut self, ui: &mut Ui) {
        self.poll();
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.smart.enabled, "Smart Element sync")
                .on_hover_text(
                    "Match leader taps by resource ID, accessibility description or text",
                );
            if self.smart.enabled {
                ui.label("Wait");
                ui.add(
                    DragValue::new(&mut self.smart.timeout_ms)
                        .range(100..=MAX_WAIT)
                        .speed(100)
                        .suffix(" ms"),
                );
                ComboBox::from_id_salt("smart-mismatch")
                    .selected_text(self.smart.mismatch.label())
                    .show_ui(ui, |ui| {
                        for policy in [Mismatch::Skip, Mismatch::Fallback, Mismatch::Abort] {
                            ui.selectable_value(&mut self.smart.mismatch, policy, policy.label());
                        }
                    });
            }
            self.record_button(ui);
            if self.recording {
                ui.label(format!("{} steps", self.script.steps.len()));
            }
        });
    }

    fn record_button(&mut self, ui: &mut Ui) {
        let label = if self.recording {
            "Stop recording"
        } else {
            "Record inputs"
        };
        if ui
            .add_enabled(self.run.is_none(), eframe::egui::Button::new(label))
            .clicked()
        {
            self.recording = !self.recording;
            self.last_action = None;
            self.touch = None;
            self.status = if self.recording {
                "Recording mirror inputs into the current macro".into()
            } else {
                format!("Recorded {} steps", self.script.steps.len())
            };
        }
    }

    fn start_run(&mut self, ui: &Ui, targets: &[String]) -> Result<(), String> {
        self.script.validate()?;
        if targets.is_empty() {
            return Err("Select an online device or group to replay".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let ctx = ui.ctx().clone();
        let script = self.script.clone();
        let mut serials = targets.to_owned();
        serials.sort_unstable();
        serials.dedup();
        self.outcomes.clear();
        self.status = format!("Replaying on {} devices", serials.len());
        self.run = Some(Run { cancel, rx });
        thread::spawn(move || {
            let send = |message| {
                let _ = tx.send(Update::Message(message));
                ctx.request_repaint();
            };
            thread::scope(|scope| {
                for serial in &serials {
                    let script = &script;
                    let cancel = &worker_cancel;
                    let send = &send;
                    scope.spawn(move || {
                        let result = run_script(script, serial, cancel, |status| {
                            send(format!("{serial} · {status}"))
                        });
                        send(format!(
                            "{serial} · {}",
                            result.err().unwrap_or_else(|| "Complete".into())
                        ));
                    });
                }
            });
            let _ = tx.send(Update::Done);
            ctx.request_repaint();
        });
        Ok(())
    }

    fn poll(&mut self) {
        if let Some(run) = &self.run {
            loop {
                match run.rx.try_recv() {
                    Ok(Update::Message(line)) => self.outcomes.push(line),
                    Ok(Update::Done) | Err(mpsc::TryRecvError::Disconnected) => {
                        self.status = if run.cancel.load(Ordering::Relaxed) {
                            "Replay cancelled".into()
                        } else {
                            "Replay finished. See per-device results below.".into()
                        };
                        self.run = None;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, targets: &[String]) {
        self.poll();
        theme::panel(ui, |ui| {
            ui.heading("Macro Recorder");
            ui.label(format!("Replay targets: {} online", targets.len()))
                .on_hover_text(targets.join("\n"));
            ui.horizontal_wrapped(|ui| {
                self.record_button(ui);
                if let Some(run) = &self.run {
                    if ui.button("Cancel replay").clicked() {
                        run.cancel.store(true, Ordering::Relaxed);
                        self.status = "Cancelling replay…".into();
                    }
                } else if ui
                    .add_enabled(
                        !self.recording && !targets.is_empty() && !self.script.steps.is_empty(),
                        eframe::egui::Button::new("Replay"),
                    )
                    .clicked()
                {
                    if let Err(e) = self.start_run(ui, targets) {
                        self.status = e;
                    }
                }
            });
            ui.add_enabled_ui(self.run.is_none() && !self.recording, |ui| self.editor(ui));
            if !self.status.is_empty() {
                ui.label(&self.status);
            }
            if !self.outcomes.is_empty() {
                let row_height = ui.text_style_height(&eframe::egui::TextStyle::Body);
                eframe::egui::ScrollArea::vertical()
                    .id_salt("macro-results")
                    .max_height(180.0)
                    .stick_to_bottom(true)
                    .show_rows(ui, row_height, self.outcomes.len(), |ui, rows| {
                        for line in &self.outcomes[rows] {
                            ui.add(eframe::egui::Label::new(line).truncate())
                                .on_hover_text(line);
                        }
                    });
            }
        });
    }

    fn editor(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.add(theme::input(&mut self.name, "Macro name", 140.0));
            if ui.button("Save").clicked() {
                self.status = named_path(&self.name)
                    .and_then(|path| {
                        fs::create_dir_all(folder()).map_err(|e| e.to_string())?;
                        save(&path, &self.script)
                    })
                    .err()
                    .unwrap_or_else(|| format!("Saved {}", self.name));
            }
            ui.menu_button("Open saved", |ui| match names() {
                Ok(names) if names.is_empty() => {
                    ui.label("No saved macros");
                }
                Ok(names) => {
                    for name in names {
                        if ui.button(&name).clicked() {
                            match named_path(&name).and_then(|path| load(&path)) {
                                Ok(script) => {
                                    self.script = script;
                                    self.name = name;
                                    self.status = format!("Opened {}", self.name);
                                }
                                Err(e) => self.status = e,
                            }
                            ui.close_menu();
                        }
                    }
                }
                Err(e) => {
                    ui.label(e);
                }
            });
            if ui.button("Import JSON…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Macro JSON", &["json"])
                    .pick_file()
                {
                    match load(&path) {
                        Ok(script) => {
                            self.script = script;
                            self.name = path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or_default()
                                .into();
                            self.status = format!("Imported {}", path.display());
                        }
                        Err(e) => self.status = e,
                    }
                }
            }
            if ui.button("Export JSON…").clicked() {
                let name = if self.name.is_empty() {
                    "macro"
                } else {
                    &self.name
                };
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Macro JSON", &["json"])
                    .set_file_name(format!("{name}.json"))
                    .save_file()
                {
                    self.status = save(&path, &self.script)
                        .err()
                        .unwrap_or_else(|| format!("Exported {}", path.display()));
                }
            }
            if ui.button("New macro").clicked() {
                self.script = Script::default();
                self.name.clear();
                self.status = "New macro".into();
            }
        });
        ui.checkbox(
            &mut self.script.stop_on_error,
            "Stop this device on first error",
        );
        ui.add_enabled_ui(self.script.steps.len() < MAX_STEPS, |ui| {
            ui.menu_button("Add step", |ui| {
                for step in Step::choices() {
                    if ui.button(step.label()).clicked() {
                        self.script.steps.push(step);
                        ui.close_menu();
                    }
                }
            });
        });
        let total = self.script.steps.len();
        let mut reorder = None;
        let mut remove = None;
        for (i, step) in self.script.steps.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("{} · {}", i + 1, step.label()));
                    if ui
                        .add_enabled(i > 0, eframe::egui::Button::new("↑"))
                        .clicked()
                    {
                        reorder = Some((i, i - 1));
                    }
                    if ui
                        .add_enabled(i + 1 < total, eframe::egui::Button::new("↓"))
                        .clicked()
                    {
                        reorder = Some((i, i + 1));
                    }
                    if ui.button("Remove").clicked() {
                        remove = Some(i);
                    }
                    step.edit(ui);
                });
            });
        }
        if let Some(i) = remove {
            self.script.steps.remove(i);
        } else if let Some((from, to)) = reorder {
            self.script.steps.swap(from, to);
        }
    }
}

impl Step {
    fn label(&self) -> &'static str {
        match self {
            Self::Tap { .. } => "Tap",
            Self::Swipe { .. } => "Swipe",
            Self::Scroll { .. } => "Scroll",
            Self::Key { .. } => "Key",
            Self::Text { .. } => "Text",
            Self::Delay { .. } => "Delay",
            Self::Wait { .. } => "Wait for selector",
            Self::ElementTap { .. } => "Tap selector",
            Self::Screenshot => "Screenshot",
            Self::Launch { .. } => "Launch app",
        }
    }

    fn choices() -> [Self; 10] {
        [
            Self::Tap { x: 0.5, y: 0.5 },
            Self::Swipe {
                from: [0.5, 0.75],
                to: [0.5, 0.25],
                duration_ms: 300,
            },
            Self::Scroll {
                point: [0.5, 0.5],
                delta: [0.0, -50.0],
            },
            Self::Key { code: 4, meta: 0 },
            Self::Text {
                text: String::new(),
                type_text: false,
            },
            Self::Delay { duration_ms: 500 },
            Self::Wait {
                selector: Selector::default(),
                timeout_ms: 5000,
            },
            Self::ElementTap {
                selector: Selector::default(),
                timeout_ms: 5000,
            },
            Self::Screenshot,
            Self::Launch {
                package: String::new(),
            },
        ]
    }

    fn edit(&mut self, ui: &mut Ui) {
        let coord = |ui: &mut Ui, label: &str, value: &mut f32| {
            ui.add(
                DragValue::new(value)
                    .prefix(label)
                    .speed(0.005)
                    .range(0.0..=1.0),
            );
        };
        let duration = |ui: &mut Ui, value: &mut u64, max| {
            ui.add(DragValue::new(value).range(1..=max).speed(10).suffix(" ms"));
        };
        match self {
            Self::Tap { x, y } => {
                coord(ui, "x ", x);
                coord(ui, "y ", y);
            }
            Self::Swipe {
                from,
                to,
                duration_ms,
            } => {
                coord(ui, "from x ", &mut from[0]);
                coord(ui, "from y ", &mut from[1]);
                coord(ui, "to x ", &mut to[0]);
                coord(ui, "to y ", &mut to[1]);
                duration(ui, duration_ms, 10_000);
            }
            Self::Scroll { point, delta } => {
                coord(ui, "x ", &mut point[0]);
                coord(ui, "y ", &mut point[1]);
                ui.add(
                    DragValue::new(&mut delta[0])
                        .prefix("Δx ")
                        .range(-10_000.0..=10_000.0),
                );
                ui.add(
                    DragValue::new(&mut delta[1])
                        .prefix("Δy ")
                        .range(-10_000.0..=10_000.0),
                );
            }
            Self::Key { code, meta } => {
                ui.add(DragValue::new(code).prefix("Android keycode "));
                ui.add(DragValue::new(meta).prefix("Meta mask "));
            }
            Self::Text { text, type_text } => {
                ui.add(theme::input(text, "Text to enter", 200.0));
                ui.checkbox(type_text, "Send as typed text");
            }
            Self::Delay { duration_ms } => duration(ui, duration_ms, MAX_WAIT),
            Self::Wait {
                selector,
                timeout_ms,
            }
            | Self::ElementTap {
                selector,
                timeout_ms,
            } => {
                ComboBox::from_id_salt("selector-kind")
                    .selected_text(selector.kind.attribute())
                    .show_ui(ui, |ui| {
                        for kind in [
                            SelectorKind::ResourceId,
                            SelectorKind::Description,
                            SelectorKind::Text,
                            SelectorKind::ClassPath,
                        ] {
                            ui.selectable_value(&mut selector.kind, kind, kind.attribute());
                        }
                    });
                ui.add(theme::input(
                    &mut selector.value,
                    "Exact selector value",
                    180.0,
                ));
                ui.add(theme::input(
                    &mut selector.package,
                    "Package (optional)",
                    130.0,
                ));
                duration(ui, timeout_ms, MAX_WAIT);
            }
            Self::Screenshot => (),
            Self::Launch { package } => {
                ui.add(theme::input(package, "App package", 180.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_entire_script_before_replay() {
        let mut script = Script {
            steps: vec![
                Step::Screenshot,
                Step::Launch {
                    package: "x; whoami".into(),
                },
            ],
            ..Default::default()
        };
        assert!(script.validate().unwrap_err().contains("step 2"));
        script.steps.pop();
        assert!(script.validate().is_ok());
        assert!(named_path("../foreign").is_err());
        assert!(named_path("startup-smoke_1")
            .unwrap()
            .ends_with("macro-startup-smoke_1.json"));
    }

    #[test]
    fn round_trips_steps_and_stop_on_error() {
        let mut steps = Step::choices();
        steps[4] = Step::Text {
            text: "Xin chào 世界".into(),
            type_text: false,
        };
        let script = Script {
            stop_on_error: false,
            steps: steps.to_vec(),
            ..Default::default()
        };
        let decoded: Script =
            serde_json::from_value(serde_json::to_value(&script).unwrap()).unwrap();
        assert_eq!(decoded.steps, script.steps);
        assert!(!decoded.stop_on_error);
    }

    #[test]
    fn records_one_gesture_per_press_not_every_pointer_event() {
        let mut macros = Macros {
            recording: true,
            ..Default::default()
        };
        macros.record_input(&Input::Touch {
            phase: Phase::Down,
            point: [0.5, 0.75],
        });
        macros.record_input(&Input::Touch {
            phase: Phase::Move,
            point: [0.5, 0.5],
        });
        macros.record_input(&Input::Touch {
            phase: Phase::Up,
            point: [0.5, 0.25],
        });
        assert!(matches!(
            macros.script.steps.as_slice(),
            [Step::Swipe {
                from: [0.5, 0.75],
                to: [0.5, 0.25],
                ..
            }]
        ));
        macros.record_input(&Input::Touch {
            phase: Phase::Down,
            point: [0.5, 0.75],
        });
        macros.record_input(&Input::Touch {
            phase: Phase::Cancel,
            point: [0.5, 0.75],
        });
        assert_eq!(macros.script.steps.len(), 1);
    }

    #[test]
    fn a_cancelled_run_exits_before_device_io() {
        let action = Step::Launch {
            package: "com.example.app".into(),
        };
        let cancel = AtomicBool::new(true);
        assert_eq!(
            drive_step(&mut None, "not-a-device", &action, &cancel),
            Err("Cancelled".into())
        );
    }

    #[test]
    fn records_typed_text_and_modifier_mask() {
        let mut macros = Macros {
            recording: true,
            ..Default::default()
        };
        macros.record_input(&Input::TypeText("example".into()));
        macros.record_input(&Input::Key {
            code: 29,
            pressed: true,
            repeat: 0,
            meta: 0x1000,
        });
        macros.record_input(&Input::Key {
            code: 29,
            pressed: false,
            repeat: 0,
            meta: 0x1000,
        });
        assert_eq!(
            macros.script.steps[0],
            Step::Text {
                text: "example".into(),
                type_text: true
            }
        );
        assert_eq!(
            macros.script.steps.last(),
            Some(&Step::Key {
                code: 29,
                meta: 0x1000
            })
        );
    }

    #[test]
    fn slow_inspection_times_out_without_accepting_a_late_match() {
        let cancel = AtomicBool::new(false);
        let result = inspect(
            "fake-slow-inspector",
            Instant::now() + Duration::from_millis(10),
            &cancel,
            "Timed out",
            |_, stop| {
                thread::sleep(Duration::from_millis(30));
                cancelled(&stop)?;
                Ok([0.2, 0.3])
            },
        );
        assert_eq!(result, Err("Timed out".into()));
    }
}
