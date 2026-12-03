// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::device::Device;
use super::{SyncError, SyncProgress, SyncWarnings, unique_path};
use crate::library::{ImportRequest, Library};
use crate::paths;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Pull result including count plus any warnings.
pub struct PullResult {
    pub pulled: u32,
    pub warnings: Vec<String>,
}

/// Import tracks from the remote (USB) into the local library.
///
/// For each track on the remote that doesn't exist locally, copies the audio file from
/// `<USB>/Contents/` to `~/.local/share/pino/imported/` and registers it in the local library,
/// with the metadata the device's export has for it. Tracks that were removed from the library
/// are left out, or a pull would undo the removal. Nothing is written to the device.
pub fn pull_from_remote(
    lib: &Library,
    dest_dir: &Path,
    on_progress: &(dyn Fn(SyncProgress) + Sync),
) -> Result<PullResult, SyncError> {
    let mut device = Device::open(dest_dir)?.ok_or(SyncError::UnknownDevice)?;
    let local_tracks = lib.all_tracks()?;
    device.adopt_local_ids(&local_tracks);

    let removed_ids = lib.removed_track_ids();
    let unwanted: HashSet<&str> = local_tracks
        .iter()
        .map(|t| t.id.as_str())
        .chain(removed_ids.iter().map(String::as_str))
        .collect();
    let to_pull = device.missing_from(&unwanted)?;

    if to_pull.is_empty() {
        return Ok(PullResult {
            pulled: 0,
            warnings: Vec::new(),
        });
    }

    let import_dir = paths::data_dir().join("imported");
    std::fs::create_dir_all(&import_dir)?;

    let warnings = SyncWarnings::new();
    let total = u32::try_from(to_pull.len())?;
    let mut copied = Vec::new();

    for (i, track) in to_pull.iter().enumerate() {
        on_progress(SyncProgress {
            phase: "Pulling from device",
            current: u32::try_from(i + 1)?,
            total,
        });

        let src = &track.audio_file;
        let Some(filename) = src.file_name() else {
            warnings.push(format!("Invalid path on device: {}", src.display()));
            continue;
        };
        if !src.exists() {
            warnings.push(format!("File not found on device: {}", src.display()));
            continue;
        }

        let dest = {
            let candidate = import_dir.join(filename);
            if candidate.exists() {
                unique_path(&candidate)
            } else {
                candidate
            }
        };

        if let Err(e) = std::fs::copy(src, &dest) {
            warnings.push(format!("Copy failed: {e}"));
            continue;
        }
        copied.push((dest, track));
    }

    let requests = copied
        .iter()
        .map(|(dest, track)| ImportRequest {
            source_path: dest.clone(),
            track_id: track.id.clone(),
            metadata: track.metadata.clone(),
        })
        .collect();
    match lib.import_file_variants(requests) {
        Ok((_, import_warnings)) => {
            for warning in import_warnings {
                warnings.push(warning);
            }
        }
        Err(e) => warnings.push(format!("Failed to import pulled files: {e}")),
    }

    // The import does not say which files it took, and a copy the library did not take would
    // stay behind for good.
    let in_library: HashSet<PathBuf> = lib
        .all_tracks()?
        .into_iter()
        .flat_map(|track| track.files)
        .map(|file| PathBuf::from(file.file_path))
        .collect();
    let mut pulled = HashSet::new();
    for (dest, track) in &copied {
        if dest
            .canonicalize()
            .is_ok_and(|path| in_library.contains(&path))
        {
            pulled.insert(track.id.as_str());
        } else {
            let _ = std::fs::remove_file(dest);
        }
    }

    Ok(PullResult {
        pulled: u32::try_from(pulled.len())?,
        warnings: warnings.into_vec(),
    })
}
