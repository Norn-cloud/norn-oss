use std::io::{self, Write as _};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

pub(in crate::local) struct Progress {
    files: usize,
    jobs: NonZeroUsize,
    steps: AtomicUsize,
    completed: AtomicUsize,
    cached: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
    finished: AtomicUsize,
    bases: AtomicUsize,
    apps: AtomicUsize,
}

pub(super) struct Active<'a>(&'a Progress);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Relaxed);
        self.0.finished.fetch_add(1, Relaxed);
    }
}

impl Progress {
    pub(in crate::local) const fn new(files: usize, jobs: NonZeroUsize) -> Self {
        Self {
            files,
            jobs,
            steps: AtomicUsize::new(0),
            completed: AtomicUsize::new(0),
            cached: AtomicUsize::new(0),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            finished: AtomicUsize::new(0),
            bases: AtomicUsize::new(0),
            apps: AtomicUsize::new(0),
        }
    }

    pub(super) const fn jobs(&self) -> NonZeroUsize {
        self.jobs
    }

    pub(super) fn cached(&self, count: usize) {
        self.cached.fetch_add(count, Relaxed);
    }

    pub(super) fn start(&self) -> Active<'_> {
        let active = self.active.fetch_add(1, Relaxed).saturating_add(1);
        self.peak.fetch_max(active, Relaxed);
        Active(self)
    }

    pub(super) fn loaded(&self, steps: usize) {
        self.steps.fetch_add(steps, Relaxed);
    }

    pub(super) fn step_done(&self) {
        self.completed.fetch_add(1, Relaxed);
    }

    pub(super) fn startup_failed(&self) {
        self.finished.fetch_add(1, Relaxed);
    }

    pub(super) fn base_admission(&self) {
        self.bases.fetch_add(1, Relaxed);
    }

    pub(super) fn app_admissions(&self, count: usize) {
        self.apps.fetch_add(count, Relaxed);
    }

    pub(in crate::local) fn summary(&self) -> String {
        format!(
            "norn test  scenarios {}/{}  cached {}  steps {}/{}  active {}  peak {}  base admissions {}  app admissions {}",
            self.finished
                .load(Relaxed)
                .saturating_add(self.cached.load(Relaxed)),
            self.files,
            self.cached.load(Relaxed),
            self.completed.load(Relaxed),
            self.steps.load(Relaxed),
            self.active.load(Relaxed),
            self.peak.load(Relaxed),
            self.bases.load(Relaxed),
            self.apps.load(Relaxed),
        )
    }

    fn write_summary(&self) -> bool {
        let stderr = io::stderr();
        #[cfg(unix)]
        {
            use rustix::event::{PollFd, PollFlags, Timespec, poll};

            let mut fd = PollFd::new(&stderr, PollFlags::OUT);
            if poll(std::slice::from_mut(&mut fd), Some(&Timespec::default())).is_err() {
                return false;
            }
            if !fd.revents().contains(PollFlags::OUT) {
                return fd.revents().is_empty();
            }
        }
        writeln!(stderr.lock(), "{}", self.summary()).is_ok()
    }

    pub(super) fn report<T>(&self, immediate: bool, run: impl FnOnce() -> T) -> T {
        if immediate && !self.write_summary() {
            return run();
        }
        thread::scope(|scope| {
            let (stop, waiter) = mpsc::channel::<()>();
            let reporter = thread::Builder::new().spawn_scoped(scope, move || {
                let mut visible = immediate;
                while let Err(RecvTimeoutError::Timeout) =
                    waiter.recv_timeout(Duration::from_secs(5))
                {
                    visible = true;
                    if !self.write_summary() {
                        return;
                    }
                }
                if visible {
                    self.write_summary();
                }
            });
            let output = run();
            drop(stop);
            if reporter.is_err() && immediate {
                self.write_summary();
            }
            output
        })
    }
}
