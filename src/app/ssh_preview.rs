//! The connection form's SSH resolution line (design §6.10): `ssh_config`
//! is resolved off the UI thread, 300 ms after the last change to the SSH
//! fields, and an answer only counts while the fields still hold what it
//! was asked for. A fresh resolution with a `LocalForward` suggests the
//! database's host and port (for a saved connection, only after the SSH
//! fields were edited).

use std::time::Duration;

use super::event::AppEvent;
use super::App;
use crate::i18n::{trf, Msg};
use crate::ui::modal::{Modal, SshPreview};
use crate::ui::statusbar::MessageLevel;

/// How long the SSH fields must stay unchanged before they are resolved.
pub const PREVIEW_DELAY: Duration = Duration::from_millis(300);

impl App {
    /// Keeps the resolution in step with the open connection form, after
    /// every event: fields that differ from those of the resolution shown
    /// and of the one being made start a new one (the older one is
    /// dropped), a tunnel turned off or an emptied host clears it, and a
    /// form that closed stops it. A form put aside by an SSH question keeps
    /// its resolution running.
    pub(super) fn sync_ssh_preview(&mut self) {
        let Some(Modal::ConnectionForm(form)) = &mut self.modal else {
            if !matches!(self.base_modal(), Some(Modal::ConnectionForm(_))) {
                self.stop_ssh_preview();
            }
            return;
        };
        let Some(text) = form.ssh_preview_text() else {
            form.ssh_preview = None;
            form.ssh_preview_for.clear();
            self.stop_ssh_preview();
            return;
        };
        if text == form.ssh_preview_for {
            // Back to what is shown: nothing newer is needed.
            self.stop_ssh_preview();
            return;
        }
        if self
            .ssh_preview
            .as_ref()
            .is_some_and(|(_, asked, _)| *asked == text)
        {
            return;
        }
        let (host, overrides) = form.ssh_overrides();
        self.stop_ssh_preview();
        self.next_ssh_preview += 1;
        let form_id = self.next_ssh_preview;
        let env = self.tunnels.env().clone();
        let events = self.events.clone();
        let asked = text.clone();
        let task = self.rt.spawn(async move {
            tokio::time::sleep(PREVIEW_DELAY).await;
            let resolved =
                tokio::task::spawn_blocking(move || SshPreview::resolve(&host, &overrides, &env))
                    .await;
            // A panic in the resolver leaves the line as it was.
            if let Ok(result) = resolved {
                let _ = events.send(AppEvent::SshPreview {
                    form_id,
                    text_for: text,
                    result,
                });
            }
        });
        self.ssh_preview = Some((form_id, asked, task.abort_handle()));
    }

    /// Stops the resolution being made, if any.
    fn stop_ssh_preview(&mut self) {
        if let Some((_, _, task)) = self.ssh_preview.take() {
            task.abort();
        }
    }

    /// Shows a resolution in the form it was asked for (which then records
    /// the fields it is for), unless a newer one was asked for since or the
    /// SSH fields changed. When it has a
    /// `LocalForward` and the database's host is empty, `127.0.0.1` or
    /// `localhost`, the host and port take its destination and the status
    /// bar says so.
    pub(super) fn on_ssh_preview(
        &mut self,
        form_id: u64,
        text_for: &str,
        result: Result<SshPreview, String>,
    ) {
        if self.ssh_preview.as_ref().map(|(id, _, _)| *id) != Some(form_id) {
            return;
        }
        let Some(Modal::ConnectionForm(form)) = &mut self.modal else {
            return;
        };
        self.ssh_preview = None;
        if form.ssh_preview_text().as_deref() != Some(text_for) {
            return;
        }
        let forward = result
            .as_ref()
            .ok()
            .and_then(|p| p.local_forward.clone())
            .filter(|_| form.ssh_suggestion_allowed());
        form.ssh_preview = Some(result);
        form.ssh_preview_for = text_for.to_string();
        if let Some((host, port)) = forward {
            if form.apply_local_forward(&host, port) {
                let msg = trf(
                    Msg::FormFilledFromLocalForward,
                    &[("host", &host), ("port", &port)],
                );
                self.set_status(msg, MessageLevel::Info);
            }
        }
    }
}
