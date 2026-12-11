//! The connection form's Docker scan (design
//! `2026-12-11-conexoes-docker-design.md` §6): the local database
//! containers are listed off the UI thread when the form opens, and again
//! each time its container list opens. A form put aside by an SSH question
//! keeps its scan running; a form that closed stops it.

use std::sync::Arc;

use super::event::AppEvent;
use super::App;
use crate::docker::{discover, Candidate, Runner};
use crate::ui::modal::{DockerScan, Modal};

impl App {
    /// Replaces the `docker` command the app runs (tests use a fake one).
    pub fn set_docker(&mut self, runner: Arc<dyn Runner>) {
        self.docker = runner;
    }

    /// Whether a scan is running.
    pub fn docker_scanning(&self) -> bool {
        self.docker_scan.is_some()
    }

    /// Keeps the scan in step with the open connection form, after every
    /// event: a form that has none yet, or whose list was opened, starts
    /// one (unless one runs); a form that closed stops it.
    pub(super) fn sync_docker_scan(&mut self) {
        let Some(Modal::ConnectionForm(form)) = &mut self.modal else {
            if !matches!(self.base_modal(), Some(Modal::ConnectionForm(_))) {
                self.stop_docker_scan();
            }
            return;
        };
        let wanted = form.docker == DockerScan::Pending || form.docker_rescan;
        if !wanted || self.docker_scan.is_some() {
            return;
        }
        form.docker_rescan = false;
        let runner = self.docker.clone();
        let events = self.events.clone();
        let task = self.rt.spawn(async move {
            let result = discover(runner.as_ref()).await.map_err(|e| e.0);
            let _ = events.send(AppEvent::DockerScan(result));
        });
        self.docker_scan = Some(task.abort_handle());
    }

    /// Stops the scan being made, if any.
    fn stop_docker_scan(&mut self) {
        if let Some(task) = self.docker_scan.take() {
            task.abort();
        }
    }

    /// Shows what a scan found in the open form (the list keeps its
    /// highlighted row within the new list).
    pub(super) fn on_docker_scan(&mut self, result: Result<Vec<Candidate>, String>) {
        self.docker_scan = None;
        let Some(Modal::ConnectionForm(form)) = &mut self.modal else {
            return;
        };
        form.docker = match result {
            Ok(list) => DockerScan::Found(list),
            Err(_) => DockerScan::Unavailable,
        };
        let len = form.docker.list().len();
        if let Some(at) = form.docker_picker {
            form.docker_picker = Some(at.min(len.saturating_sub(1)));
        }
    }
}
