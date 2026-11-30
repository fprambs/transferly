//! Requests for editing files and the confirmation before replacing a changed server copy.

use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::widgets::{Paragraph, Wrap};
use uuid::Uuid;

use super::{Ask, Call, CallError, Home, Look, Overlay, Side, centered, explain, popup};
use crate::ui::explorer::{Entry, Kind, Source};
use crate::ui::transfers::{Direction, Job, Row};
use crate::ui::widgets::visible_name;

/// Whether the home screen is waiting for an editor result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    /// The selected file can be opened.
    Idle,
    /// A file is being prepared, edited or checked for changes.
    Pending,
}

/// The file and its version when selected in the remote panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    /// The workspace that owns the site.
    pub workspace: Uuid,
    /// The site that holds the file.
    pub site: Uuid,
    /// The site's display name for the queue.
    pub site_name: String,
    /// The parent folder to check after editing.
    pub parent: String,
    /// The full remote path.
    pub path: String,
    /// The original name, size and modification date.
    pub entry: Entry,
}

/// A downloaded file whose directory is removed when the last owner drops it.
#[derive(Debug, Clone)]
pub struct Draft {
    /// The server copy.
    pub remote: RemoteFile,
    /// The path given to the editor.
    pub path: PathBuf,
    /// Keeps the directory alive through editing, confirmation and upload.
    pub(in crate::ui) _directory: Arc<tempfile::TempDir>,
}

impl PartialEq for Draft {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.remote == other.remote
    }
}

impl Eq for Draft {}

/// What to open in the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum File {
    /// An existing file to edit in place.
    Local(PathBuf),
    /// A temporary copy of a remote file.
    Remote(Box<Draft>),
}

/// The next step after a successful editor run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Refresh the local panel.
    Local,
    /// The temporary copy stayed the same.
    Unchanged,
    /// Upload the edited copy, asking first if the server copy changed.
    Changed {
        /// The edited copy.
        draft: Box<Draft>,
        /// The new size in bytes.
        size: u64,
        /// The listing differs from the one at the start.
        conflict: bool,
    },
}

/// An editor action finished in the runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// A remote file is ready to open.
    Ready(Result<Box<Draft>, CallError>),
    /// The editor ran and any changes were checked against the server.
    Edited(Result<Outcome, CallError>),
    /// An upload finished.
    Saved(Uuid, String, Result<(), CallError>),
}

impl Home {
    /// Requests editing for the file under the focused panel's cursor.
    #[rustfmt::skip]
    pub(super) fn open_editor(&mut self, side: Side) -> Vec<Ask> {
        if self.editor == State::Pending {
            return Vec::new();
        }
        let panel = self.panel(side);
        let Some(entry) = panel.current().filter(|entry| entry.kind == Kind::File) else { return Vec::new() };
        let path = panel.join(&entry.name);
        let ask = match panel.source() {
            Some(Source::Site { id, name }) => {
                let Some(workspace) = self.workspace else { return Vec::new() };
                Ask::Call(Call::PrepareEdit(RemoteFile {
                    workspace,
                    site: *id,
                    site_name: name.clone(),
                    parent: panel.path().to_owned(),
                    path,
                    entry,
                }))
            }
            _ => Ask::Edit(File::Local(path.into())),
        };
        self.editor = State::Pending;
        vec![ask]
    }

    /// Routes replies from a download, an editor run or an upload.
    pub(super) fn edit_reply(&mut self, reply: Reply, look: &Look) -> Vec<Ask> {
        match reply {
            Reply::Ready(Ok(draft)) => vec![Ask::Edit(File::Remote(draft))],
            Reply::Ready(Err(error)) | Reply::Edited(Err(error)) => {
                self.editor = State::Idle;
                self.say(explain(&error, look), true);
                Vec::new()
            }
            Reply::Edited(Ok(outcome)) => {
                self.editor = State::Idle;
                self.edited(outcome, look)
            }
            Reply::Saved(id, name, outcome) => self.edit_saved(id, &name, outcome, look),
        }
    }

    /// Refreshes, reports unchanged content, or starts the upload when allowed.
    fn edited(&mut self, outcome: Outcome, look: &Look) -> Vec<Ask> {
        match outcome {
            Outcome::Local => {
                let asks = self.panel_mut(Side::Left).retry();
                return self.panel_asks(Side::Left, asks, look);
            }
            Outcome::Unchanged => self.say(look.messages.get("edit.unchanged"), false),
            Outcome::Changed {
                draft,
                size,
                conflict: true,
            } => self.overlay = Some(Overlay::EditConflict(draft, size)),
            Outcome::Changed { draft, size, .. } => return self.save_edit(draft, size),
        }
        Vec::new()
    }

    /// Handles confirmation without losing the draft on unrelated keys.
    pub(super) fn edit_conflict_key(
        &mut self,
        code: KeyCode,
        draft: Box<Draft>,
        size: u64,
    ) -> Vec<Ask> {
        match code {
            KeyCode::Enter => return self.save_edit(draft, size),
            KeyCode::Esc => return vec![Ask::DiscardEdit(draft)],
            _ => self.overlay = Some(Overlay::EditConflict(draft, size)),
        }
        Vec::new()
    }

    /// Enqueues an overwrite through the normal upload path.
    fn save_edit(&mut self, draft: Box<Draft>, size: u64) -> Vec<Ask> {
        let remote = &draft.remote;
        let id = Uuid::new_v4();
        let job = Job {
            id,
            direction: Direction::Upload,
            workspace: remote.workspace,
            site: remote.site,
            local: draft.path.clone(),
            remote: remote.path.clone(),
            mode: "overwrite".to_owned(),
            from: 0,
            side: Side::Right,
            folder: false,
        };
        self.queue.start(
            Row::started(
                id,
                Direction::Upload,
                &remote.entry.name,
                &remote.site_name,
                Some(size),
            ),
            None,
        );
        vec![Ask::SaveEdit(job, draft)]
    }

    /// Reports an uploaded edit and uses the normal transfer completion handling.
    fn edit_saved(
        &mut self,
        id: Uuid,
        name: &str,
        outcome: Result<(), CallError>,
        look: &Look,
    ) -> Vec<Ask> {
        if outcome.is_ok() {
            self.say(
                look.messages
                    .fill("edit.saved", &[("name", &visible_name(name))]),
                false,
            );
        }
        self.transfer_ended(id, Side::Right, outcome, look)
    }
}

/// The bounds of the confirmation, shared by rendering and clicks.
pub(super) fn conflict_area(area: Rect) -> Rect {
    centered(area, 76, 7)
}

/// Shows how to overwrite or keep the server copy.
pub(super) fn render_conflict(frame: &mut Frame, look: &Look) {
    let area = conflict_area(frame.area());
    let inside = popup(
        frame,
        area,
        &look.messages.get("edit.title"),
        &look.messages.get("edit.keys"),
        &look.palette,
    );
    frame.render_widget(
        Paragraph::new(look.messages.get("edit.conflict")).wrap(Wrap { trim: true }),
        inside,
    );
}
