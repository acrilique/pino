// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The track table: what it shows in each cell and how cells are edited.

use super::tracks::{self, Click, Selection};
use crate::bridge::{TrackField, TrackView};
use crate::library::Library;
use crate::prefs::{self, Column, SortKey, SortOrder};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::table::{self, ColumnSort, TableDelegate, TableState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Div, Entity, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement as _, Pixels,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    Window, div, px, rgb,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The colors a track can be marked with: value, name, and how it is drawn.
pub const TRACK_COLORS: [(u8, &str, Option<u32>); 9] = [
    (0, "None", None),
    (1, "Pink", Some(0x00ff_5cb4)),
    (2, "Red", Some(0x00e0_334b)),
    (3, "Orange", Some(0x00ff_8c00)),
    (4, "Yellow", Some(0x00e5_d84e)),
    (5, "Green", Some(0x0010_b981)),
    (6, "Aqua", Some(0x0022_d3ee)),
    (7, "Blue", Some(0x003b_82f6)),
    (8, "Purple", Some(0x00a8_55f7)),
];

fn default_width(column: Column) -> f32 {
    match column {
        Column::Title => 260.,
        Column::Artist | Column::Album | Column::Tags | Column::FileName | Column::Comment => 200.,
        Column::Duration
        | Column::Bpm
        | Column::Year
        | Column::Key
        | Column::Color
        | Column::TrackNumber
        | Column::DiscNumber => 80.,
        Column::AddedAt => 220.,
        _ => 130.,
    }
}

type Table = TableState<TrackTable>;

pub struct TrackTable {
    lib: Arc<Library>,
    /// In library order.
    tracks: Vec<TrackView>,
    /// Indices into `tracks`, in display order.
    rows: Vec<usize>,
    /// Every column, in the order the user arranged them.
    column_order: Vec<Column>,
    hidden: HashSet<Column>,
    /// The columns shown: `column_order` without the hidden ones.
    columns: Vec<Column>,
    widths: HashMap<Column, f32>,
    sort: Option<(SortKey, SortOrder)>,
    selection: Selection,
    /// The cell being edited: track id and column.
    editing: Option<(String, Column)>,
    /// The text of the cell being edited.
    edit_input: Entity<InputState>,
    /// The tag being typed into a tags cell.
    tag_input: Entity<InputState>,
}

impl TrackTable {
    pub fn new(
        lib: Arc<Library>,
        tracks: Vec<TrackView>,
        edit_input: Entity<InputState>,
        tag_input: Entity<InputState>,
    ) -> Self {
        let mut table = Self {
            lib,
            tracks: Vec::new(),
            rows: Vec::new(),
            column_order: prefs::load_column_order(),
            hidden: prefs::load_hidden_columns(),
            columns: Vec::new(),
            widths: prefs::load_column_widths(),
            sort: prefs::load_sort_prefs(),
            selection: Selection::default(),
            editing: None,
            edit_input,
            tag_input,
        };
        table.update_columns();
        table.set_tracks(tracks);
        table
    }

    pub fn tracks(&self) -> &[TrackView] {
        &self.tracks
    }

    /// The ids of the selected tracks, in display order.
    #[cfg(test)]
    pub fn selected(&self) -> Vec<String> {
        self.selection.in_order(&self.order())
    }

    /// The track shown in a row.
    #[cfg(test)]
    pub fn row(&self, row_ix: usize) -> &TrackView {
        self.track(row_ix).expect("a row")
    }

    /// Replace the tracks, as after an import or a search.
    pub fn set_tracks(&mut self, tracks: Vec<TrackView>) {
        self.tracks = tracks;
        self.editing = None;
        self.resort();
    }

    fn resort(&mut self) {
        self.rows = tracks::sorted_rows(&self.tracks, self.sort);
    }

    fn update_columns(&mut self) {
        self.columns = self
            .column_order
            .iter()
            .copied()
            .filter(|column| !self.hidden.contains(column))
            .collect();
    }

    fn track(&self, row_ix: usize) -> Option<&TrackView> {
        self.tracks.get(*self.rows.get(row_ix)?)
    }

    fn track_mut(&mut self, id: &str) -> Option<&mut TrackView> {
        self.tracks.iter_mut().find(|track| track.id == id)
    }

    /// The ids of the tracks in display order.
    fn order(&self) -> Vec<&str> {
        self.rows
            .iter()
            .map(|&ix| self.tracks[ix].id.as_str())
            .collect()
    }

    fn row_of(&self, id: &str) -> Option<usize> {
        self.rows.iter().position(|&ix| self.tracks[ix].id == id)
    }

    fn is_editing(&self, id: &str, column: Column) -> bool {
        self.editing
            .as_ref()
            .is_some_and(|(editing_id, editing_column)| {
                editing_id == id && *editing_column == column
            })
    }

    // ── Columns ──────────────────────────────────────────────────────────────

    pub fn is_hidden(&self, column: Column) -> bool {
        self.hidden.contains(&column)
    }

    /// Show or hide a column. The caller refreshes the table.
    pub fn toggle_column(&mut self, column: Column) {
        if !self.hidden.remove(&column) {
            // A table with no columns could not be given any back.
            if self.columns.len() == 1 {
                return;
            }
            self.hidden.insert(column);
        }
        self.update_columns();
        prefs::save_hidden_columns(&self.hidden);
    }

    /// Remember the widths the user dragged the shown columns to.
    pub fn set_widths(&mut self, widths: &[Pixels]) {
        for (column, width) in self.columns.iter().zip(widths) {
            self.widths.insert(*column, f32::from(*width));
        }
        prefs::save_column_widths(&self.widths);
    }

    // ── Edits ────────────────────────────────────────────────────────────────

    /// Change one field of a track, here and in the library.
    fn update_field(&mut self, id: &str, field: TrackField, cx: &mut Context<Table>) {
        let Some(track) = self.track_mut(id) else {
            return;
        };
        tracks::apply_field(track, &field);
        self.resort();

        let lib = self.lib.clone();
        let id = id.to_owned();
        cx.background_spawn(async move {
            if let Err(e) = lib.update_track(&id, &field) {
                eprintln!("track update failed for {id}: {e}");
            }
        })
        .detach();
        cx.notify();
    }

    fn start_edit(
        &mut self,
        row_ix: usize,
        column: Column,
        window: &mut Window,
        cx: &mut Context<Table>,
    ) {
        let Some(track) = self.track(row_ix) else {
            return;
        };
        if self.is_editing(&track.id, column) {
            return;
        }
        let id = track.id.clone();
        let (input, text) = if column == Column::Tags {
            (self.tag_input.clone(), String::new())
        } else {
            (self.edit_input.clone(), tracks::cell_text(track, column))
        };
        // The cell being left is committed by its input losing focus.
        self.editing = Some((id, column));
        input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn cancel_edit(&mut self, cx: &mut Context<Table>) {
        self.editing = None;
        cx.notify();
    }

    /// Store what was typed into the cell being edited, and leave it.
    fn commit_edit(&mut self, cx: &mut Context<Table>) {
        let Some((id, column)) = self.editing.take() else {
            return;
        };
        let input = self.edit_input.read(cx).value();
        let field = self
            .track_mut(&id)
            .and_then(|track| tracks::parse_edit(track, column, &input));
        if let Some(field) = field {
            self.update_field(&id, field, cx);
            // The edit may have moved the row.
            if let Some(row_ix) = self.row_of(&id) {
                let table = cx.entity();
                cx.defer(move |cx| {
                    table.update(cx, |table, cx| table.scroll_to_row(row_ix, cx));
                });
            }
        }
        cx.notify();
    }

    /// React to the input of the text cell being edited.
    pub fn on_edit_input(&mut self, event: &InputEvent, cx: &mut Context<Table>) {
        if matches!(self.editing, Some((_, column)) if column != Column::Tags)
            && matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
        {
            self.commit_edit(cx);
        }
    }

    /// React to the input of the tags cell being edited.
    pub fn on_tag_input(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Table>,
    ) {
        let Some((id, Column::Tags)) = self.editing.clone() else {
            return;
        };
        let typed = self.tag_input.read(cx).value().to_string();
        match event {
            // A comma ends a tag; what follows the last one is still being typed.
            InputEvent::Change => {
                if let Some((done, rest)) = typed.rsplit_once(',') {
                    let rest = rest.trim_start().to_owned();
                    self.add_tags(&id, done, cx);
                    self.tag_input
                        .update(cx, |input, cx| input.set_value(rest, window, cx));
                }
            }
            InputEvent::PressEnter { .. } => {
                self.add_tags(&id, &typed, cx);
                self.tag_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
            }
            InputEvent::Blur => {
                self.add_tags(&id, &typed, cx);
                self.cancel_edit(cx);
            }
            InputEvent::Focus => {}
        }
    }

    fn add_tags(&mut self, id: &str, typed: &str, cx: &mut Context<Table>) {
        let Some(track) = self.track_mut(id) else {
            return;
        };
        let mut tags = track.tags.clone();
        if tracks::add_tags(&mut tags, typed) {
            self.update_field(id, TrackField::Tags(tags), cx);
        }
    }

    fn remove_tag(&mut self, id: &str, tag_ix: usize, cx: &mut Context<Table>) {
        let Some(track) = self.track_mut(id) else {
            return;
        };
        let mut tags = track.tags.clone();
        if tag_ix < tags.len() {
            tags.remove(tag_ix);
            self.update_field(id, TrackField::Tags(tags), cx);
        }
    }

    // ── Tracks and files ─────────────────────────────────────────────────────

    /// Take tracks out of the library. Their files stay on disk.
    fn remove_tracks(&mut self, ids: &[String], cx: &mut Context<Table>) {
        self.tracks.retain(|track| !ids.contains(&track.id));
        self.selection.clear();
        self.editing = None;
        self.resort();

        let lib = self.lib.clone();
        let ids = ids.to_vec();
        cx.background_spawn(async move {
            for id in ids {
                if let Err(e) = lib.delete_track(&id) {
                    eprintln!("track removal failed for {id}: {e}");
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Take one file of a track out of the library. The file stays on disk.
    fn remove_file(&mut self, id: &str, file_path: &str, cx: &mut Context<Table>) {
        let emptied = self.track_mut(id).is_some_and(|track| {
            track.files.retain(|file| file.file_path != file_path);
            track.files.is_empty()
        });
        if emptied {
            // The library drops a track with its last file, and a row left here could still be
            // edited, into a track that is gone.
            self.tracks.retain(|track| track.id != id);
            self.editing = None;
            self.resort();
        }
        let lib = self.lib.clone();
        let id = id.to_owned();
        let file_path = file_path.to_owned();
        cx.background_spawn(async move {
            if let Err(e) = lib.delete_track_file(&id, &file_path) {
                eprintln!("file removal failed for {file_path}: {e}");
            }
        })
        .detach();
        cx.notify();
    }

    /// Open the first file of each track in the system's player.
    fn play_tracks(&self, ids: &[String]) {
        for id in ids {
            let file = self
                .tracks
                .iter()
                .find(|track| &track.id == id)
                .and_then(|track| track.files.first());
            if let Some(file) = file {
                let _ = open::that(&file.file_path);
            }
        }
    }

    // ── Cells ────────────────────────────────────────────────────────────────

    fn render_text_cell(
        &self,
        row_ix: usize,
        column: Column,
        track: &TrackView,
        cx: &mut Context<Table>,
    ) -> gpui_kit::AnyElement {
        if self.is_editing(&track.id, column) {
            return div()
                .w_full()
                .capture_key_down(cx.listener(|table, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        table.delegate_mut().cancel_edit(cx);
                    }
                }))
                .child(Input::new(&self.edit_input).xsmall())
                .into_any_element();
        }
        div()
            .id((column.as_str(), row_ix))
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .child(
                div()
                    .truncate()
                    .child(SharedString::from(tracks::cell_text(track, column))),
            )
            .on_click(cx.listener(move |table, _: &ClickEvent, window, cx| {
                table.delegate_mut().start_edit(row_ix, column, window, cx);
            }))
            .into_any_element()
    }

    fn render_formats_cell(track: &TrackView, cx: &mut Context<Table>) -> gpui_kit::AnyElement {
        let table = cx.entity();
        h_flex()
            .h_full()
            .gap_1()
            .children(track.files.iter().enumerate().map(|(file_ix, file)| {
                let table = table.clone();
                let id = track.id.clone();
                let file_path = file.file_path.clone();
                let label = SharedString::from(format!("Remove {} file", file.format));
                div()
                    .id(("format", file_ix))
                    .test_support()
                    .child(
                        Tag::secondary()
                            .small()
                            .child(SharedString::from(file.format.clone())),
                    )
                    .context_menu(move |menu, _, _| {
                        let table = table.clone();
                        let id = id.clone();
                        let file_path = file_path.clone();
                        menu.item(PopupMenuItem::new(label.clone()).danger().on_click(
                            move |_, _, cx| {
                                table.update(cx, |table, cx| {
                                    table.delegate_mut().remove_file(&id, &file_path, cx);
                                });
                            },
                        ))
                    })
            }))
            .into_any_element()
    }

    fn render_rating_cell(
        row_ix: usize,
        track: &TrackView,
        cx: &mut Context<Table>,
    ) -> gpui_kit::AnyElement {
        let rating = track.rating;
        let id = track.id.clone();
        h_flex()
            .children((1..=5u8).map(|star| {
                let id = id.clone();
                div()
                    .id(("star", row_ix * 5 + usize::from(star)))
                    .test_support()
                    .cursor_pointer()
                    .text_color(if star <= rating {
                        cx.theme().primary
                    } else {
                        cx.theme().border
                    })
                    .child("★")
                    .on_click(cx.listener(move |table, _: &ClickEvent, _, cx| {
                        // Clicking the current rating clears it.
                        let value = if star == rating { 0 } else { star };
                        table
                            .delegate_mut()
                            .update_field(&id, TrackField::Rating(value), cx);
                    }))
            }))
            .into_any_element()
    }

    fn render_color_cell(
        row_ix: usize,
        track: &TrackView,
        cx: &mut Context<Table>,
    ) -> gpui_kit::AnyElement {
        let table = cx.entity();
        let current = track.color;
        let id = track.id.clone();
        let border = cx.theme().border;
        Button::new(("color", row_ix))
            .ghost()
            .xsmall()
            .child(color_swatch(current, border))
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                TRACK_COLORS.iter().fold(menu, |menu, &(value, name, _)| {
                    let table = table.clone();
                    let id = id.clone();
                    menu.item(
                        PopupMenuItem::element(move |_, _| {
                            h_flex()
                                .gap_2()
                                .child(color_swatch(value, border))
                                .child(name)
                        })
                        .checked(value == current)
                        .on_click(move |_, _, cx| {
                            if value != current {
                                table.update(cx, |table, cx| {
                                    table.delegate_mut().update_field(
                                        &id,
                                        TrackField::Color(value),
                                        cx,
                                    );
                                });
                            }
                        }),
                    )
                })
            })
            .into_any_element()
    }

    fn render_tags_cell(
        &self,
        row_ix: usize,
        track: &TrackView,
        cx: &mut Context<Table>,
    ) -> gpui_kit::AnyElement {
        let editing = self.is_editing(&track.id, Column::Tags);
        let id = track.id.clone();
        let chips = track.tags.iter().enumerate().map(|(tag_ix, tag)| {
            let id = track.id.clone();
            Tag::secondary()
                .small()
                .child(SharedString::from(tag.clone()))
                .when(editing, |chip| {
                    chip.child(
                        div()
                            .id(("remove-tag", tag_ix))
                            .ml_1()
                            .cursor_pointer()
                            .child("×")
                            // On mouse down, and kept from the table: a click would first take
                            // focus from the input, which ends the edit.
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |table, _: &MouseDownEvent, window, cx| {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                    table.delegate_mut().remove_tag(&id, tag_ix, cx);
                                }),
                            ),
                    )
                })
        });

        if editing {
            let last_tag = track.tags.len().checked_sub(1);
            let tag_input = self.tag_input.clone();
            return h_flex()
                .w_full()
                .gap_1()
                .capture_key_down(cx.listener(move |table, event: &KeyDownEvent, _, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => {
                            cx.stop_propagation();
                            table.delegate_mut().cancel_edit(cx);
                        }
                        // Backspace with nothing typed takes the last tag off.
                        "backspace" if tag_input.read(cx).value().is_empty() => {
                            if let Some(tag_ix) = last_tag {
                                table.delegate_mut().remove_tag(&id, tag_ix, cx);
                            }
                        }
                        _ => {}
                    }
                }))
                .children(chips)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(60.))
                        .child(Input::new(&self.tag_input).xsmall()),
                )
                .into_any_element();
        }
        h_flex()
            .id(("tags", row_ix))
            .test_support()
            .size_full()
            .gap_1()
            .overflow_hidden()
            .children(chips)
            .on_click(cx.listener(move |table, _: &ClickEvent, window, cx| {
                table
                    .delegate_mut()
                    .start_edit(row_ix, Column::Tags, window, cx);
            }))
            .into_any_element()
    }
}

/// A dot in a track color, or an empty ring for no color.
fn color_swatch(value: u8, border: Hsla) -> Div {
    let color = TRACK_COLORS
        .iter()
        .find(|(color, _, _)| *color == value)
        .and_then(|(_, _, hex)| *hex);
    div()
        .size_3()
        .flex_shrink_0()
        .rounded_full()
        .border_1()
        .border_color(border)
        .when_some(color, |swatch, hex| {
            swatch.bg(rgb(hex)).border_color(rgb(hex))
        })
}

impl TableDelegate for TrackTable {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> table::Column {
        let column = self.columns[col_ix];
        let width = self
            .widths
            .get(&column)
            .copied()
            .unwrap_or_else(|| default_width(column));
        let definition = table::Column::new(column.as_str(), column.label())
            .width(px(width))
            .min_width(px(50.));
        match (column.sort_key(), self.sort) {
            (None, _) => definition,
            (Some(key), Some((sorted, SortOrder::Asc))) if key == sorted => definition.ascending(),
            (Some(key), Some((sorted, SortOrder::Desc))) if key == sorted => {
                definition.descending()
            }
            (Some(_), _) => definition.sortable(),
        }
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _: &mut Window,
        _: &mut Context<Table>,
    ) {
        let Some(key) = self
            .columns
            .get(col_ix)
            .and_then(|column| column.sort_key())
        else {
            return;
        };
        self.sort = match sort {
            ColumnSort::Ascending => Some((key, SortOrder::Asc)),
            ColumnSort::Descending => Some((key, SortOrder::Desc)),
            // Back to library order.
            ColumnSort::Default => None,
        };
        self.resort();
        prefs::save_sort_prefs(self.sort);
    }

    fn move_column(&mut self, col_ix: usize, to_ix: usize, _: &mut Window, _: &mut Context<Table>) {
        if col_ix >= self.columns.len() || to_ix >= self.columns.len() {
            return;
        }
        let column = self.columns.remove(col_ix);
        self.columns.insert(to_ix, column);
        // The hidden columns go after the shown ones, in the order they had.
        let hidden: Vec<Column> = self
            .column_order
            .iter()
            .copied()
            .filter(|column| self.hidden.contains(column))
            .collect();
        self.column_order = self.columns.iter().copied().chain(hidden).collect();
        prefs::save_column_order(&self.column_order);
    }

    /// The heading, with the list of columns to show or hide on right click.
    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<Table>,
    ) -> impl IntoElement {
        let table = cx.entity();
        div()
            .id(("heading", col_ix))
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .child(self.columns[col_ix].label())
            .context_menu(move |menu, _, cx| {
                Column::ALL.iter().fold(menu, |menu, &column| {
                    let shown = !table.read(cx).delegate().is_hidden(column);
                    let table = table.clone();
                    menu.item(PopupMenuItem::new(column.label()).checked(shown).on_click(
                        move |_, _, cx| {
                            table.update(cx, |table, cx| {
                                table.delegate_mut().toggle_column(column);
                                table.refresh(cx);
                            });
                        },
                    ))
                })
            })
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        cx: &mut Context<Table>,
    ) -> Stateful<Div> {
        let selected = self
            .track(row_ix)
            .is_some_and(|track| self.selection.contains(&track.id));
        div()
            .id(("row", row_ix))
            // Drawn over the row, not as its background: the table gives a hovered row a
            // background of its own, which would hide the selection under the pointer.
            .when(selected, |row| {
                row.relative()
                    .child(div().absolute().inset_0().bg(cx.theme().table_active))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |table, event: &MouseDownEvent, _, cx| {
                    let click = if event.modifiers.shift {
                        Click::Range
                    } else if event.modifiers.secondary(cx) {
                        Click::Toggle
                    } else {
                        Click::Plain
                    };
                    let delegate = table.delegate_mut();
                    let order: Vec<String> =
                        delegate.order().iter().map(|&id| id.to_owned()).collect();
                    let order: Vec<&str> = order.iter().map(String::as_str).collect();
                    delegate.selection.click(&order, row_ix, click);
                    cx.notify();
                }),
            )
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<Table>,
    ) -> PopupMenu {
        let order: Vec<String> = self.order().iter().map(|&id| id.to_owned()).collect();
        let order: Vec<&str> = order.iter().map(String::as_str).collect();
        self.selection.click(&order, row_ix, Click::Context);
        let ids = self.selection.in_order(&order);
        cx.notify();

        let (play, remove) = if ids.len() == 1 {
            ("Play track".to_owned(), "Remove track".to_owned())
        } else {
            (
                format!("Play {} tracks", ids.len()),
                format!("Remove {} tracks", ids.len()),
            )
        };
        let table = cx.entity();
        menu.item(PopupMenuItem::new(play).on_click({
            let table = table.clone();
            let ids = ids.clone();
            move |_, _, cx| table.read(cx).delegate().play_tracks(&ids)
        }))
        .item(
            PopupMenuItem::new(remove)
                .danger()
                .on_click(move |_, _, cx| {
                    table.update(cx, |table, cx| {
                        table.delegate_mut().remove_tracks(&ids, cx);
                    });
                }),
        )
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<Table>,
    ) -> impl IntoElement {
        let (Some(track), Some(&column)) = (self.track(row_ix), self.columns.get(col_ix)) else {
            return div().into_any_element();
        };
        match column {
            Column::Formats => Self::render_formats_cell(track, cx),
            Column::Rating => Self::render_rating_cell(row_ix, track, cx),
            Column::Color => Self::render_color_cell(row_ix, track, cx),
            Column::Tags => self.render_tags_cell(row_ix, track, cx),
            column if tracks::is_text_editable(column) => {
                self.render_text_cell(row_ix, column, track, cx)
            }
            column => div()
                .truncate()
                .child(SharedString::from(tracks::cell_text(track, column)))
                .into_any_element(),
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        let track = self.track(row_ix)?;
        Some(tracks::cell_text(track, *self.columns.get(col_ix)?).into())
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<Table>) -> impl IntoElement {
        h_flex()
            .size_full()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child("No tracks. Import a folder or some files to get started.")
    }
}
