mod apk;
mod ui;

pub use apk::{launch_step, verified_install, verify_package};

use apk::Installer;
use std::{
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc,
    },
    thread,
};

type Task = dyn Fn(&str, &AtomicBool) -> Result<String, String> + Send + Sync;
const MAX_FINISHED_BATCHES: usize = 24;

#[derive(Clone)]
pub struct Step {
    label: String,
    run: Option<Arc<Task>>,
    after_previous: bool,
}

impl Step {
    pub fn new(
        label: impl Into<String>,
        run: impl Fn(&str) -> Result<String, String> + Send + Sync + 'static,
    ) -> Self {
        Self::cancellable(label, move |serial, _| run(serial))
    }

    /// Return `Err("Cancelled")` when stopping cooperatively in response to the flag.
    pub fn cancellable(
        label: impl Into<String>,
        run: impl Fn(&str, &AtomicBool) -> Result<String, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            run: Some(Arc::new(run)),
            after_previous: false,
        }
    }

    fn after_previous(mut self) -> Self {
        self.after_previous = true;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    Pending,
    Running,
    Passed(String),
    Failed(String),
    Blocked,
    Cancelled,
}

impl Status {
    fn terminal(&self) -> bool {
        !matches!(self, Self::Pending | Self::Running)
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Pending => "Queued",
            Self::Running => "Running",
            Self::Passed(_) => "Passed",
            Self::Failed(_) => "Failed",
            Self::Blocked => "Skipped",
            Self::Cancelled => "Cancelled",
        }
    }

    fn detail(&self) -> &str {
        match self {
            Self::Passed(text) | Self::Failed(text) => text,
            Self::Blocked => "Not run after a previous step failed",
            Self::Cancelled => "Cancelled before or during this step",
            _ => "",
        }
    }
}

struct Row {
    serial: String,
    statuses: Vec<Status>,
}

struct Batch {
    title: String,
    steps: Vec<Step>,
    rows: Vec<Row>,
    continue_on_error: bool,
    workers: usize,
}

struct Update(usize, usize, Status);

struct Active {
    index: usize,
    cancel: Arc<AtomicBool>,
    updates: mpsc::Receiver<Update>,
}

pub struct Jobs {
    batches: Vec<Batch>,
    queue: VecDeque<usize>,
    active: Option<Active>,
    viewed: usize,
    workers: usize,
    installer: Installer,
    status: String,
}

impl Default for Jobs {
    fn default() -> Self {
        Self {
            batches: vec![],
            queue: VecDeque::new(),
            active: None,
            viewed: 0,
            workers: 3,
            installer: Installer::default(),
            status: String::new(),
        }
    }
}

impl Jobs {
    pub fn shutdown(&mut self) {
        self.queue.clear();
        if let Some(active) = &self.active {
            active.cancel.store(true, Ordering::Release);
        }
    }

    pub fn running(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }

    pub fn add_apks(&mut self, paths: Vec<PathBuf>) {
        self.installer.add(paths);
    }

    pub fn enqueue(
        &mut self,
        title: impl Into<String>,
        serials: Vec<String>,
        steps: Vec<Step>,
        continue_on_error: bool,
    ) -> bool {
        let mut seen = HashSet::new();
        let rows: Vec<_> = serials
            .into_iter()
            .filter(|serial| !serial.trim().is_empty() && seen.insert(serial.clone()))
            .map(|serial| Row {
                serial,
                statuses: vec![Status::Pending; steps.len()],
            })
            .collect();
        if rows.is_empty() || steps.is_empty() {
            return false;
        }

        self.viewed = self.batches.len();
        self.batches.push(Batch {
            title: title.into(),
            steps,
            rows,
            continue_on_error,
            workers: self.workers,
        });
        self.queue.push_back(self.viewed);
        self.poll();
        true
    }

    pub fn poll(&mut self) {
        if let Some(active) = &self.active {
            let batch = &mut self.batches[active.index];
            loop {
                match active.updates.try_recv() {
                    Ok(Update(row, step, status)) => batch.rows[row].statuses[step] = status,
                    Err(mpsc::TryRecvError::Empty) => return,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            }
            for row in &mut batch.rows {
                for status in &mut row.statuses {
                    if !status.terminal() {
                        *status = Status::Failed("Worker stopped unexpectedly".into());
                    }
                }
            }
            batch.release_finished_steps();
            self.active = None;
        }
        while self.batches.len().saturating_sub(self.queue.len()) > MAX_FINISHED_BATCHES {
            let Some(index) = (0..self.batches.len()).find(|index| !self.queue.contains(index))
            else {
                break;
            };
            self.batches.remove(index);
            for queued in &mut self.queue {
                if *queued > index {
                    *queued -= 1;
                }
            }
            if self.viewed > index {
                self.viewed -= 1;
            }
            self.viewed = self.viewed.min(self.batches.len().saturating_sub(1));
        }
        if let Some(index) = self.queue.pop_front() {
            self.active = Some(self.batches[index].start(index));
        }
    }

    fn cancel(&mut self, index: usize) {
        if let Some(active) = &self.active {
            if active.index == index {
                active.cancel.store(true, Ordering::Release);
                return;
            }
        }
        self.queue.retain(|queued| *queued != index);
        for row in &mut self.batches[index].rows {
            for status in &mut row.statuses {
                if *status == Status::Pending {
                    *status = Status::Cancelled;
                }
            }
        }
        self.batches[index].release_finished_steps();
    }

    fn retry(&mut self, index: usize) {
        let batch = &mut self.batches[index];
        for row in &mut batch.rows {
            if row.statuses.iter().any(|s| matches!(s, Status::Failed(_))) {
                for status in &mut row.statuses {
                    if matches!(status, Status::Failed(_) | Status::Blocked) {
                        *status = Status::Pending;
                    }
                }
            }
        }
        self.queue.push_back(index);
        self.poll();
    }
}

impl Batch {
    fn release_finished_steps(&mut self) {
        for (index, step) in self.steps.iter_mut().enumerate() {
            if self
                .rows
                .iter()
                .all(|row| matches!(row.statuses[index], Status::Passed(_) | Status::Cancelled))
            {
                step.run = None;
            }
        }
    }

    fn start(&self, index: usize) -> Active {
        let (tx, updates) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&cancel);
        let steps = self.steps.clone();
        let pending: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let steps: Vec<_> = row
                    .statuses
                    .iter()
                    .enumerate()
                    .filter_map(|(step, status)| (*status == Status::Pending).then_some(step))
                    .collect();
                (!steps.is_empty()).then(|| (i, row.serial.clone(), steps))
            })
            .collect();
        let count = self.workers.min(pending.len());
        let continue_on_error = self.continue_on_error;
        thread::spawn(move || {
            let next = AtomicUsize::new(0);
            thread::scope(|scope| {
                for _ in 0..count {
                    scope.spawn(|| {
                        while let Some((row, serial, pending_steps)) =
                            pending.get(next.fetch_add(1, Ordering::Relaxed))
                        {
                            let mut failed = false;
                            let mut previous_failed = None;
                            for &step in pending_steps {
                                let status = if signal.load(Ordering::Acquire) {
                                    Status::Cancelled
                                } else if (failed && !continue_on_error)
                                    || (steps[step].after_previous
                                        && previous_failed == step.checked_sub(1))
                                {
                                    previous_failed = Some(step);
                                    Status::Blocked
                                } else {
                                    if tx.send(Update(*row, step, Status::Running)).is_err() {
                                        return;
                                    }
                                    let run =
                                        steps[step].run.as_ref().expect("pending step has a task");
                                    match run(serial, &signal) {
                                        Ok(text) => Status::Passed(text),
                                        Err(error)
                                            if error == "Cancelled"
                                                && signal.load(Ordering::Acquire) =>
                                        {
                                            Status::Cancelled
                                        }
                                        Err(error) => {
                                            failed = true;
                                            previous_failed = Some(step);
                                            Status::Failed(error)
                                        }
                                    }
                                };
                                if tx.send(Update(*row, step, status)).is_err() {
                                    return;
                                }
                            }
                        }
                    });
                }
            });
        });
        Active {
            index,
            cancel,
            updates,
        }
    }

    fn csv(&self) -> String {
        let mut report = String::from("Batch,Device,Step,Status,Detail\r\n");
        for row in &self.rows {
            for (step, status) in self.steps.iter().zip(&row.statuses) {
                let fields = [
                    self.title.as_str(),
                    row.serial.as_str(),
                    step.label.as_str(),
                    status.label(),
                    status.detail(),
                ];
                report.push_str(&fields.map(csv_field).join(","));
                report.push_str("\r\n");
            }
        }
        report
    }
}

fn csv_field(value: &str) -> String {
    // Prevent a device or its output from being interpreted as a spreadsheet formula.
    let prefix = if value
        .trim_start_matches(' ')
        .starts_with(['=', '+', '-', '@', '\t', '\r', '\n'])
    {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", value.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };

    fn finish(jobs: &mut Jobs) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while jobs.running() && Instant::now() < deadline {
            jobs.poll();
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!jobs.running(), "workers did not finish");
    }

    #[test]
    fn retries_only_failures_and_their_skipped_steps() {
        let mut jobs = Jobs::default();
        let attempts = Arc::new(AtomicUsize::new(0));
        let first = Arc::clone(&attempts);
        let outcomes = Arc::new(Mutex::new(Vec::new()));
        let final_calls = Arc::clone(&outcomes);
        let steps = vec![
            Step::new("first", move |serial| {
                first.fetch_add(1, Ordering::Relaxed);
                Ok(serial.to_owned())
            }),
            {
                let attempts = Arc::new(AtomicUsize::new(0));
                Step::new("install", move |serial| {
                    if serial == "a" && attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                        Err("install failed".into())
                    } else {
                        Ok("installed".into())
                    }
                })
            },
            Step::new("launch", move |serial| {
                final_calls.lock().unwrap().push(serial.to_owned());
                Ok("launched".into())
            })
            .after_previous(),
            Step::new("independent", |_| Ok("continued".into())),
        ];
        assert!(jobs.enqueue(
            "install",
            vec!["a".into(), "b".into(), "a".into()],
            steps,
            true
        ));
        finish(&mut jobs);
        let first_row = &jobs.batches[0].rows[0];
        assert!(matches!(first_row.statuses[1], Status::Failed(_)));
        assert_eq!(first_row.statuses[2], Status::Blocked);
        assert!(matches!(first_row.statuses[3], Status::Passed(_)));
        assert!(jobs.batches[0].steps[0].run.is_none());
        assert!(jobs.batches[0].steps[1].run.is_some());
        assert_eq!(*outcomes.lock().unwrap(), ["b"]);
        jobs.retry(0);
        finish(&mut jobs);
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert_eq!(*outcomes.lock().unwrap(), ["b", "a"]);
        assert!(jobs.batches[0]
            .rows
            .iter()
            .flat_map(|r| &r.statuses)
            .all(|s| matches!(s, Status::Passed(_))));
        assert!(jobs.batches[0].steps.iter().all(|step| step.run.is_none()));
    }

    #[test]
    fn bounds_workers_and_cancels_pending_cells() {
        let mut jobs = Jobs {
            workers: 2,
            ..Default::default()
        };
        let started = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&started);
        let (started_tx, started_rx) = mpsc::channel();
        let steps = vec![
            Step::cancellable("wait", move |_, cancel| {
                calls.fetch_add(1, Ordering::Relaxed);
                started_tx.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(3);
                while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
                Ok(String::new())
            }),
            Step::new("never runs", |_| panic!("cancelled step ran")),
        ];
        assert!(jobs.enqueue(
            "test",
            (0..4).map(|i| i.to_string()).collect(),
            steps,
            false
        ));
        for _ in 0..2 {
            started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        assert_eq!(started.load(Ordering::Relaxed), 2);
        jobs.cancel(0);
        finish(&mut jobs);
        assert_eq!(started.load(Ordering::Relaxed), 2);
        assert!(jobs.batches[0]
            .rows
            .iter()
            .all(|row| row.statuses[1] == Status::Cancelled));
    }

    #[test]
    fn escapes_quoted_and_formula_csv_fields() {
        assert_eq!(csv_field("a,\"b\"\nc"), "\"a,\"\"b\"\"\nc\"");
        assert_eq!(csv_field(" =A1"), "\"' =A1\"");
        assert_eq!(csv_field("\ttext"), "\"'\ttext\"");
    }
}
