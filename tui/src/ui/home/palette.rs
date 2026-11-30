//! Searches and dispatches the main screen's shortcuts, commands and destinations.

use std::cmp::Reverse;

use ratatui::layout::Position;

use super::folders::List;
use super::{
    Ask, COMMANDS, Focus, FolderPicker, Frame, HELP, Home, Input, KeyCode, KeyEvent, KeyModifiers,
    Line, Look, Overlay, Paragraph, Rect, Side, Span, Stylize, Uuid, centered, field, first_row,
    popup,
};
use crate::ui::mouse::row;
use crate::ui::widgets::{popup_inside, visible_name};

/// The height available to group headings and results.
const PAGE: u16 = 10;

/// The filter and selected result in the command palette.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandPalette {
    filter: Input,
    selected: usize,
}

impl CommandPalette {
    /// Inserts pasted text and resets the selection.
    pub(super) fn paste(&mut self, text: &str) {
        self.filter.insert(text);
        self.selected = 0;
    }
}

/// The panel that owns a shortcut.
#[derive(Clone, Copy)]
enum Scope {
    Global,
    Sites,
    Explorer,
}

/// An existing action addressed by a palette result.
enum Target {
    Shortcut(Scope, KeyEvent),
    Command(&'static str),
    Site(Uuid),
    Folder(List, usize),
}

/// The visible label and the action it represents.
struct Item {
    label: String,
    keys: &'static str,
    target: Target,
}

/// The score and character positions of a subsequence match.
struct Match {
    score: usize,
    positions: Vec<usize>,
}

impl Match {
    /// Matches characters in order, rewarding consecutive hits and word starts.
    fn find(label: &str, query: &str) -> Option<Self> {
        let Some(first) = query.chars().next() else {
            return Some(Self {
                score: 0,
                positions: Vec::new(),
            });
        };
        let mut word_start = true;
        let mut letters = Vec::new();
        for (index, character) in label.chars().enumerate() {
            for lower in character.to_lowercase() {
                letters.push((index, lower, word_start));
            }
            word_start = !character.is_alphanumeric();
        }
        letters
            .iter()
            .enumerate()
            .filter(|(_, (_, letter, _))| *letter == first)
            .filter_map(|(start, _)| Self::from_start(&letters[start..], query))
            .max_by_key(|found| (found.score, Reverse(found.positions[0])))
    }

    /// Scores one alignment beginning at a matching character.
    fn from_start(letters: &[(usize, char, bool)], query: &str) -> Option<Self> {
        let mut wanted = query.chars().peekable();
        let mut positions = Vec::new();
        let mut score = 0;
        for &(index, letter, word_start) in letters {
            if wanted.next_if_eq(&letter).is_some() && positions.last() != Some(&index) {
                score += usize::from(word_start) * 3;
                score += usize::from(positions.last().is_some_and(|last| last + 1 == index)) * 4;
                positions.push(index);
            }
            if wanted.peek().is_none() {
                return Some(Self { score, positions });
            }
        }
        None
    }
}

/// Rows in drawing order, with headings excluded from keyboard selection.
enum Row {
    Heading(&'static str),
    Result(Item, Match),
}

/// Adds a group's matches in score order, omitting empty headings.
fn append_group(rows: &mut Vec<Row>, label: &'static str, items: Vec<Item>, query: &str) {
    let mut matches: Vec<_> = items
        .into_iter()
        .filter_map(|item| Match::find(&item.label, query).map(|found| (item, found)))
        .collect();
    if !matches.is_empty() {
        matches.sort_by_key(|(_, found)| Reverse(found.score));
        rows.push(Row::Heading(label));
        rows.extend(
            matches
                .into_iter()
                .map(|(item, found)| Row::Result(item, found)),
        );
    }
}

/// The centered popup with a three-row input above one page of results.
fn bounds(screen: Rect) -> Rect {
    centered(screen, 66, PAGE + 5)
}

/// Splits the popup interior into the search field and the clickable list.
fn layout(inside: Rect) -> (Rect, Rect) {
    (
        Rect {
            height: 3,
            ..inside
        },
        Rect::new(inside.x, inside.y + 3, inside.width, inside.height - 3),
    )
}

/// Finds the selected result's display row, keeping headings out of the selection index.
fn selected_row(rows: &[Row], selected: usize) -> usize {
    rows.iter()
        .enumerate()
        .filter(|(_, entry)| matches!(entry, Row::Result(..)))
        .nth(selected)
        .map_or(0, |(index, _)| index)
}

impl Home {
    /// Opens the palette for its shortcut when the focused panel accepts it.
    pub(super) fn open_palette(&mut self, key: KeyEvent) -> bool {
        if key.code != KeyCode::Char('k')
            || !key.modifiers.contains(KeyModifiers::CONTROL)
            || self
                .focused_side()
                .is_some_and(|side| self.panel(side).captures())
        {
            return false;
        }
        self.overlay = Some(Overlay::Palette(CommandPalette::default()));
        true
    }

    /// Resolves the shortcuts shown in Help, retaining the panel that owns each key.
    fn palette_actions(look: &Look) -> Vec<Item> {
        let mut items = Vec::new();
        for ((group, shortcuts), scope) in
            HELP.into_iter()
                .zip([Scope::Global, Scope::Sites, Scope::Explorer])
        {
            for &(keys, message, action) in shortcuts {
                if let Some(action) = action {
                    let mut label = look.messages.get(message);
                    if message == "help.move" {
                        label = format!("{label} ({})", look.messages.get(group));
                    }
                    items.push(Item {
                        label,
                        keys,
                        target: Target::Shortcut(scope, action),
                    });
                }
            }
        }
        items
    }

    /// Builds the grouped results from the current workspace and account.
    fn palette_rows(&self, query: &str, look: &Look) -> Vec<Row> {
        let mut rows = Vec::new();
        let query: String = query.chars().flat_map(char::to_lowercase).collect();
        append_group(
            &mut rows,
            "palette.actions",
            Self::palette_actions(look),
            &query,
        );
        let commands = COMMANDS
            .into_iter()
            .map(|name| Item {
                label: format!("/{name}"),
                keys: "",
                target: Target::Command(name),
            })
            .collect();
        append_group(&mut rows, "palette.commands", commands, &query);
        let sites = self
            .sites
            .iter()
            .map(|site| Item {
                label: visible_name(&self.site_label(site)),
                keys: "",
                target: Target::Site(site.id),
            })
            .collect();
        append_group(&mut rows, "palette.sites", sites, &query);
        for (heading, lists) in [
            ("folders.bookmarks", &[List::Bookmarks][..]),
            (
                "folders.recent",
                &[List::Recent(Side::Left), List::Recent(Side::Right)][..],
            ),
        ] {
            let folders = lists
                .iter()
                .flat_map(|&list| {
                    self.folder_list(list)
                        .iter()
                        .enumerate()
                        .map(move |(index, folder)| Item {
                            label: Self::folder_label(folder, look),
                            keys: "",
                            target: Target::Folder(list, index),
                        })
                })
                .collect();
            append_group(&mut rows, heading, folders, &query);
        }
        rows
    }

    /// Updates the filter or selection, or dispatches the chosen result.
    pub(super) fn palette_key(
        &mut self,
        key: KeyEvent,
        mut picker: CommandPalette,
        look: &mut Look,
    ) -> Vec<Ask> {
        let rows = self.palette_rows(picker.filter.value(), look);
        let last = rows
            .iter()
            .filter(|entry| matches!(entry, Row::Result(..)))
            .count()
            .saturating_sub(1);
        picker.selected = picker.selected.min(last);
        match key.code {
            KeyCode::Esc => return Vec::new(),
            KeyCode::Enter => {
                if let Some(Row::Result(item, _)) = rows.get(selected_row(&rows, picker.selected)) {
                    return self.run_palette(&item.target, look);
                }
            }
            KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
            KeyCode::Down => picker.selected = (picker.selected + 1).min(last),
            KeyCode::PageUp => picker.selected = picker.selected.saturating_sub(usize::from(PAGE)),
            KeyCode::PageDown => picker.selected = (picker.selected + usize::from(PAGE)).min(last),
            _ => {
                if picker.filter.handle(key) {
                    picker.selected = 0;
                }
            }
        }
        self.overlay = Some(Overlay::Palette(picker));
        Vec::new()
    }

    /// Reuses the same shortcut handlers, command runner and destination openers.
    fn run_palette(&mut self, target: &Target, look: &mut Look) -> Vec<Ask> {
        self.overlay = None;
        match *target {
            Target::Shortcut(scope, key) => {
                match scope {
                    Scope::Global => {}
                    Scope::Sites => {
                        self.sites_shown = true;
                        self.focus = Focus::Sites;
                    }
                    Scope::Explorer => self.focus = Self::focus_of(self.last),
                }
                self.key(key, look)
            }
            Target::Command(name) => self.run(name, "", look),
            Target::Site(id) => self.open_site(id, None),
            Target::Folder(list, index) => self.open_folder(FolderPicker::new(list), index, look),
        }
    }

    /// Draws the search field and the currently visible results.
    pub(super) fn render_palette(&self, frame: &mut Frame, picker: &CommandPalette, look: &Look) {
        let inside = popup(
            frame,
            bounds(frame.area()),
            &look.messages.get("palette.title"),
            &look.messages.get("palette.keys"),
            &look.palette,
        );
        let (search, list) = layout(inside);
        field(
            frame,
            search,
            &look.palette,
            &look.messages.get("palette.search"),
            &picker.filter,
            true,
        );
        let rows = self.palette_rows(picker.filter.value(), look);
        if rows.is_empty() {
            frame.render_widget(Paragraph::new(look.messages.get("palette.empty")), list);
            return;
        }
        let selected = selected_row(&rows, picker.selected);
        let lines: Vec<_> = rows
            .into_iter()
            .enumerate()
            .skip(first_row(list, selected))
            .take(usize::from(list.height))
            .map(|(index, row)| match row {
                Row::Heading(label) => Line::from(look.messages.get(label)).bold(),
                Row::Result(item, found) => result_line(&item, &found, index == selected, look),
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), list);
    }

    /// Runs the pointed result if the click hit a visible item.
    pub(super) fn palette_click(
        &mut self,
        area: Rect,
        position: Position,
        picker: &CommandPalette,
        look: &mut Look,
    ) -> Vec<Ask> {
        let (_, list) = layout(popup_inside(bounds(area), &look.palette));
        let rows = self.palette_rows(picker.filter.value(), look);
        let first = first_row(list, selected_row(&rows, picker.selected));
        match row(list, position, first, rows.len()).map(|index| &rows[index]) {
            Some(Row::Result(item, _)) => self.run_palette(&item.target, look),
            _ => Vec::new(),
        }
    }
}

/// Marks selection with a pointer and highlights the characters that matched.
fn result_line(item: &Item, found: &Match, selected: bool, look: &Look) -> Line<'static> {
    let palette = &look.palette;
    let mut positions = found.positions.iter().copied().peekable();
    let prefix = if selected { "› " } else { "  " };
    let mut spans = vec![Span::raw(prefix).bold()];
    let mut start = 0;
    let mut matched = positions.peek() == Some(&0);
    for (index, (offset, _)) in item.label.char_indices().enumerate() {
        let hit = positions.next_if_eq(&index).is_some();
        if hit != matched {
            spans.push(label_span(&item.label[start..offset], matched, look));
            start = offset;
            matched = hit;
        }
    }
    spans.push(label_span(&item.label[start..], matched, look));
    spans.push(Span::raw(format!("  {}", item.keys)).fg(palette.muted));
    Line::from(spans).bg(if selected {
        palette.raised
    } else {
        palette.surface
    })
}

/// Paints one run of matching or ordinary characters.
fn label_span(text: &str, matched: bool, look: &Look) -> Span<'static> {
    let span = Span::raw(text.to_owned());
    if matched {
        span.fg(look.palette.accent_text).underlined()
    } else {
        span
    }
}
