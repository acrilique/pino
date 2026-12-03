// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

mod artwork;
mod device;
mod import;
mod pull;
mod push;
mod remove;
pub mod settings;

pub use import::{import_files, import_folder};
pub use pull::pull_from_remote;
pub use push::{SyncConfig, sync};
pub use remove::remove_from_device;

use crate::format::SupportedFormat;
use crate::library::Library;
use crate::paths;
use device::Device;
use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Thread-safe collector for non-fatal warnings during sync operations.
#[derive(Default)]
pub struct SyncWarnings(Mutex<Vec<String>>);

impl SyncWarnings {
    pub fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    pub fn push(&self, msg: impl Into<String>) {
        self.0.lock().unwrap().push(msg.into());
    }

    pub fn into_vec(self) -> Vec<String> {
        self.0.into_inner().unwrap()
    }
}

// ── Error ────────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub enum SyncError {
    Library(String),
    Io(std::io::Error),
    Device(rekordlib::Error),
    UnknownDevice,
    Overflow,
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Library(e) => write!(f, "Library error: {e}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Device(e) => write!(f, "Device database error: {e}"),
            Self::UnknownDevice => write!(f, "Pino has not pushed to this device yet"),
            Self::Overflow => write!(f, "Numeric value exceeds supported range"),
        }
    }
}

impl From<anyhow::Error> for SyncError {
    fn from(e: anyhow::Error) -> Self {
        Self::Library(e.to_string())
    }
}

impl From<std::io::Error> for SyncError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<rekordlib::Error> for SyncError {
    fn from(e: rekordlib::Error) -> Self {
        Self::Device(e)
    }
}

impl From<std::num::TryFromIntError> for SyncError {
    fn from(_: std::num::TryFromIntError) -> Self {
        Self::Overflow
    }
}

// ── Shared types ─────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct SyncProgress {
    pub phase: &'static str,
    pub current: u32,
    pub total: u32,
}

/// Counts of tracks that need pushing (local-only) and pulling (remote-only).
#[derive(Clone, Copy, Default, PartialEq)]
pub struct SyncStatus {
    pub to_push: u32,
    pub to_pull: u32,
    /// Tracks on the device that were removed from the library. They are not pulled.
    pub removed: u32,
    pub known_device: bool,
}

// ── Status check ─────────────────────────────────────────────────────────────

/// Check sync status for a destination: how many tracks to push and pull.
pub fn check_sync_status(lib: &Library, dest_dir: &Path) -> Result<SyncStatus, SyncError> {
    let local_tracks = lib.all_tracks()?;
    let Some(mut device) = Device::open(dest_dir)? else {
        return Ok(SyncStatus {
            to_push: u32::try_from(local_tracks.len())?,
            to_pull: 0,
            removed: 0,
            known_device: false,
        });
    };
    device.adopt_local_ids(&local_tracks);

    let local_ids: HashSet<&str> = local_tracks.iter().map(|t| t.id.as_str()).collect();
    let device_ids = device.track_ids();
    let removed_ids = lib.removed_track_ids();
    let device_only = || device_ids.difference(&local_ids);
    let removed = device_only()
        .filter(|id| removed_ids.contains(**id))
        .count();
    Ok(SyncStatus {
        to_push: u32::try_from(local_ids.difference(&device_ids).count())?,
        to_pull: u32::try_from(device_only().count() - removed)?,
        removed: u32::try_from(removed)?,
        known_device: true,
    })
}

// ── Internal helpers shared across submodules ────────────────────────────────

pub(crate) fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

pub(crate) fn file_stem_string(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn find_file_in_formats<'a>(
    files: &'a [crate::bridge::TrackFileView],
    formats: &[SupportedFormat],
) -> Option<&'a crate::bridge::TrackFileView> {
    formats.iter().find_map(|wanted| {
        files.iter().find(|file| {
            SupportedFormat::try_from(file.format.as_str()).is_ok_and(|fmt| fmt == *wanted)
        })
    })
}

pub(crate) fn converted_dir() -> PathBuf {
    paths::data_dir().join("converted")
}

pub(crate) fn pino_dir(dest_dir: &Path) -> PathBuf {
    dest_dir.join("pino")
}

pub(crate) fn unique_path(path: &Path) -> PathBuf {
    unique_path_batch(path, &mut HashSet::new())
}

/// `None` if the track has too little metadata to be told apart from another by it.
fn track_identity_key(track: &crate::bridge::TrackView) -> Option<String> {
    let normalize = |value: &str| value.trim().to_ascii_lowercase();

    if !track.isrc.is_empty() {
        return Some(format!(
            "isrc:{}:{}",
            normalize(&track.isrc),
            track.duration_secs
        ));
    }

    if track.title.is_empty() || track.artist.is_empty() || track.duration_secs == 0 {
        return None;
    }

    Some(format!(
        "meta:{}:{}:{}:{}:{}:{}:{}:{}",
        normalize(&track.title),
        normalize(&track.artist),
        normalize(&track.album),
        normalize(&track.mix_name),
        track.duration_secs,
        track.track_number,
        track.disc_number,
        track.year
    ))
}

pub(crate) fn unique_path_batch(path: &Path, claimed: &mut HashSet<PathBuf>) -> PathBuf {
    if !path.exists() && !claimed.contains(path) {
        claimed.insert(path.to_path_buf());
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let parent = path.parent().unwrap_or(Path::new("."));
    let mut n = 2u32;
    loop {
        let candidate = parent.join(format!("{stem}_{n}.{ext}"));
        if !candidate.exists() && !claimed.contains(&candidate) {
            claimed.insert(candidate.clone());
            return candidate;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{TrackFileView, TrackView};

    fn file(path: &str, format: &str) -> TrackFileView {
        TrackFileView {
            file_path: path.to_owned(),
            format: format.to_owned(),
            ..TrackFileView::default()
        }
    }

    #[test]
    fn find_file_follows_format_priority() {
        let files = [file("a.flac", "flac"), file("a.mp3", "mp3")];
        let found = find_file_in_formats(&files, &[SupportedFormat::Mp3, SupportedFormat::Flac]);
        assert_eq!(found.map(|f| f.file_path.as_str()), Some("a.mp3"));
        assert!(find_file_in_formats(&files, &[SupportedFormat::Wav]).is_none());
    }

    #[test]
    fn identity_key_prefers_isrc() {
        let track = TrackView {
            isrc: " GBAYE0601498 ".to_owned(),
            duration_secs: 200,
            ..TrackView::default()
        };
        assert_eq!(
            track_identity_key(&track).as_deref(),
            Some("isrc:gbaye0601498:200")
        );
    }

    #[test]
    fn identity_key_from_metadata_ignores_case_and_padding() {
        let a = TrackView {
            title: "One More Time".to_owned(),
            artist: "Daft Punk".to_owned(),
            duration_secs: 320,
            ..TrackView::default()
        };
        let b = TrackView {
            title: " one more time".to_owned(),
            artist: "DAFT PUNK ".to_owned(),
            duration_secs: 320,
            ..TrackView::default()
        };
        assert!(track_identity_key(&a).is_some());
        assert_eq!(track_identity_key(&a), track_identity_key(&b));

        let longer = TrackView {
            duration_secs: 321,
            ..a.clone()
        };
        assert_ne!(track_identity_key(&a), track_identity_key(&longer));
    }

    #[test]
    fn identity_key_needs_title_artist_and_duration() {
        let track = TrackView {
            title: "Untitled".to_owned(),
            duration_secs: 100,
            ..TrackView::default()
        };
        assert_eq!(track_identity_key(&track), None);
    }

    #[test]
    fn unique_path_batch_avoids_claimed_paths() {
        let base = Path::new("/nonexistent-pino-test-dir/track.mp3");
        let mut claimed = HashSet::new();
        assert_eq!(unique_path_batch(base, &mut claimed), base);
        assert_eq!(
            unique_path_batch(base, &mut claimed),
            Path::new("/nonexistent-pino-test-dir/track_2.mp3")
        );
        assert_eq!(
            unique_path_batch(base, &mut claimed),
            Path::new("/nonexistent-pino-test-dir/track_3.mp3")
        );
    }
}
