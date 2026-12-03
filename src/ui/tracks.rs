// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! What the track table does with its tracks, kept apart from how it draws them: sorting,
//! selecting, and turning what the user typed in a cell into an edit.

use crate::bridge::{TrackField, TrackView};
use crate::prefs::{Column, SortOrder};
use std::cmp::Ordering;
use std::collections::HashSet;

pub fn file_basename(path: &str) -> &str {
    std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
}

pub fn format_duration(secs: u16) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn first_file_name(track: &TrackView) -> &str {
    track
        .files
        .first()
        .map_or("", |file| file_basename(&file.file_path))
}

fn compare(a: &TrackView, b: &TrackView, key: Column) -> Ordering {
    let text = |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase());
    match key {
        Column::Title => text(&a.title, &b.title),
        Column::Artist => text(&a.artist, &b.artist),
        Column::Album => text(&a.album, &b.album),
        Column::Formats => Ordering::Equal,
        Column::Duration => a.duration_secs.cmp(&b.duration_secs),
        Column::Genre => text(&a.genre, &b.genre),
        Column::Composer => text(&a.composer, &b.composer),
        Column::Label => text(&a.label, &b.label),
        Column::Remixer => text(&a.remixer, &b.remixer),
        Column::Key => text(&a.key, &b.key),
        Column::Comment => text(&a.comment, &b.comment),
        Column::Isrc => a.isrc.cmp(&b.isrc),
        Column::Lyricist => text(&a.lyricist, &b.lyricist),
        Column::MixName => text(&a.mix_name, &b.mix_name),
        Column::ReleaseDate => a.release_date.cmp(&b.release_date),
        Column::Bpm => a.tempo.total_cmp(&b.tempo),
        Column::Year => a.year.cmp(&b.year),
        Column::TrackNumber => a.track_number.cmp(&b.track_number),
        Column::DiscNumber => a.disc_number.cmp(&b.disc_number),
        Column::Rating => a.rating.cmp(&b.rating),
        Column::Color => a.color.cmp(&b.color),
        Column::AddedAt => a.added_at.cmp(&b.added_at),
        Column::FileName => text(first_file_name(a), first_file_name(b)),
        Column::Tags => text(&a.tags.join(", "), &b.tags.join(", ")),
    }
}

/// The indices of `tracks` in display order: sorted by `sort`, or as they are when `None`.
pub fn sorted_rows(tracks: &[TrackView], sort: Option<(Column, SortOrder)>) -> Vec<usize> {
    let mut rows: Vec<usize> = (0..tracks.len()).collect();
    if let Some((key, order)) = sort {
        // Stable, so tracks that compare equal keep their library order.
        rows.sort_by(|&a, &b| {
            let ordering = compare(&tracks[a], &tracks[b], key);
            match order {
                SortOrder::Asc => ordering,
                SortOrder::Desc => ordering.reverse(),
            }
        });
    }
    rows
}

/// Whether a column's cells are edited as text.
pub fn is_text_editable(column: Column) -> bool {
    !matches!(
        column,
        Column::Formats
            | Column::Duration
            | Column::Rating
            | Column::Color
            | Column::AddedAt
            | Column::FileName
            | Column::Tags
    )
}

fn number_text<T: PartialEq + Default + ToString>(value: &T) -> String {
    if *value == T::default() {
        String::new()
    } else {
        value.to_string()
    }
}

/// The text a cell shows, and the text an edit of it starts from.
pub fn cell_text(track: &TrackView, column: Column) -> String {
    match column {
        Column::Title => track.title.clone(),
        Column::Artist => track.artist.clone(),
        Column::Album => track.album.clone(),
        Column::Formats => track
            .files
            .iter()
            .map(|file| file.format.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        Column::Duration => format_duration(track.duration_secs),
        Column::Genre => track.genre.clone(),
        Column::Composer => track.composer.clone(),
        Column::Label => track.label.clone(),
        Column::Remixer => track.remixer.clone(),
        Column::Key => track.key.clone(),
        Column::Comment => track.comment.clone(),
        Column::Isrc => track.isrc.clone(),
        Column::Lyricist => track.lyricist.clone(),
        Column::MixName => track.mix_name.clone(),
        Column::ReleaseDate => track.release_date.clone(),
        Column::Bpm => {
            if track.tempo == 0.0 {
                String::new()
            } else {
                track.tempo.to_string()
            }
        }
        Column::Year => number_text(&track.year),
        Column::TrackNumber => number_text(&track.track_number),
        Column::DiscNumber => number_text(&track.disc_number),
        Column::Rating => number_text(&track.rating),
        Column::Color => number_text(&track.color),
        Column::AddedAt => track.added_at.clone(),
        Column::FileName => first_file_name(track).to_owned(),
        Column::Tags => track.tags.join(", "),
    }
}

/// The edit that typing `input` into `column` of `track` makes. `None` when it changes nothing,
/// when the column is not edited as text, or when `input` is not a value the column takes (an
/// emptied number column clears it).
pub fn parse_edit(track: &TrackView, column: Column, input: &str) -> Option<TrackField> {
    /// An emptied number cell clears the number.
    fn number<T: std::str::FromStr + Default>(input: &str) -> Option<T> {
        if input.is_empty() {
            Some(T::default())
        } else {
            input.parse().ok()
        }
    }

    let input = input.trim();
    if !is_text_editable(column) || input == cell_text(track, column).trim() {
        return None;
    }
    let text = || input.to_owned();
    Some(match column {
        Column::Title => TrackField::Title(text()),
        Column::Artist => TrackField::Artist(text()),
        Column::Album => TrackField::Album(text()),
        Column::Genre => TrackField::Genre(text()),
        Column::Composer => TrackField::Composer(text()),
        Column::Label => TrackField::Label(text()),
        Column::Remixer => TrackField::Remixer(text()),
        Column::Key => TrackField::Key(text()),
        Column::Comment => TrackField::Comment(text()),
        Column::Isrc => TrackField::Isrc(text()),
        Column::Lyricist => TrackField::Lyricist(text()),
        Column::MixName => TrackField::MixName(text()),
        Column::ReleaseDate => TrackField::ReleaseDate(text()),
        Column::Bpm => {
            let tempo: f32 = number(input)?;
            if !tempo.is_finite() || tempo < 0.0 {
                return None;
            }
            TrackField::Tempo(tempo)
        }
        Column::Year => TrackField::Year(number(input)?),
        Column::TrackNumber => TrackField::TrackNumber(number(input)?),
        Column::DiscNumber => TrackField::DiscNumber(number(input)?),
        Column::Formats
        | Column::Duration
        | Column::Rating
        | Column::Color
        | Column::AddedAt
        | Column::FileName
        | Column::Tags => return None,
    })
}

/// Apply an edit to the track the table shows, as the library will store it.
pub fn apply_field(track: &mut TrackView, field: &TrackField) {
    match field {
        TrackField::Title(v) => track.title.clone_from(v),
        TrackField::Artist(v) => track.artist.clone_from(v),
        TrackField::Album(v) => track.album.clone_from(v),
        TrackField::Genre(v) => track.genre.clone_from(v),
        TrackField::Composer(v) => track.composer.clone_from(v),
        TrackField::Label(v) => track.label.clone_from(v),
        TrackField::Remixer(v) => track.remixer.clone_from(v),
        TrackField::Key(v) => track.key.clone_from(v),
        TrackField::Comment(v) => track.comment.clone_from(v),
        TrackField::Isrc(v) => track.isrc.clone_from(v),
        TrackField::Lyricist(v) => track.lyricist.clone_from(v),
        TrackField::MixName(v) => track.mix_name.clone_from(v),
        TrackField::ReleaseDate(v) => track.release_date.clone_from(v),
        TrackField::Tempo(v) => track.tempo = *v,
        TrackField::Year(v) => track.year = *v,
        TrackField::TrackNumber(v) => track.track_number = *v,
        TrackField::DiscNumber(v) => track.disc_number = *v,
        TrackField::Rating(v) => track.rating = *v,
        TrackField::Color(v) => track.color = *v,
        TrackField::Tags(v) => track.tags.clone_from(v),
    }
}

/// Add what was typed into a tag editor to `tags`: one tag, or several separated by commas.
/// Returns whether `tags` changed.
pub fn add_tags(tags: &mut Vec<String>, input: &str) -> bool {
    let mut changed = false;
    for tag in input.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !tags.iter().any(|existing| existing == tag) {
            tags.push(tag.to_owned());
            changed = true;
        }
    }
    changed
}

/// How a click on a row changes the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    /// Select only the row.
    Plain,
    /// Ctrl/Cmd: add the row to the selection, or take it out.
    Toggle,
    /// Shift: add every row from the last clicked one to this one.
    Range,
    /// Right button: keep a selection that holds the row, otherwise select only the row.
    Context,
}

/// The selected tracks, by id.
#[derive(Debug, Default)]
pub struct Selection {
    ids: HashSet<String>,
    /// The row a range selection starts from.
    anchor: Option<String>,
}

impl Selection {
    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    pub fn clear(&mut self) {
        self.ids.clear();
        self.anchor = None;
    }

    /// Apply a click on the row `row` of `order`, the ids of the rows as displayed.
    pub fn click(&mut self, order: &[&str], row: usize, click: Click) {
        let Some(&id) = order.get(row) else {
            return;
        };
        match click {
            Click::Plain => self.select_only(id),
            Click::Context => {
                if !self.ids.contains(id) {
                    self.select_only(id);
                }
            }
            Click::Toggle => {
                if !self.ids.remove(id) {
                    self.ids.insert(id.to_owned());
                }
                self.anchor = Some(id.to_owned());
            }
            Click::Range => {
                let anchor = self
                    .anchor
                    .as_deref()
                    .and_then(|anchor| order.iter().position(|&id| id == anchor))
                    .unwrap_or(0);
                let (start, end) = (anchor.min(row), anchor.max(row));
                self.ids
                    .extend(order[start..=end].iter().map(|&id| id.to_owned()));
            }
        }
    }

    fn select_only(&mut self, id: &str) {
        self.ids.clear();
        self.ids.insert(id.to_owned());
        self.anchor = Some(id.to_owned());
    }

    /// The selected ids, in the order the rows are displayed.
    pub fn in_order(&self, order: &[&str]) -> Vec<String> {
        order
            .iter()
            .filter(|id| self.ids.contains(**id))
            .map(|&id| id.to_owned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::TrackFileView;

    fn track(title: &str, tempo: f32) -> TrackView {
        TrackView {
            id: title.to_owned(),
            title: title.to_owned(),
            tempo,
            ..TrackView::default()
        }
    }

    #[test]
    fn rows_follow_the_sort() {
        let tracks = [track("b", 120.0), track("C", 100.0), track("a", 140.0)];
        assert_eq!(sorted_rows(&tracks, None), [0, 1, 2]);
        let by = |key, order| sorted_rows(&tracks, Some((key, order)));
        // Case does not matter.
        assert_eq!(by(Column::Title, SortOrder::Asc), [2, 0, 1]);
        assert_eq!(by(Column::Title, SortOrder::Desc), [1, 0, 2]);
        assert_eq!(by(Column::Bpm, SortOrder::Asc), [1, 0, 2]);
    }

    #[test]
    fn file_name_sorts_by_basename() {
        let with_file = |path: &str| TrackView {
            files: vec![TrackFileView {
                file_path: path.to_owned(),
                ..TrackFileView::default()
            }],
            ..TrackView::default()
        };
        let tracks = [with_file("/a/zebra.mp3"), with_file("/z/apple.mp3")];
        assert_eq!(
            sorted_rows(&tracks, Some((Column::FileName, SortOrder::Asc))),
            [1, 0]
        );
    }

    #[test]
    fn edits_parse_by_column() {
        let t = track("Song", 120.0);
        assert_eq!(
            parse_edit(&t, Column::Title, " New "),
            Some(TrackField::Title("New".to_owned()))
        );
        // Nothing changed: no edit.
        assert_eq!(parse_edit(&t, Column::Title, "Song "), None);
        assert_eq!(parse_edit(&t, Column::Bpm, "120"), None);

        assert_eq!(
            parse_edit(&t, Column::Bpm, "128.5"),
            Some(TrackField::Tempo(128.5))
        );
        assert_eq!(
            parse_edit(&t, Column::Bpm, ""),
            Some(TrackField::Tempo(0.0))
        );
        assert_eq!(parse_edit(&t, Column::Bpm, "fast"), None);
        assert_eq!(parse_edit(&t, Column::Bpm, "-3"), None);
        assert_eq!(
            parse_edit(&t, Column::Year, "1999"),
            Some(TrackField::Year(1999))
        );
        assert_eq!(parse_edit(&t, Column::Year, "99999"), None);
        // Not edited as text.
        assert_eq!(parse_edit(&t, Column::Duration, "3:00"), None);
        assert_eq!(parse_edit(&t, Column::AddedAt, "2020"), None);
    }

    #[test]
    fn an_edit_shows_in_the_cell() {
        let mut t = track("Song", 0.0);
        for (column, input) in [
            (Column::Artist, "Someone"),
            (Column::Bpm, "128.5"),
            (Column::TrackNumber, "7"),
        ] {
            let field = parse_edit(&t, column, input).unwrap();
            apply_field(&mut t, &field);
            assert_eq!(cell_text(&t, column), input);
        }
        assert_eq!(cell_text(&track("x", 0.0), Column::Bpm), "");
    }

    #[test]
    fn tags_are_added_once() {
        let mut tags = vec!["peak".to_owned()];
        assert!(add_tags(&mut tags, "vocal, peak ,  , closer"));
        assert_eq!(tags, ["peak", "vocal", "closer"]);
        assert!(!add_tags(&mut tags, "peak"));
        assert!(!add_tags(&mut tags, " , "));
    }

    #[test]
    fn clicks_select_rows() {
        let order = ["a", "b", "c", "d", "e"];
        let mut selection = Selection::default();
        let selected = |s: &Selection| s.in_order(&order);

        selection.click(&order, 1, Click::Plain);
        assert_eq!(selected(&selection), ["b"]);

        selection.click(&order, 3, Click::Range);
        assert_eq!(selected(&selection), ["b", "c", "d"]);

        selection.click(&order, 2, Click::Toggle);
        assert_eq!(selected(&selection), ["b", "d"]);
        selection.click(&order, 4, Click::Toggle);
        assert_eq!(selected(&selection), ["b", "d", "e"]);

        // A right click inside the selection keeps it; outside, it replaces it.
        selection.click(&order, 3, Click::Context);
        assert_eq!(selected(&selection), ["b", "d", "e"]);
        selection.click(&order, 0, Click::Context);
        assert_eq!(selected(&selection), ["a"]);

        // A range upwards, from the last clicked row.
        selection.click(&order, 3, Click::Plain);
        selection.click(&order, 1, Click::Range);
        assert_eq!(selected(&selection), ["b", "c", "d"]);

        selection.click(&order, 9, Click::Plain);
        assert_eq!(selected(&selection), ["b", "c", "d"]);
        selection.clear();
        assert_eq!(selected(&selection), Vec::<String>::new());
    }
}
