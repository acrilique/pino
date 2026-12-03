// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::paths;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

const PREFS_FILE: &str = "prefs.toml";

// ── Serialized prefs ──────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Default)]
struct Prefs {
    #[serde(rename = "sortKey", default)]
    sort_key: String,
    #[serde(rename = "sortOrder", default)]
    sort_order: String,
    /// Column id → width in pixels.
    #[serde(rename = "columnWidths", default)]
    column_widths: BTreeMap<String, f32>,
    #[serde(rename = "destDir", default)]
    dest_dir: String,
    /// `None` until the user first shows or hides a column, which is not the same as an empty
    /// list: that one means every column is shown.
    #[serde(rename = "hiddenColumns", default)]
    hidden_columns: Option<Vec<String>>,
    #[serde(rename = "columnOrder", default)]
    column_order: Vec<String>,
}

impl Prefs {
    fn load() -> Self {
        let path = pref_path();
        toml::from_str(&std::fs::read_to_string(&path).unwrap_or_default()).unwrap_or_default()
    }

    fn save(&self) {
        let path = pref_path();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let _ = std::fs::write(&path, toml::to_string(self).unwrap_or_default());
    }
}

fn pref_path() -> PathBuf {
    paths::data_dir().join(PREFS_FILE)
}

// ── Sort preferences ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SortKey {
    Title,
    Artist,
    Album,
    Duration,
    Genre,
    Composer,
    Label,
    Remixer,
    Key,
    Comment,
    Isrc,
    Lyricist,
    MixName,
    ReleaseDate,
    Bpm,
    Year,
    TrackNumber,
    DiscNumber,
    Rating,
    Color,
    AddedAt,
    FileName,
    Tags,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SortOrder {
    Asc,
    Desc,
}

/// The saved sort, or `None` when the tracks are shown in library order.
pub fn load_sort_prefs() -> Option<(SortKey, SortOrder)> {
    let prefs = Prefs::load();
    let key = match prefs.sort_key.as_str() {
        "title" => SortKey::Title,
        "album" => SortKey::Album,
        "duration" => SortKey::Duration,
        "genre" => SortKey::Genre,
        "composer" => SortKey::Composer,
        "label" => SortKey::Label,
        "remixer" => SortKey::Remixer,
        "key" => SortKey::Key,
        "comment" => SortKey::Comment,
        "isrc" => SortKey::Isrc,
        "lyricist" => SortKey::Lyricist,
        "mix_name" => SortKey::MixName,
        "release_date" => SortKey::ReleaseDate,
        "bpm" => SortKey::Bpm,
        "year" => SortKey::Year,
        "track_number" => SortKey::TrackNumber,
        "disc_number" => SortKey::DiscNumber,
        "rating" => SortKey::Rating,
        "color" => SortKey::Color,
        "added_at" => SortKey::AddedAt,
        "file_name" => SortKey::FileName,
        "tags" => SortKey::Tags,
        _ => SortKey::Artist,
    };
    let order = match prefs.sort_order.as_str() {
        "none" => return None,
        "desc" => SortOrder::Desc,
        _ => SortOrder::Asc,
    };
    Some((key, order))
}

pub fn save_sort_prefs(sort: Option<(SortKey, SortOrder)>) {
    let mut prefs = Prefs::load();
    let Some((key, order)) = sort else {
        prefs.sort_order = "none".to_string();
        prefs.save();
        return;
    };
    prefs.sort_key = match key {
        SortKey::Title => "title",
        SortKey::Artist => "artist",
        SortKey::Album => "album",
        SortKey::Duration => "duration",
        SortKey::Genre => "genre",
        SortKey::Composer => "composer",
        SortKey::Label => "label",
        SortKey::Remixer => "remixer",
        SortKey::Key => "key",
        SortKey::Comment => "comment",
        SortKey::Isrc => "isrc",
        SortKey::Lyricist => "lyricist",
        SortKey::MixName => "mix_name",
        SortKey::ReleaseDate => "release_date",
        SortKey::Bpm => "bpm",
        SortKey::Year => "year",
        SortKey::TrackNumber => "track_number",
        SortKey::DiscNumber => "disc_number",
        SortKey::Rating => "rating",
        SortKey::Color => "color",
        SortKey::AddedAt => "added_at",
        SortKey::FileName => "file_name",
        SortKey::Tags => "tags",
    }
    .to_string();
    prefs.sort_order = match order {
        SortOrder::Asc => "asc".to_string(),
        SortOrder::Desc => "desc".to_string(),
    };
    prefs.save();
}

// ── Destination directory ─────────────────────────────────────────────────────

pub fn load_dest_dir() -> String {
    Prefs::load().dest_dir
}

pub fn save_dest_dir(dir: &str) {
    let mut prefs = Prefs::load();
    prefs.dest_dir = dir.to_string();
    prefs.save();
}

// ── Column visibility ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Column {
    Title,
    Artist,
    Album,
    Formats,
    Duration,
    Genre,
    Composer,
    Label,
    Remixer,
    Key,
    Comment,
    Isrc,
    Lyricist,
    MixName,
    ReleaseDate,
    Bpm,
    Year,
    TrackNumber,
    DiscNumber,
    Rating,
    Color,
    AddedAt,
    FileName,
    Tags,
}

impl Column {
    pub const ALL: &[Column] = &[
        Column::Title,
        Column::Artist,
        Column::Album,
        Column::Formats,
        Column::Duration,
        Column::Genre,
        Column::Composer,
        Column::Label,
        Column::Remixer,
        Column::Key,
        Column::Comment,
        Column::Isrc,
        Column::Lyricist,
        Column::MixName,
        Column::ReleaseDate,
        Column::Bpm,
        Column::Year,
        Column::TrackNumber,
        Column::DiscNumber,
        Column::Rating,
        Column::Color,
        Column::AddedAt,
        Column::FileName,
        Column::Tags,
    ];

    /// Columns that are hidden unless the user previously toggled them.
    const HIDDEN_BY_DEFAULT: &[Column] = &[
        Column::Genre,
        Column::Composer,
        Column::Label,
        Column::Remixer,
        Column::Key,
        Column::Comment,
        Column::Isrc,
        Column::Lyricist,
        Column::MixName,
        Column::ReleaseDate,
        Column::Bpm,
        Column::Year,
        Column::TrackNumber,
        Column::DiscNumber,
        Column::Rating,
        Column::Color,
        Column::AddedAt,
        Column::FileName,
        Column::Tags,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Column::Title => "Title",
            Column::Artist => "Artist",
            Column::Album => "Album",
            Column::Formats => "Formats",
            Column::Duration => "Duration",
            Column::Genre => "Genre",
            Column::Composer => "Composer",
            Column::Label => "Label",
            Column::Remixer => "Remixer",
            Column::Key => "Key",
            Column::Comment => "Comment",
            Column::Isrc => "ISRC",
            Column::Lyricist => "Lyricist",
            Column::MixName => "Mix Name",
            Column::ReleaseDate => "Release Date",
            Column::Bpm => "BPM",
            Column::Year => "Year",
            Column::TrackNumber => "Track #",
            Column::DiscNumber => "Disc #",
            Column::Rating => "Rating",
            Column::Color => "Color",
            Column::AddedAt => "Added At",
            Column::FileName => "File Name",
            Column::Tags => "Tags",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Column::Title => "title",
            Column::Artist => "artist",
            Column::Album => "album",
            Column::Formats => "formats",
            Column::Duration => "duration",
            Column::Genre => "genre",
            Column::Composer => "composer",
            Column::Label => "label",
            Column::Remixer => "remixer",
            Column::Key => "key",
            Column::Comment => "comment",
            Column::Isrc => "isrc",
            Column::Lyricist => "lyricist",
            Column::MixName => "mix_name",
            Column::ReleaseDate => "release_date",
            Column::Bpm => "bpm",
            Column::Year => "year",
            Column::TrackNumber => "track_number",
            Column::DiscNumber => "disc_number",
            Column::Rating => "rating",
            Column::Color => "color",
            Column::AddedAt => "added_at",
            Column::FileName => "file_name",
            Column::Tags => "tags",
        }
    }

    pub fn from_str(s: &str) -> Option<Column> {
        match s {
            "title" => Some(Column::Title),
            "artist" => Some(Column::Artist),
            "album" => Some(Column::Album),
            "formats" => Some(Column::Formats),
            "duration" => Some(Column::Duration),
            "genre" => Some(Column::Genre),
            "composer" => Some(Column::Composer),
            "label" => Some(Column::Label),
            "remixer" => Some(Column::Remixer),
            "key" => Some(Column::Key),
            "comment" => Some(Column::Comment),
            "isrc" => Some(Column::Isrc),
            "lyricist" => Some(Column::Lyricist),
            "mix_name" => Some(Column::MixName),
            "release_date" => Some(Column::ReleaseDate),
            "bpm" => Some(Column::Bpm),
            "year" => Some(Column::Year),
            "track_number" => Some(Column::TrackNumber),
            "disc_number" => Some(Column::DiscNumber),
            "rating" => Some(Column::Rating),
            "color" => Some(Column::Color),
            "added_at" => Some(Column::AddedAt),
            "file_name" => Some(Column::FileName),
            "tags" => Some(Column::Tags),
            _ => None,
        }
    }
}

pub fn load_hidden_columns() -> HashSet<Column> {
    Prefs::load().hidden_columns()
}

impl Prefs {
    fn hidden_columns(&self) -> HashSet<Column> {
        match &self.hidden_columns {
            None => Column::HIDDEN_BY_DEFAULT.iter().copied().collect(),
            Some(hidden) => hidden.iter().filter_map(|s| Column::from_str(s)).collect(),
        }
    }
}

pub fn save_hidden_columns(hidden: &HashSet<Column>) {
    let mut prefs = Prefs::load();
    prefs.hidden_columns = Some(hidden.iter().map(|c| c.as_str().to_string()).collect());
    prefs.save();
}

// ── Column order ──────────────────────────────────────────────────────────────

impl Column {
    pub fn sort_key(self) -> Option<SortKey> {
        match self {
            Column::Title => Some(SortKey::Title),
            Column::Artist => Some(SortKey::Artist),
            Column::Album => Some(SortKey::Album),
            Column::Formats => None,
            Column::Duration => Some(SortKey::Duration),
            Column::Genre => Some(SortKey::Genre),
            Column::Composer => Some(SortKey::Composer),
            Column::Label => Some(SortKey::Label),
            Column::Remixer => Some(SortKey::Remixer),
            Column::Key => Some(SortKey::Key),
            Column::Comment => Some(SortKey::Comment),
            Column::Isrc => Some(SortKey::Isrc),
            Column::Lyricist => Some(SortKey::Lyricist),
            Column::MixName => Some(SortKey::MixName),
            Column::ReleaseDate => Some(SortKey::ReleaseDate),
            Column::Bpm => Some(SortKey::Bpm),
            Column::Year => Some(SortKey::Year),
            Column::TrackNumber => Some(SortKey::TrackNumber),
            Column::DiscNumber => Some(SortKey::DiscNumber),
            Column::Rating => Some(SortKey::Rating),
            Column::Color => Some(SortKey::Color),
            Column::AddedAt => Some(SortKey::AddedAt),
            Column::FileName => Some(SortKey::FileName),
            Column::Tags => Some(SortKey::Tags),
        }
    }
}

pub fn load_column_order() -> Vec<Column> {
    let prefs = Prefs::load();
    if prefs.column_order.is_empty() {
        Column::ALL.to_vec()
    } else {
        let mut order: Vec<Column> = prefs
            .column_order
            .iter()
            .filter_map(|s| Column::from_str(s))
            .collect();
        // Append any columns not in the saved order (e.g. newly added ones).
        for &col in Column::ALL {
            if !order.contains(&col) {
                order.push(col);
            }
        }
        order
    }
}

pub fn save_column_order(order: &[Column]) {
    let mut prefs = Prefs::load();
    prefs.column_order = order.iter().map(|c| c.as_str().to_string()).collect();
    prefs.save();
}

// ── Column widths ─────────────────────────────────────────────────────────────

pub fn load_column_widths() -> HashMap<Column, f32> {
    Prefs::load()
        .column_widths
        .iter()
        .filter_map(|(id, &width)| Some((Column::from_str(id)?, width)))
        .collect()
}

pub fn save_column_widths(widths: &HashMap<Column, f32>) {
    let mut prefs = Prefs::load();
    prefs.column_widths = widths
        .iter()
        .map(|(col, &width)| (col.as_str().to_string(), width))
        .collect();
    prefs.save();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_ids_round_trip() {
        for &col in Column::ALL {
            assert_eq!(Column::from_str(col.as_str()), Some(col));
        }
        assert!(Column::from_str("nope").is_none());
    }

    #[test]
    fn showing_every_column_is_not_taken_for_no_choice() {
        let hidden = |text: &str| toml::from_str::<Prefs>(text).unwrap().hidden_columns();
        assert_eq!(hidden("").len(), Column::HIDDEN_BY_DEFAULT.len());
        assert!(hidden("hiddenColumns = []").is_empty());
        assert_eq!(
            hidden(r#"hiddenColumns = ["album"]"#),
            HashSet::from([Column::Album])
        );
    }

    #[test]
    fn default_hidden_columns_are_known_columns() {
        for col in Column::HIDDEN_BY_DEFAULT {
            assert!(Column::ALL.contains(col));
        }
    }
}
