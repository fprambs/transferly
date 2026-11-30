//! The SSH import picker, vault continuation and sequential site creation.

use std::collections::VecDeque;

use ratatui::layout::Constraint;

use super::{
    Ask, Call, CallError, Dialog, Frame, HighlightSpacing, Home, KeyCode, Line, Look, Paragraph,
    Position, Rect, Row, Site, Stylize, Table, TableState, Uuid, centered, explain, first_row,
    highlight, popup, row,
};
use crate::ui::home::ssh_config::Candidate;
use crate::ui::widgets::popup_inside;

/// A candidate and its selection state, or an already saved connection.
#[derive(Debug, Clone, PartialEq)]
enum Entry {
    Available { candidate: Candidate, marked: bool },
    Existing(Candidate),
}

impl Entry {
    /// Gets the candidate regardless of whether it can be selected.
    fn candidate(&self) -> &Candidate {
        match self {
            Self::Available { candidate, .. } | Self::Existing(candidate) => candidate,
        }
    }
}

/// The rows and cursor of the picker.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Picker {
    entries: Vec<Entry>,
    cursor: usize,
}

impl Picker {
    /// Marks available candidates by default and keeps duplicates visible.
    fn new(candidates: Vec<Candidate>, sites: &[Site]) -> Self {
        let entries = candidates
            .into_iter()
            .map(|candidate| {
                let endpoint = &candidate.endpoint;
                if sites.iter().any(|site| {
                    site.connector == "sftp"
                        && site
                            .config
                            .get("host")
                            .is_some_and(|host| host.eq_ignore_ascii_case(&endpoint.host))
                        && site
                            .config
                            .get("port")
                            .map_or(Some(22), |value| value.parse().ok())
                            == Some(endpoint.port)
                        && site.config.get("username").map_or("", String::as_str)
                            == endpoint.user.as_str()
                }) {
                    Entry::Existing(candidate)
                } else {
                    Entry::Available {
                        candidate,
                        marked: true,
                    }
                }
            })
            .collect();
        Self { entries, cursor: 0 }
    }

    /// Moves the cursor or changes the marks.
    pub(super) fn handle(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down => {
                self.cursor = (self.cursor + 1).min(self.entries.len().saturating_sub(1));
            }
            KeyCode::Char(' ') => {
                if let Some(Entry::Available { marked, .. }) = self.entries.get_mut(self.cursor) {
                    *marked = !*marked;
                }
            }
            KeyCode::Char('a') => {
                let mark = self
                    .entries
                    .iter()
                    .any(|entry| matches!(entry, Entry::Available { marked: false, .. }));
                for entry in &mut self.entries {
                    if let Entry::Available { marked, .. } = entry {
                        *marked = mark;
                    }
                }
            }
            _ => {}
        }
    }

    /// Toggles the row under the pointer using the displayed scroll offset.
    pub(super) fn click(&mut self, area: Rect, point: Position, look: &Look) {
        let rows = body(area, look);
        if let Some(index) = row(
            rows,
            point,
            first_row(rows, self.cursor),
            self.entries.len(),
        ) {
            self.cursor = index;
            self.handle(KeyCode::Char(' '));
        }
    }

    /// Counts the candidates that will be created.
    fn marked(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(entry, Entry::Available { marked: true, .. }))
            .count()
    }

    /// Queues selected candidates in their displayed order.
    pub(super) fn batch(&self) -> Option<Batch> {
        let queue: VecDeque<_> = self
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Available {
                    candidate,
                    marked: true,
                } => Some(candidate.clone()),
                _ => None,
            })
            .collect();
        (!queue.is_empty()).then_some(Batch {
            queue,
            imported: 0,
            errors: Vec::new(),
            waiting: false,
        })
    }

    /// Draws the checkboxes, endpoint, credentials and duplicate status.
    pub(super) fn render(&self, frame: &mut Frame, look: &Look) {
        let area = frame.area();
        let messages = &look.messages;
        let title = messages.fill(
            "sshImport.count",
            &[("count", &self.entries.len().to_string())],
        );
        let keys = messages.fill("sshImport.keys", &[("count", &self.marked().to_string())]);
        let inside = popup(frame, bounds(area), &title, &keys, &look.palette);
        if self.entries.is_empty() {
            frame.render_widget(Paragraph::new(messages.get("sshImport.empty")), inside);
            return;
        }
        let first = first_row(body(area, look), self.cursor);
        let rows = self.entries.iter().skip(first).map(|entry| {
            let candidate = entry.candidate();
            let (mark, status) = match entry {
                Entry::Available { marked: true, .. } => ("[x]", String::new()),
                Entry::Available { marked: false, .. } => ("[ ]", String::new()),
                Entry::Existing(_) => ("—", messages.get("sshImport.existing")),
            };
            Row::new([
                mark.to_owned(),
                candidate.alias.clone(),
                candidate.endpoint.host.clone(),
                candidate.endpoint.port.to_string(),
                candidate.endpoint.user.clone(),
                candidate.identity.as_ref().map_or_else(
                    || messages.get("sshImport.password"),
                    |path| path.to_string_lossy().into_owned(),
                ),
                candidate.jump.as_ref().map_or_else(
                    || "—".to_owned(),
                    |jump| format!("{}@{}:{}", jump.user, jump.host, jump.port),
                ),
                status,
            ])
        });
        let labels = [
            "sshImport.alias",
            "siteView.host",
            "siteView.port",
            "siteView.user",
            "sshImport.key",
            "sshImport.jump",
            "sshImport.status",
        ];
        let header =
            Row::new(std::iter::once(String::new()).chain(labels.map(|key| messages.get(key))))
                .fg(look.palette.muted)
                .bold();
        let table = Table::new(
            rows,
            [
                Constraint::Length(3),
                Constraint::Fill(2),
                Constraint::Fill(3),
                Constraint::Length(5),
                Constraint::Fill(2),
                Constraint::Fill(3),
                Constraint::Fill(3),
                Constraint::Length(16),
            ],
        )
        .header(header)
        .highlight_spacing(HighlightSpacing::Always)
        .highlight_symbol("› ")
        .row_highlight_style(highlight(Line::default(), &look.palette).style);
        frame.render_stateful_widget(
            table,
            inside,
            &mut TableState::new().with_selected(Some(self.cursor - first)),
        );
    }
}

/// The state retained until all selected aliases have received an API result.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Batch {
    queue: VecDeque<Candidate>,
    imported: usize,
    errors: Vec<String>,
    waiting: bool,
}

impl Home {
    /// Applies the scan only to the dialog that requested it.
    pub(in crate::ui::home) fn ssh_scanned(
        &mut self,
        request: u64,
        outcome: Result<Vec<Candidate>, CallError>,
        look: &Look,
    ) -> Vec<Ask> {
        if request == self.ssh_request
            && let Some(view) = &mut self.site_view
            && matches!(view.dialog, Some(Dialog::Scan))
        {
            match outcome {
                Ok(candidates) => {
                    view.dialog = Some(Dialog::Import(Picker::new(candidates, &self.sites)));
                }
                Err(error) => {
                    view.dialog = None;
                    self.say(explain(&error, look), true);
                }
            }
        }
        Vec::new()
    }

    /// Sends the next write or opens the vault before sending a key.
    pub(super) fn advance_import(
        &mut self,
        mut batch: Batch,
        look: &Look,
    ) -> (Option<Dialog>, Vec<Ask>) {
        let mut asks = Vec::new();
        let Some(workspace) = self.workspace else {
            self.say(look.messages.get("sshImport.noWorkspace"), true);
            return (None, asks);
        };
        while let Some(candidate) = batch.queue.front() {
            if candidate.identity.is_some()
                && let Some(vault) = &self.vault
            {
                if !vault.initialized {
                    let message = look.messages.get("siteView.vaultSetup");
                    batch.errors.push(alias_error(candidate, &message, look));
                    batch.queue.pop_front();
                    continue;
                }
                if !vault.unlocked {
                    batch.waiting = true;
                    self.ask_vault(None, None);
                    return (Some(Dialog::Importing(batch)), asks);
                }
            }
            asks.push(Ask::Call(Call::ImportSite(
                workspace,
                Box::new(candidate.clone()),
            )));
            return (Some(Dialog::Importing(batch)), asks);
        }
        self.finish_import(workspace, batch, look)
    }

    /// Applies one creation outcome before advancing to the next alias.
    pub(in crate::ui::home) fn site_imported(
        &mut self,
        workspace: Uuid,
        outcome: Result<(), &CallError>,
        look: &Look,
    ) -> Vec<Ask> {
        if self.workspace != Some(workspace) {
            return Vec::new();
        }
        let Some(mut batch) = self.take_import(false) else {
            return Vec::new();
        };
        match outcome {
            Err(error) if error.code.as_deref() == Some("vault_locked") => {
                batch.waiting = true;
                let asks = self.trouble(error, look);
                self.set_import_dialog(Some(Dialog::Importing(batch)));
                return asks;
            }
            Err(error) if error.code.as_deref() == Some("unauthenticated") => {
                return self.trouble(error, look);
            }
            result => {
                let candidate = batch.queue.pop_front().expect("a site write was sent");
                match result {
                    Ok(()) => batch.imported += 1,
                    Err(error) => {
                        batch
                            .errors
                            .push(alias_error(&candidate, &explain(error, look), look));
                    }
                }
            }
        }
        let (dialog, asks) = self.advance_import(batch, look);
        self.set_import_dialog(dialog);
        asks
    }

    /// Continues an import paused at the shared vault prompt.
    pub(in crate::ui::home) fn resume_import(&mut self, look: &Look) -> Option<Vec<Ask>> {
        let mut batch = self.take_import(true)?;
        batch.waiting = false;
        let (dialog, asks) = self.advance_import(batch, look);
        self.set_import_dialog(dialog);
        Some(asks)
    }

    /// Stops a paused import, preserving the results of any completed writes.
    pub(in crate::ui::home) fn cancel_import(&mut self, look: &Look) -> Vec<Ask> {
        let Some(batch) = self.take_import(true) else {
            return Vec::new();
        };
        let workspace = self.workspace.expect("an import batch has a workspace");
        let (dialog, asks) = self.finish_import(workspace, batch, look);
        self.set_import_dialog(dialog);
        asks
    }

    /// Takes the batch only when it is awaiting the specified kind of reply.
    fn take_import(&mut self, waiting: bool) -> Option<Batch> {
        let view = self.site_view.as_mut()?;
        match view.dialog.take() {
            Some(Dialog::Importing(batch)) if batch.waiting == waiting => Some(batch),
            dialog => {
                view.dialog = dialog;
                None
            }
        }
    }

    /// Updates the import dialog after progressing the batch.
    fn set_import_dialog(&mut self, dialog: Option<Dialog>) {
        self.site_view
            .as_mut()
            .expect("the import has a site view")
            .dialog = dialog;
    }

    /// Reports the result and refreshes the workspace once for the whole batch.
    fn finish_import(
        &mut self,
        workspace: Uuid,
        batch: Batch,
        look: &Look,
    ) -> (Option<Dialog>, Vec<Ask>) {
        let summary = look
            .messages
            .fill("sshImport.done", &[("count", &batch.imported.to_string())]);
        let dialog = if batch.errors.is_empty() {
            self.say(summary, false);
            None
        } else {
            Some(Dialog::ImportErrors {
                summary,
                errors: batch.errors,
                scroll: 0,
            })
        };
        (dialog, vec![Ask::Call(Call::Tree(workspace))])
    }
}

/// Draws the import's loading, writing or result popup.
pub(super) fn render_status(
    frame: &mut Frame,
    look: &Look,
    title: &str,
    text: Paragraph<'_>,
    closable: bool,
) {
    let keys = if closable {
        look.messages.get("siteView.cancel")
    } else {
        String::new()
    };
    let area = bounds(frame.area());
    let inside = popup(frame, area, title, &keys, &look.palette);
    frame.render_widget(text, inside);
}

/// Gives a translated error its alias so individual failures can be identified.
fn alias_error(candidate: &Candidate, reason: &str, look: &Look) -> String {
    look.messages.fill(
        "sshImport.error",
        &[("alias", &candidate.alias), ("reason", reason)],
    )
}

/// The bounds shared by all SSH import popups.
pub(super) fn bounds(area: Rect) -> Rect {
    centered(area, 112, 16)
}

/// The visible candidate rows below the header.
fn body(area: Rect, look: &Look) -> Rect {
    let inside = popup_inside(bounds(area), &look.palette);
    Rect::new(
        inside.x,
        inside.y + 1,
        inside.width,
        inside.height.saturating_sub(1),
    )
}
