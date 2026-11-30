//! Bookmarks and recent folder navigation for the local and remote explorer panels.

use ratatui::layout::Position;

use super::{
    Ask, Call, CallError, Frame, Home, Input, KeyCode, KeyEvent, Line, Look, Overlay, Paragraph,
    Rect, Side, Source, Uuid, commands_area, commands_list, first_row, highlight, popup,
};
use crate::config::{FolderSource, SavedFolder};
use crate::ui::mouse::{key, row};
use crate::ui::widgets::{popup_inside, visible_name};

/// The number of recently visited folders retained for each side.
const RECENT_LIMIT: usize = 20;

/// The list shown in the folder picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum List {
    /// The bookmarks of this account.
    Bookmarks,
    /// The history of one explorer panel.
    Recent(Side),
}

/// The saved-folder popup, including its search and any pending site lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderPicker {
    list: List,
    filter: Input,
    selected: usize,
    opening: Option<(Uuid, Uuid, String)>,
    message: Option<String>,
}

impl FolderPicker {
    /// Opens a list at its first row.
    pub(super) fn new(list: List) -> Self {
        Self {
            list,
            filter: Input::default(),
            selected: 0,
            opening: None,
            message: None,
        }
    }

    /// Inserts text into the search field.
    pub(super) fn paste(&mut self, text: &str) {
        if self.opening.is_none() {
            self.filter.insert(text);
            self.selected = 0;
            self.message = None;
        }
    }
}

impl Home {
    /// Identifies the folder shown in the given panel.
    pub(super) fn current_folder(&self, side: Side) -> Option<SavedFolder> {
        let panel = self.panel(side);
        let source = match (panel.source(), self.workspace) {
            (Some(Source::Local), _) => FolderSource::Local,
            (Some(Source::Site { id, name }), Some(workspace)) => FolderSource::Site {
                workspace,
                site: *id,
                name: name.clone(),
            },
            _ => return None,
        };
        (!panel.path().is_empty()).then(|| SavedFolder {
            source,
            path: panel.path().to_owned(),
        })
    }

    /// Saves the most recently entered folder, keeping distinct paths in newest-first order.
    pub(super) fn remember_folder(&mut self, side: Side, folder: SavedFolder) -> Vec<Ask> {
        let history = self.folder_list_mut(List::Recent(side));
        if history.first() == Some(&folder) {
            return Vec::new();
        }
        history.retain(|old| !old.same_folder(&folder));
        history.insert(0, folder);
        history.truncate(RECENT_LIMIT);
        self.save_folders()
    }

    /// Applies the folder shortcuts on a browsing panel.
    pub(super) fn folder_shortcut(&mut self, side: Side, code: KeyCode, look: &Look) -> Vec<Ask> {
        if let KeyCode::Char('b') = code {
            self.toggle_bookmark(side, look)
        } else {
            let list = if code == KeyCode::Char('B') {
                List::Bookmarks
            } else {
                List::Recent(side)
            };
            self.overlay = Some(Overlay::Folders(FolderPicker::new(list)));
            Vec::new()
        }
    }

    /// Adds or removes the current folder's bookmark.
    fn toggle_bookmark(&mut self, side: Side, look: &Look) -> Vec<Ask> {
        let Some(folder) = self.current_folder(side) else {
            self.say(look.messages.get("folders.noFolder"), true);
            return Vec::new();
        };
        let bookmarks = &mut self.folders.bookmarks;
        let existing = bookmarks.iter().position(|old| old.same_folder(&folder));
        let message = if let Some(index) = existing {
            bookmarks.remove(index);
            "folders.bookmarkRemoved"
        } else {
            bookmarks.insert(0, folder);
            "folders.bookmarkAdded"
        };
        self.say(look.messages.get(message), false);
        self.save_folders()
    }

    /// Requests a write of the current account's folders.
    fn save_folders(&self) -> Vec<Ask> {
        vec![Ask::SaveFolders(self.email.clone(), self.folders.clone())]
    }

    /// The list to show for a picker.
    pub(super) fn folder_list(&self, list: List) -> &[SavedFolder] {
        match list {
            List::Bookmarks => &self.folders.bookmarks,
            List::Recent(Side::Left) => &self.folders.local,
            List::Recent(Side::Right) => &self.folders.remote,
        }
    }

    /// The list where an addition or removal takes place.
    fn folder_list_mut(&mut self, list: List) -> &mut Vec<SavedFolder> {
        match list {
            List::Bookmarks => &mut self.folders.bookmarks,
            List::Recent(Side::Left) => &mut self.folders.local,
            List::Recent(Side::Right) => &mut self.folders.remote,
        }
    }

    /// A saved folder's display label.
    pub(super) fn folder_label(folder: &SavedFolder, look: &Look) -> String {
        let name = match &folder.source {
            FolderSource::Local => look.messages.get("main.local"),
            FolderSource::Site { name, .. } => visible_name(name),
        };
        format!("{name}: {}", visible_name(&folder.path))
    }

    /// The matching rows and their indices in the unfiltered list.
    fn folder_matches(&self, picker: &FolderPicker, look: &Look) -> Vec<(usize, String)> {
        let filter = picker.filter.value().to_lowercase();
        self.folder_list(picker.list)
            .iter()
            .enumerate()
            .filter_map(|(index, folder)| {
                let label = Self::folder_label(folder, look);
                label
                    .to_lowercase()
                    .contains(&filter)
                    .then_some((index, label))
            })
            .collect()
    }

    /// Changes the filter, moves the selection, or acts on the selected row.
    pub(super) fn folders_key(
        &mut self,
        key: KeyEvent,
        mut picker: FolderPicker,
        look: &Look,
    ) -> Vec<Ask> {
        if key.code == KeyCode::Esc {
            return Vec::new();
        }
        let mut asks = Vec::new();
        if picker.opening.is_none() {
            let matches = self.folder_matches(&picker, look);
            let selected = matches.get(picker.selected).map(|(index, _)| *index);
            let last = matches.len().saturating_sub(1);
            match (key.code, selected) {
                (KeyCode::Enter, Some(index)) => return self.open_folder(picker, index, look),
                (KeyCode::Delete, Some(index)) => {
                    self.folder_list_mut(picker.list).remove(index);
                    picker.selected = picker.selected.min(last.saturating_sub(1));
                    picker.message = None;
                    asks.extend(self.save_folders());
                }
                (KeyCode::Up, _) => picker.selected = picker.selected.saturating_sub(1),
                (KeyCode::Down, _) => picker.selected = (picker.selected + 1).min(last),
                (KeyCode::Enter | KeyCode::Delete, None) => {}
                _ => {
                    if picker.filter.handle(key) {
                        picker.selected = 0;
                        picker.message = None;
                    }
                }
            }
        }
        self.overlay = Some(Overlay::Folders(picker));
        asks
    }

    /// Opens a local path immediately or refreshes the remote site's workspace before opening it.
    pub(super) fn open_folder(
        &mut self,
        mut picker: FolderPicker,
        index: usize,
        look: &Look,
    ) -> Vec<Ask> {
        let folder = self.folder_list(picker.list)[index].clone();
        match folder.source {
            FolderSource::Local => {
                self.focus = Self::focus_of(Side::Left);
                self.last = Side::Left;
                let asks = self.left.go_to_saved(folder.path);
                self.panel_asks(Side::Left, asks, look)
            }
            FolderSource::Site {
                workspace, site, ..
            } => {
                let asks = if self.workspace == Some(workspace) {
                    vec![Ask::Call(Call::Tree(workspace))]
                } else {
                    self.show_workspace(workspace)
                };
                picker.opening = Some((workspace, site, folder.path));
                picker.message = Some(look.messages.get("folders.checking"));
                self.overlay = Some(Overlay::Folders(picker));
                asks
            }
        }
    }

    /// Finds a pending picker for this workspace without disturbing other overlays.
    fn opening_picker(&mut self, workspace: Uuid) -> Option<&mut FolderPicker> {
        match &mut self.overlay {
            Some(Overlay::Folders(picker))
                if picker
                    .opening
                    .as_ref()
                    .is_some_and(|(id, ..)| *id == workspace) =>
            {
                Some(picker)
            }
            _ => None,
        }
    }

    /// Opens the site with its saved path once the fresh tree confirms that it exists.
    pub(super) fn open_folder_from_tree(&mut self, workspace: Uuid, look: &Look) -> Vec<Ask> {
        if let Some(picker) = self.opening_picker(workspace) {
            let (_, site, path) = picker.opening.take().expect("a folder from this workspace");
            picker.message = Some(look.messages.get("folders.missing"));
            if self.sites.iter().any(|known| known.id == site) {
                self.overlay = None;
                return self.open_site(site, Some(path));
            }
        }
        Vec::new()
    }

    /// Restores the picker on an unavailable workspace or an unsuccessful lookup.
    pub(super) fn folder_tree_failed(
        &mut self,
        workspace: Uuid,
        error: &CallError,
        look: &Look,
    ) -> bool {
        let Some(picker) = self.opening_picker(workspace) else {
            return false;
        };
        picker.opening = None;
        let unavailable = matches!(
            error.code.as_deref(),
            Some("workspace_not_found" | "forbidden" | "http_404" | "http_403")
        );
        picker.message = unavailable.then(|| look.messages.get("folders.unavailable"));
        unavailable
    }

    /// Draws the search field and the visible matching rows.
    pub(super) fn render_folders(&self, frame: &mut Frame, picker: &FolderPicker, look: &Look) {
        let matches = self.folder_matches(picker, look);
        let title = match picker.list {
            List::Bookmarks => "folders.bookmarks",
            List::Recent(_) => "folders.recent",
        };
        let inside = popup(
            frame,
            commands_area(frame.area(), matches.len().max(1)),
            &look.messages.get(title),
            &look.messages.get("folders.keys"),
            &look.palette,
        );
        let label = look.messages.get("folders.filter");
        let width = usize::from(inside.width).saturating_sub(label.chars().count() + 1);
        let skip = picker.filter.cursor().saturating_sub(width);
        let text: String = picker.filter.value().chars().skip(skip).collect();
        frame.render_widget(
            Paragraph::new(format!("{label}{text}")),
            Rect {
                height: 1,
                ..inside
            },
        );
        let cursor = label.chars().count() + picker.filter.cursor() - skip;
        let column = u16::try_from(cursor).unwrap_or(u16::MAX);
        frame.set_cursor_position((inside.x.saturating_add(column), inside.y));
        if let Some(message) = &picker.message {
            frame.render_widget(
                Paragraph::new(message.as_str()),
                Rect::new(inside.x, inside.y + 1, inside.width, 1),
            );
        }
        let list = commands_list(inside);
        if matches.is_empty() {
            frame.render_widget(Paragraph::new(look.messages.get("folders.empty")), list);
            return;
        }
        let lines: Vec<Line> = matches
            .into_iter()
            .enumerate()
            .skip(first_row(list, picker.selected))
            .map(|(index, (_, label))| {
                let line = Line::from(label);
                if index == picker.selected {
                    highlight(line, &look.palette)
                } else {
                    line
                }
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), list);
    }

    /// Opens the row clicked in the popup.
    pub(super) fn folder_click(
        &mut self,
        area: Rect,
        position: Position,
        mut picker: FolderPicker,
        look: &Look,
    ) -> Vec<Ask> {
        let count = self.folder_matches(&picker, look).len();
        let inside = popup_inside(commands_area(area, count.max(1)), &look.palette);
        let list = commands_list(inside);
        if let Some(index) = row(list, position, first_row(list, picker.selected), count) {
            picker.selected = index;
            self.overlay = None;
            return self.folders_key(key(KeyCode::Enter), picker, look);
        }
        Vec::new()
    }
}
