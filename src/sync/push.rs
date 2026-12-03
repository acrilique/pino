// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use super::device::{Device, DeviceOptions};
use super::{
    SyncError, SyncProgress, SyncWarnings, converted_dir, file_stem_string, find_file_in_formats,
    unique_path_batch,
};
use crate::bridge::TrackView;
use crate::ffmpeg;
use crate::format::SupportedFormat;
use crate::library::{ImportRequest, Library};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use unicode_normalization::UnicodeNormalization;

// ── Public types ─────────────────────────────────────────────────────────────

pub struct SyncConfig {
    pub supported_formats: Vec<SupportedFormat>,
    /// Format to convert to when a track has no file in an allowed format. `None` = skip those.
    pub convert_to: Option<SupportedFormat>,
    pub jobs: usize,
    /// Analyse tracks that have no analysis on the device yet, so players show their waveforms.
    pub analyze: bool,
}

pub struct SyncResult {
    pub synced: u32,
    pub converted: u32,
    pub skipped: u32,
    pub updated: u32,
    pub warnings: Vec<String>,
}

impl std::fmt::Display for SyncResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.synced == 0 && self.updated == 0 && self.skipped == 0 {
            return write!(f, "Everything is up to date.");
        }
        write!(f, "Synced {} track(s)", self.synced)?;
        if self.converted > 0 {
            write!(f, " ({} converted)", self.converted)?;
        }
        if self.updated > 0 {
            write!(f, ", {} updated", self.updated)?;
        }
        if self.skipped > 0 {
            write!(f, ", {} skipped (no matching format)", self.skipped)?;
        }
        write!(f, ".")
    }
}

// ── Internal types ───────────────────────────────────────────────────────────

struct PreparedItem<'a> {
    track: &'a TrackView,
    src_file: &'a crate::bridge::TrackFileView,
    src_path: PathBuf,
    dest_filename: String,
    dest_format: SupportedFormat,
    needs_conversion: bool,
    local_conv_path: PathBuf,
}

struct ConvertJob<'a> {
    src: &'a Path,
    dest: &'a Path,
    format: SupportedFormat,
}

// ── Sync entry point ─────────────────────────────────────────────────────────

/// Synchronize local library to a remote destination (additive-only).
///
/// Runs in five phases:
/// 1. **Converting files** — parallel conversion for tracks without a matching format.
/// 2. **Copying files** — sequential copy to the destination.
/// 3. **Analysing tracks** — waveforms for tracks the device export has no analysis for.
/// 4. **Resizing cover art** — device artwork from the covers embedded in the new tracks.
/// 5. **Writing database** — add the new tracks to the device's Rekordbox export, and bring the
///    metadata of the ones already there in line with the library.
pub fn sync(
    lib: &Library,
    dest_dir: &Path,
    config: &SyncConfig,
    on_progress: &(dyn Fn(SyncProgress) + Sync),
) -> Result<SyncResult, SyncError> {
    let warnings = SyncWarnings::new();
    let device_options = DeviceOptions {
        analyze: config.analyze,
        jobs: config.jobs,
    };

    let contents_dir = dest_dir.join("Contents");
    std::fs::create_dir_all(&contents_dir)?;

    let local_tracks = lib.all_tracks()?;
    let mut device = Device::open_or_new(dest_dir)?;
    device.adopt_local_ids(&local_tracks);

    let to_sync: Vec<&TrackView> = {
        let on_device = device.track_ids();
        local_tracks
            .iter()
            .filter(|t| !on_device.contains(t.id.as_str()))
            .collect()
    };

    if to_sync.is_empty() {
        // Even with no new files, the device export may be behind: edited tracks, or tracks
        // still waiting for their analysis.
        let updated = device.reconcile(&local_tracks, device_options, on_progress, &warnings)?;
        return Ok(SyncResult {
            synced: 0,
            converted: 0,
            skipped: 0,
            updated,
            warnings: warnings.into_vec(),
        });
    }

    let mut taken_filenames = device.taken_filenames();
    let conv_dir = converted_dir();
    std::fs::create_dir_all(&conv_dir)?;

    let (prepared, mut skipped) =
        prepare_sync_items(&to_sync, config, &mut taken_filenames, &conv_dir, &warnings);
    let convert_ok = convert_prepared_items(&prepared, config.jobs, on_progress, &warnings)?;
    let (synced, converted, copy_skipped) = copy_to_destination(
        &prepared,
        &convert_ok,
        &contents_dir,
        lib,
        &mut device,
        on_progress,
        &warnings,
    )?;
    skipped += copy_skipped;
    // Saved before the slow phases, so a push that stops in them copies nothing twice.
    device.save_manifest()?;

    // Each converted track gained a file in the library, whose bitrate and sample rate the
    // export needs.
    let local_tracks = if converted > 0 {
        lib.all_tracks()?
    } else {
        local_tracks
    };
    let updated = device.reconcile(&local_tracks, device_options, on_progress, &warnings)?;

    Ok(SyncResult {
        synced,
        converted,
        skipped,
        updated,
        warnings: warnings.into_vec(),
    })
}

// ── Internals ────────────────────────────────────────────────────────────────

/// For each track to sync, pick the best source file, assign a destination filename,
/// and determine whether a conversion is needed.
fn prepare_sync_items<'a>(
    to_sync: &[&'a TrackView],
    config: &SyncConfig,
    taken_filenames: &mut HashSet<String>,
    conv_dir: &Path,
    warnings: &SyncWarnings,
) -> (Vec<PreparedItem<'a>>, u32) {
    let mut prepared: Vec<PreparedItem> = Vec::new();
    let mut skipped = 0u32;
    let mut claimed_conv_paths: HashSet<PathBuf> = HashSet::new();

    for tv in to_sync {
        let matching_file = find_file_in_formats(&tv.files, &config.supported_formats);

        let (src_file, dest_format, needs_conversion) = if let Some(f) = matching_file {
            let fmt = SupportedFormat::try_from(f.format.as_str()).unwrap();
            (f, fmt, false)
        } else if let Some(convert_to) = config.convert_to {
            let Some(f) = tv.files.first() else {
                skipped += 1;
                continue;
            };
            (f, convert_to, true)
        } else {
            skipped += 1;
            continue;
        };

        let src_path = PathBuf::from(&src_file.file_path);
        if !src_path.exists() {
            warnings.push(format!("Source file not found: {}", src_file.file_path));
            skipped += 1;
            continue;
        }

        let dest_ext: &str = dest_format.into();
        let original_stem = file_stem_string(&src_path);
        // NFC-normalize so FAT32 filename matches NFC paths in the PDB.
        // macOS source files often have NFD filenames; without this the CDJ
        // reads NFC from the PDB but finds NFD on disk and crashes on load.
        let original_stem: String = original_stem.nfc().collect();

        let dest_filename = free_filename(&original_stem, dest_ext, taken_filenames);

        let local_conv_path = if needs_conversion {
            let base = conv_dir.join(format!("{original_stem}.{dest_ext}"));
            unique_path_batch(&base, &mut claimed_conv_paths)
        } else {
            PathBuf::new()
        };

        prepared.push(PreparedItem {
            track: tv,
            src_file,
            src_path,
            dest_filename,
            dest_format,
            needs_conversion,
            local_conv_path,
        });
    }

    (prepared, skipped)
}

/// A suffixed name is claimed like any other, or it could be handed out again to a file that is
/// really called that.
fn free_filename(stem: &str, ext: &str, taken: &mut HashSet<String>) -> String {
    let mut name = format!("{stem}.{ext}");
    let mut n = 2u32;
    while !taken.insert(name.to_lowercase()) {
        name = format!("{stem}_{n}.{ext}");
        n += 1;
    }
    name
}

/// Run ffmpeg conversions in parallel, returning which jobs succeeded.
fn run_conversions(
    jobs: &[ConvertJob],
    num_workers: usize,
    on_progress: &(dyn Fn(SyncProgress) + Sync),
    warnings: &SyncWarnings,
) -> Result<Vec<bool>, SyncError> {
    let total = jobs.len();
    if total == 0 {
        return Ok(vec![]);
    }
    let total_u32 = u32::try_from(total)?;
    let results: Vec<std::sync::Mutex<bool>> =
        (0..total).map(|_| std::sync::Mutex::new(false)).collect();
    let next_idx = AtomicUsize::new(0);
    let done_count = AtomicU32::new(0);

    std::thread::scope(|s| {
        let workers = num_workers.min(total).max(1);
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        break;
                    }
                    let job = &jobs[idx];
                    match ffmpeg::convert(job.src, job.dest, job.format) {
                        Ok(()) => *results[idx].lock().unwrap() = true,
                        Err(e) => {
                            warnings
                                .push(format!("Conversion failed for {}: {e}", job.src.display()));
                        }
                    }
                    let done = done_count.fetch_add(1, Ordering::Relaxed) + 1;
                    on_progress(SyncProgress {
                        phase: "Converting files",
                        current: done,
                        total: total_u32,
                    });
                }
            });
        }
    });

    Ok(results
        .into_iter()
        .map(|m| m.into_inner().unwrap())
        .collect())
}

/// Run parallel ffmpeg conversions for items that need them.
///
/// Returns a per-item boolean indicating whether the conversion succeeded.
fn convert_prepared_items(
    prepared: &[PreparedItem],
    jobs: usize,
    on_progress: &(dyn Fn(SyncProgress) + Sync),
    warnings: &SyncWarnings,
) -> Result<Vec<bool>, SyncError> {
    let items_to_convert: Vec<usize> = prepared
        .iter()
        .enumerate()
        .filter(|(_, p)| p.needs_conversion)
        .map(|(i, _)| i)
        .collect();
    let conv_jobs: Vec<ConvertJob> = items_to_convert
        .iter()
        .map(|&i| ConvertJob {
            src: &prepared[i].src_path,
            dest: &prepared[i].local_conv_path,
            format: prepared[i].dest_format,
        })
        .collect();
    let conv_results = run_conversions(&conv_jobs, jobs, on_progress, warnings)?;
    let mut convert_ok = vec![false; prepared.len()];
    for (job_idx, &prep_idx) in items_to_convert.iter().enumerate() {
        convert_ok[prep_idx] = conv_results[job_idx];
    }
    Ok(convert_ok)
}

/// Returns `(synced, converted, skipped)`.
fn copy_to_destination(
    prepared: &[PreparedItem],
    convert_ok: &[bool],
    contents_dir: &Path,
    local_lib: &Library,
    device: &mut Device,
    on_progress: &(dyn Fn(SyncProgress) + Sync),
    warnings: &SyncWarnings,
) -> Result<(u32, u32, u32), SyncError> {
    let copy_total = u32::try_from(prepared.len())?;
    let mut synced = 0u32;
    let mut converted = 0u32;
    let mut skipped = 0u32;

    // All at once rather than each before its copy: see `import_file_variants`.
    let converted_files = prepared
        .iter()
        .zip(convert_ok)
        .filter(|(item, ok)| item.needs_conversion && **ok)
        .map(|(item, _)| ImportRequest {
            source_path: item.local_conv_path.clone(),
            track_id: item.track.id.clone(),
            metadata: Some(item.track.clone()),
        })
        .collect();
    match local_lib.import_file_variants(converted_files) {
        Ok((_, import_warnings)) => {
            for warning in import_warnings {
                warnings.push(format!("Failed to register converted file {warning}"));
            }
        }
        Err(e) => warnings.push(format!("Failed to register converted files: {e}")),
    }

    for (i, item) in prepared.iter().enumerate() {
        on_progress(SyncProgress {
            phase: "Copying files",
            current: u32::try_from(i + 1)?,
            total: copy_total,
        });

        let dest_path = contents_dir.join(&item.dest_filename);

        if item.needs_conversion {
            if !convert_ok[i] {
                skipped += 1;
                continue;
            }

            if let Err(e) = std::fs::copy(&item.local_conv_path, &dest_path) {
                warnings.push(format!("Copy failed for converted file: {e}"));
                skipped += 1;
                continue;
            }
            converted += 1;
        } else if let Err(e) = std::fs::copy(&item.src_path, &dest_path) {
            warnings.push(format!("Copy failed for {}: {e}", item.src_file.file_path));
            skipped += 1;
            continue;
        }

        device.record(&item.dest_filename, &item.track.id);
        synced += 1;
    }

    Ok((synced, converted, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::TrackField;

    fn result(synced: u32, converted: u32, skipped: u32, updated: u32) -> SyncResult {
        SyncResult {
            synced,
            converted,
            skipped,
            updated,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn sync_result_summary() {
        assert_eq!(result(0, 0, 0, 0).to_string(), "Everything is up to date.");
        assert_eq!(
            result(3, 1, 2, 4).to_string(),
            "Synced 3 track(s) (1 converted), 4 updated, 2 skipped (no matching format)."
        );
    }

    /// A temporary directory with a library of two silent WAV files, and room for a device.
    struct Fixture {
        dir: PathBuf,
        lib: Library,
        usb: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("pino-test-{}", uuid::Uuid::new_v4()));
            let music = dir.join("music");
            std::fs::create_dir_all(&music).unwrap();
            let files: Vec<_> = ["a.wav", "b.wav"].iter().map(|n| music.join(n)).collect();
            for file in &files {
                std::fs::write(file, crate::library::db_tests::silent_wav()).unwrap();
            }
            let lib = Library::open(&dir.join("db")).unwrap();
            lib.import_files_with_progress(&files, None).unwrap();
            let usb = dir.join("usb");
            Self { dir, lib, usb }
        }

        fn push(&self) -> SyncResult {
            let config = SyncConfig {
                supported_formats: vec![SupportedFormat::Wav],
                convert_to: None,
                jobs: 1,
                analyze: false,
            };
            sync(&self.lib, &self.usb, &config, &|_| {}).unwrap()
        }

        fn status(&self, lib: &Library) -> (u32, u32, bool) {
            let status = crate::sync::check_sync_status(lib, &self.usb).unwrap();
            (status.to_push, status.to_pull, status.known_device)
        }

        fn removed(&self, lib: &Library) -> u32 {
            crate::sync::check_sync_status(lib, &self.usb)
                .unwrap()
                .removed
        }

        fn device_paths(&self) -> Vec<String> {
            let mut export = rekordlib::Export::open(&self.usb).unwrap();
            let mut paths: Vec<_> = export
                .tracks()
                .unwrap()
                .map(|track| track.unwrap().file_path)
                .collect();
            paths.sort();
            paths
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn device_filenames_never_collide() {
        let mut taken = HashSet::from(["x.wav".to_owned()]);
        let mut name = |stem| free_filename(stem, "wav", &mut taken);
        assert_eq!(name("x"), "x_2.wav");
        // The name just made up is as taken as one that was there.
        assert_eq!(name("x_2"), "x_2_2.wav");
        // The device's file system does not tell these apart.
        assert_eq!(name("X"), "X_3.wav");
        assert_eq!(name("y"), "y.wav");
    }

    #[test]
    fn a_push_leaves_another_programs_file_alone() {
        let fx = Fixture::new();
        std::fs::create_dir_all(fx.usb.join("Contents")).unwrap();
        std::fs::write(fx.usb.join("Contents/a.wav"), b"theirs").unwrap();
        {
            let (mut export, _) = crate::sync::device::open_export(&fx.usb).unwrap();
            export
                .add_track(&rekordlib::TrackInput {
                    title: "Theirs",
                    file_path: "/Contents/a.wav",
                    ..rekordlib::TrackInput::default()
                })
                .unwrap();
            export.save().unwrap();
        }

        assert_eq!(fx.push().synced, 2);
        assert_eq!(
            std::fs::read(fx.usb.join("Contents/a.wav")).unwrap(),
            b"theirs"
        );
        assert_eq!(
            fx.device_paths(),
            ["/Contents/a.wav", "/Contents/a_2.wav", "/Contents/b.wav"]
        );
    }

    #[test]
    fn converted_files_join_their_tracks() {
        if !ffmpeg::check_available() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let fx = Fixture::new();
        let config = SyncConfig {
            supported_formats: vec![SupportedFormat::Flac],
            convert_to: Some(SupportedFormat::Flac),
            jobs: 2,
            analyze: false,
        };
        let result = sync(&fx.lib, &fx.usb, &config, &|_| {}).unwrap();
        assert_eq!(result.warnings, Vec::<String>::new());
        assert_eq!((result.synced, result.converted), (2, 2));

        let tracks = fx.lib.all_tracks().unwrap();
        assert_eq!(tracks.len(), 2);
        for track in &tracks {
            let mut formats: Vec<_> = track.files.iter().map(|f| f.format.as_str()).collect();
            formats.sort_unstable();
            assert_eq!(formats, ["flac", "wav"]);
        }
    }

    #[test]
    fn another_library_pulls_what_was_pushed() {
        let fx = Fixture::new();
        let edited = fx.lib.all_tracks().unwrap().remove(0);
        for field in [
            TrackField::Title("Song".to_owned()),
            TrackField::Rating(4),
            TrackField::Tags(vec!["peak".to_owned()]),
        ] {
            fx.lib.update_track(&edited.id, &field).unwrap();
        }
        assert_eq!(fx.status(&fx.lib), (2, 0, false));
        assert_eq!(fx.push().warnings, Vec::<String>::new());
        assert_eq!(fx.status(&fx.lib), (0, 0, true));
        // The device carries no library database, only the export and the manifest.
        assert!(!fx.usb.join("pino/aoide.sqlite").exists());
        assert!(fx.usb.join("pino/device.toml").is_file());

        let other = Library::open(&fx.dir.join("other-db")).unwrap();
        assert_eq!(fx.status(&other), (0, 2, true));
        let pulled = crate::sync::pull_from_remote(&other, &fx.usb, &|_| {}).unwrap();
        assert_eq!((pulled.pulled, pulled.warnings), (2, Vec::new()));
        assert_eq!(fx.status(&other), (0, 0, true));

        // The tracks arrive under the ids they have in the library that pushed them, with the
        // metadata that library gave them.
        let mut ours = fx.lib.all_tracks().unwrap();
        let mut theirs = other.all_tracks().unwrap();
        ours.sort_by(|a, b| a.id.cmp(&b.id));
        theirs.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(ours.len(), theirs.len());
        for (ours, theirs) in ours.iter().zip(&theirs) {
            assert_eq!(
                (&theirs.id, &theirs.title, theirs.rating, &theirs.tags),
                (&ours.id, &ours.title, ours.rating, &ours.tags)
            );
        }
        assert!(theirs.iter().any(|t| t.title == "Song" && t.rating == 4));
    }

    #[test]
    fn a_removed_track_is_not_pulled_and_can_leave_the_device() {
        let fx = Fixture::new();
        fx.push();
        // Another library has the same tracks: to it, nothing was removed.
        let other = Library::open(&fx.dir.join("other-db")).unwrap();
        crate::sync::pull_from_remote(&other, &fx.usb, &|_| {}).unwrap();

        let removed = fx
            .lib
            .all_tracks()
            .unwrap()
            .into_iter()
            .find(|track| track.files[0].file_path.ends_with("a.wav"))
            .unwrap();
        fx.lib.delete_track(&removed.id).unwrap();
        assert_eq!(fx.status(&fx.lib), (0, 0, true));
        assert_eq!(fx.removed(&fx.lib), 1);
        let pulled = crate::sync::pull_from_remote(&fx.lib, &fx.usb, &|_| {}).unwrap();
        assert_eq!(pulled.pulled, 0);
        assert_eq!(fx.lib.all_tracks().unwrap().len(), 1);

        // A library that never had the track sees one to pull, and removes nothing.
        let third = Library::open(&fx.dir.join("third-db")).unwrap();
        assert_eq!(fx.status(&third), (0, 2, true));
        let result = crate::sync::remove_from_device(&third, &fx.usb).unwrap();
        assert_eq!(result.removed, 0);
        assert_eq!(fx.device_paths(), ["/Contents/a.wav", "/Contents/b.wav"]);

        let result = crate::sync::remove_from_device(&fx.lib, &fx.usb).unwrap();
        assert_eq!((result.removed, result.warnings), (1, Vec::new()));
        assert_eq!(fx.device_paths(), ["/Contents/b.wav"]);
        assert!(!fx.usb.join("Contents/a.wav").exists());
        assert!(fx.usb.join("Contents/b.wav").is_file());
        assert_eq!(fx.status(&fx.lib), (0, 0, true));
        assert_eq!(fx.removed(&fx.lib), 0);
        // The library that still has the track would push it again.
        assert_eq!(fx.status(&other), (1, 0, true));
    }

    #[test]
    fn a_removed_track_imported_again_keeps_its_device_copy() {
        let fx = Fixture::new();
        // Enough metadata to tell the tracks apart by it. The test files cannot carry tags, so
        // a new entry has to be given it again.
        let describe = |lib: &Library| {
            for track in lib.all_tracks().unwrap() {
                let path = &track.files[0].file_path;
                let name = path.rsplit('/').next().unwrap().to_owned();
                for field in [
                    TrackField::Title(name),
                    TrackField::Artist("Someone".to_owned()),
                ] {
                    lib.update_track(&track.id, &field).unwrap();
                }
            }
        };
        describe(&fx.lib);
        fx.push();

        let removed = fx.lib.all_tracks().unwrap().remove(0);
        fx.lib.delete_track(&removed.id).unwrap();
        assert_eq!(fx.removed(&fx.lib), 1);
        fx.lib
            .import_files_with_progress(&[PathBuf::from(&removed.files[0].file_path)], None)
            .unwrap();
        describe(&fx.lib);

        // The new entry is recognised as the track the device has.
        assert_eq!(fx.status(&fx.lib), (0, 0, true));
        assert_eq!(fx.removed(&fx.lib), 0);
        let result = crate::sync::remove_from_device(&fx.lib, &fx.usb).unwrap();
        assert_eq!(result.removed, 0);
        assert_eq!(fx.device_paths(), ["/Contents/a.wav", "/Contents/b.wav"]);
    }

    #[test]
    fn sync_writes_a_device_export() {
        let dir = std::env::temp_dir().join(format!("pino-test-{}", uuid::Uuid::new_v4()));
        let music = dir.join("music");
        std::fs::create_dir_all(&music).unwrap();
        let files: Vec<_> = ["a.wav", "b.wav"].iter().map(|n| music.join(n)).collect();
        for file in &files {
            std::fs::write(file, crate::library::db_tests::silent_wav()).unwrap();
        }
        let lib = Library::open(&dir.join("db")).unwrap();
        lib.import_files_with_progress(&files, None).unwrap();

        let usb = dir.join("usb");
        let config = SyncConfig {
            supported_formats: vec![SupportedFormat::Wav],
            convert_to: None,
            jobs: 1,
            analyze: false,
        };
        let first = sync(&lib, &usb, &config, &|_| {}).unwrap();
        assert_eq!(first.warnings, Vec::<String>::new());
        assert_eq!((first.synced, first.skipped), (2, 0));

        let mut export = rekordlib::Export::open(&usb).unwrap();
        let mut paths: Vec<_> = export
            .tracks()
            .unwrap()
            .map(|track| track.unwrap().file_path)
            .collect();
        paths.sort();
        assert_eq!(paths, ["/Contents/a.wav", "/Contents/b.wav"]);
        assert!(usb.join("Contents/a.wav").is_file());
        drop(export);

        let second = sync(&lib, &usb, &config, &|_| {}).unwrap();
        assert_eq!(second.to_string(), "Everything is up to date.");
        assert_eq!(second.warnings, Vec::<String>::new());

        // An edit made between two pushes reaches the export with the push that follows it.
        let edited = lib.all_tracks().unwrap().remove(0);
        lib.update_track(&edited.id, &TrackField::Artist("Someone".to_owned()))
            .unwrap();
        let third = sync(&lib, &usb, &config, &|_| {}).unwrap();
        assert_eq!((third.synced, third.updated), (0, 1));
        let mut export = rekordlib::Export::open(&usb).unwrap();
        let artists = export
            .tracks()
            .unwrap()
            .filter(|track| track.as_ref().unwrap().artist == "Someone")
            .count();
        assert_eq!(artists, 1);
        drop(export);

        drop(lib);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
