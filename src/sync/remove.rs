// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::device::Device;
use super::{SyncError, SyncWarnings};
use crate::library::Library;
use std::path::Path;

pub struct RemoveResult {
    pub removed: usize,
    pub warnings: Vec<String>,
}

/// Only tracks removed from this library go: one the library never had may be another
/// library's.
pub fn remove_from_device(lib: &Library, dest_dir: &Path) -> Result<RemoveResult, SyncError> {
    let mut device = Device::open(dest_dir)?.ok_or(SyncError::UnknownDevice)?;
    let local_tracks = lib.all_tracks()?;
    // A removed track that was imported again has a new id, which this gives its device copy.
    device.adopt_local_ids(&local_tracks);

    // Nothing brings a deleted track back, so a stale entry of the list must not cost the
    // device a track the library has.
    let mut to_remove = lib.removed_track_ids();
    for track in &local_tracks {
        to_remove.remove(&track.id);
    }
    let warnings = SyncWarnings::new();
    let removed = device.remove(&to_remove, &warnings)?;
    Ok(RemoveResult {
        removed,
        warnings: warnings.into_vec(),
    })
}
