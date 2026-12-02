// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The device's Rekordbox export (`export.pdb`, `exportLibrary.db`, the analysis files), kept in
//! step with the pino library on the device through rekordlib.

use super::artwork::ArtworkStore;
use super::{SyncError, SyncProgress, SyncWarnings, device_relative_path, remote_db_dir, today};
use crate::bridge::{TrackFileView, TrackView};
use crate::ffmpeg;
use crate::format::SupportedFormat;
use rayon::iter::{IntoParallelRefIterator, ParallelIterator};
use rekordlib::{
    Analysis, CreateOptions, Export, Pcm, PerformanceData, Status, TagId, Track, TrackId,
    TrackInput, TrackPatch,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// The tag category pino's tags live under on the device.
const TAG_CATEGORY: &str = "My Tags";

/// Decoding a track for analysis holds its samples in memory (about 200 MB for ten minutes), so
/// only a few run at once whatever the number of conversion jobs.
const MAX_ANALYSIS_JOBS: usize = 4;

/// What pino remembers about the export it wrote, stored beside the pino database on the device.
#[derive(Serialize, Deserialize, Default)]
struct Manifest {
    /// Device paths of the tracks pino put in the export. Only these are ever removed from it,
    /// so tracks another program exported stay.
    #[serde(default)]
    tracks: BTreeSet<String>,
    /// Cover hash → artwork id.
    #[serde(default)]
    artwork: BTreeMap<String, u32>,
}

impl Manifest {
    fn path(dest_dir: &Path) -> PathBuf {
        remote_db_dir(dest_dir).join("device.toml")
    }

    fn load(dest_dir: &Path) -> Self {
        std::fs::read_to_string(Self::path(dest_dir))
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self, dest_dir: &Path) -> Result<(), SyncError> {
        let path = Self::path(dest_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        Ok(std::fs::write(path, text)?)
    }
}

/// Options of [`reconcile_device_db`].
#[derive(Clone, Copy)]
pub(super) struct DeviceOptions {
    /// Analyse tracks that have no analysis yet, so players show their waveforms.
    pub analyze: bool,
    pub jobs: usize,
}

/// Open the export at `dest_dir`, or start a new one when the device has none.
pub(crate) fn open_export(dest_dir: &Path) -> Result<(Export, Vec<Track>), SyncError> {
    let opened = Export::open(dest_dir).and_then(|mut export| {
        let tracks = export.tracks()?.collect::<rekordlib::Result<Vec<_>>>()?;
        Ok((export, tracks))
    });
    match opened {
        Ok(opened) => Ok(opened),
        Err(e) if matches!(e.status(), Status::NotAnExport | Status::DatabaseNotFound) => {
            let options = CreateOptions {
                created_date: &today(),
            };
            Ok((Export::create(dest_dir, &options)?, Vec::new()))
        }
        Err(e) => Err(e.into()),
    }
}

/// A track of the device's pino library, as the export should carry it.
struct Wanted<'a> {
    tv: &'a TrackView,
    file: &'a TrackFileView,
    /// `/Contents/...`: the key a track has in the export.
    device_path: String,
    filename: String,
    audio_file: PathBuf,
    file_type: u16,
    file_size: u32,
}

impl<'a> Wanted<'a> {
    /// `None` if the track's file format isn't one pino can export.
    fn new(tv: &'a TrackView, dest_dir: &Path) -> Option<Self> {
        let file = tv.files.first()?;
        let format = SupportedFormat::try_from(file.format.as_str()).ok()?;

        let relative = device_relative_path(&file.file_path);
        // Device paths use `/` whatever the host does.
        let relative_str = relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let filename = relative
            .file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| relative_str.clone(), ToOwned::to_owned);
        let audio_file = dest_dir.join("Contents").join(&relative);
        let file_size = std::fs::metadata(&audio_file)
            .map_or(0, |m| u32::try_from(m.len()).unwrap_or(u32::MAX));

        Some(Self {
            tv,
            file,
            device_path: format!("/Contents/{relative_str}"),
            filename,
            audio_file,
            file_type: format.device_file_type(),
            file_size,
        })
    }

    fn input<'b>(
        &'b self,
        artwork_device_path: &'b str,
        analysis: Option<&'b Analysis>,
        today: &'b str,
    ) -> TrackInput<'b> {
        let tv = self.tv;
        TrackInput {
            title: &tv.title,
            artist: &tv.artist,
            album: &tv.album,
            genre: &tv.genre,
            key: &tv.key,
            label: &tv.label,
            composer: &tv.composer,
            remixer: &tv.remixer,
            comment: &tv.comment,
            isrc: &tv.isrc,
            lyricist: &tv.lyricist,
            mix_name: &tv.mix_name,
            release_date: &tv.release_date,
            date_added: today,
            file_path: &self.device_path,
            filename: &self.filename,
            artwork_device_path,
            analyze_date: if analysis.is_some() { today } else { "" },
            analysis,
            tempo: tv.tempo,
            bitrate: self.file.bitrate,
            sample_rate: self.file.sample_rate,
            sample_depth: 16,
            duration_secs: tv.duration_secs,
            file_size: self.file_size,
            track_number: tv.track_number,
            disc_number: tv.disc_number,
            year: tv.year,
            rating: tv.rating.min(5),
            color: device_color(tv.color),
            file_type: self.file_type,
            autoload_hotcues: true,
            ..TrackInput::default()
        }
    }

    /// The changes that bring `current` in line with this track, or `None` if there are none.
    fn patch<'b>(
        &'b self,
        current: &Track,
        analysis: Option<&'b Analysis>,
        today: &'b str,
    ) -> Option<TrackPatch<'b>> {
        let tv = self.tv;
        let mut patch = TrackPatch::default();
        let mut changed = false;
        macro_rules! set {
            ($field:ident, $value:expr) => {
                if current.$field != $value {
                    patch.$field = Some($value);
                    changed = true;
                }
            };
        }
        set!(title, tv.title.as_str());
        set!(artist, tv.artist.as_str());
        set!(album, tv.album.as_str());
        set!(genre, tv.genre.as_str());
        set!(key, tv.key.as_str());
        set!(label, tv.label.as_str());
        set!(composer, tv.composer.as_str());
        set!(remixer, tv.remixer.as_str());
        set!(comment, tv.comment.as_str());
        set!(isrc, tv.isrc.as_str());
        set!(lyricist, tv.lyricist.as_str());
        set!(mix_name, tv.mix_name.as_str());
        set!(release_date, tv.release_date.as_str());
        set!(bitrate, self.file.bitrate);
        set!(sample_rate, self.file.sample_rate);
        set!(duration_secs, tv.duration_secs);
        set!(file_size, self.file_size);
        set!(track_number, tv.track_number);
        set!(disc_number, tv.disc_number);
        set!(year, tv.year);
        set!(rating, tv.rating.min(5));
        set!(color, device_color(tv.color));
        set!(file_type, self.file_type);
        // The export stores hundredths of a BPM, so what it hands back is rounded.
        if (current.tempo - tv.tempo).abs() > 0.006 {
            patch.tempo = Some(tv.tempo);
            changed = true;
        }
        if let Some(analysis) = analysis {
            patch.analysis = Some(analysis);
            patch.analyze_date = Some(today);
            changed = true;
        }
        changed.then_some(patch)
    }
}

/// Bring the device's export in line with `remote_tracks`, the pino library on the device.
///
/// Tracks the export lacks are added (with their cover and, if wanted, their analysis), tracks
/// whose metadata changed are updated, and tracks pino exported earlier that left the library are
/// removed. Everything else in the export is left alone: playlists, play history, the player
/// settings, and tracks another program put there.
pub(super) fn reconcile_device_db(
    remote_tracks: &[TrackView],
    dest_dir: &Path,
    options: DeviceOptions,
    on_progress: &(dyn Fn(SyncProgress) + Sync),
    warnings: &SyncWarnings,
) -> Result<(), SyncError> {
    let (mut export, existing) = open_export(dest_dir)?;
    let mut manifest = Manifest::load(dest_dir);
    let existing_by_path: HashMap<&str, &Track> = existing
        .iter()
        .map(|track| (track.file_path.as_str(), track))
        .collect();

    let mut wanted = Vec::new();
    let mut wanted_paths = HashSet::new();
    for tv in remote_tracks {
        match Wanted::new(tv, dest_dir) {
            // Two library entries for one file would be one track in the export anyway.
            Some(track) if wanted_paths.insert(track.device_path.clone()) => wanted.push(track),
            Some(_) => {}
            None => warnings.push(format!(
                "Skipping '{}' in device DB: no supported file format",
                tv.title
            )),
        }
    }

    let analyses = if options.analyze {
        let to_analyze: Vec<(usize, &Wanted)> = wanted
            .iter()
            .enumerate()
            .filter(|(_, track)| {
                existing_by_path
                    .get(track.device_path.as_str())
                    .is_none_or(|current| !current.has_analysis)
            })
            .collect();
        analyze_tracks(&to_analyze, options.jobs, on_progress, warnings)
    } else {
        HashMap::new()
    };

    let mut artwork = ArtworkStore::new(
        dest_dir,
        &mut manifest.artwork,
        existing
            .iter()
            .filter(|track| !track.artwork_device_path.is_empty())
            .map(|track| track.artwork_device_path.clone())
            .collect(),
    );
    let mut covers = import_covers(
        &wanted,
        &existing_by_path,
        &mut artwork,
        on_progress,
        warnings,
    );

    on_progress(SyncProgress {
        phase: "Writing database",
        current: 0,
        total: 1,
    });

    let today = today();
    let mut tags = TagIndex::load(&mut export)?;

    for (index, track) in wanted.iter().enumerate() {
        let title = &track.tv.title;
        let waveforms = analyses.get(&index);
        let (id, is_new) = if let Some(current) = existing_by_path.get(track.device_path.as_str()) {
            if let Some(patch) = track.patch(current, waveforms, &today)
                && let Err(e) = export.update_track(current.id, &patch)
            {
                warnings.push(format!("Failed to update '{title}' in device DB: {e}"));
            }
            (current.id, false)
        } else {
            let artwork_path = covers.remove(&index).unwrap_or_default();
            match export.add_track(&track.input(&artwork_path, waveforms, &today)) {
                Ok(added) => (added.id, added.is_new),
                Err(e) => {
                    warnings.push(format!("Failed to add '{title}' to device DB: {e}"));
                    continue;
                }
            }
        };
        manifest.tracks.insert(track.device_path.clone());
        if let Err(e) = tags.apply(&mut export, id, &track.tv.tags, is_new) {
            warnings.push(format!("Failed to tag '{title}' in device DB: {e}"));
        }
    }

    for current in &existing {
        if !wanted_paths.contains(&current.file_path)
            && manifest.tracks.contains(&current.file_path)
        {
            export.remove_track(current.id, true)?;
        }
    }
    manifest.tracks.retain(|path| wanted_paths.contains(path));

    export.save()?;
    manifest.save(dest_dir)
}

/// Put the covers of the tracks the export lacks on the device, returning each cover's device
/// path under its track's index. A track without a usable cover is exported without one.
fn import_covers(
    wanted: &[Wanted],
    existing_by_path: &HashMap<&str, &Track>,
    artwork: &mut ArtworkStore,
    on_progress: &(dyn Fn(SyncProgress) + Sync),
    warnings: &SyncWarnings,
) -> HashMap<usize, String> {
    let new_tracks: Vec<(usize, &Wanted)> = wanted
        .iter()
        .enumerate()
        .filter(|(_, track)| !existing_by_path.contains_key(track.device_path.as_str()))
        .collect();
    let total = u32::try_from(new_tracks.len()).unwrap_or(u32::MAX);

    let mut covers = HashMap::new();
    for (done, &(index, track)) in new_tracks.iter().enumerate() {
        on_progress(SyncProgress {
            phase: "Resizing cover art",
            current: u32::try_from(done + 1).unwrap_or(u32::MAX),
            total,
        });
        match artwork.import_cover(&track.audio_file) {
            Ok(Some(path)) => {
                covers.insert(index, path);
            }
            Ok(None) => {}
            Err(e) => warnings.push(format!("No artwork for '{}': {e}", track.tv.title)),
        }
    }
    covers
}

/// Analyse `tracks` in parallel, returning each analysis under its track's index. A track that
/// cannot be analysed is exported without one.
fn analyze_tracks(
    tracks: &[(usize, &Wanted)],
    jobs: usize,
    on_progress: &(dyn Fn(SyncProgress) + Sync),
    warnings: &SyncWarnings,
) -> HashMap<usize, Analysis> {
    if tracks.is_empty() {
        return HashMap::new();
    }
    if !ffmpeg::check_available() {
        warnings.push(format!(
            "ffmpeg not found: {} track(s) exported without waveforms.",
            tracks.len()
        ));
        return HashMap::new();
    }
    let Ok(pool) = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.clamp(1, MAX_ANALYSIS_JOBS))
        .build()
    else {
        warnings.push("Could not start the analysis workers.".to_owned());
        return HashMap::new();
    };

    let total = u32::try_from(tracks.len()).unwrap_or(u32::MAX);
    let done = AtomicU32::new(0);
    pool.install(|| {
        tracks
            .par_iter()
            .filter_map(|&(index, track)| {
                let analysis = analyze(&track.audio_file, track.tv.tempo);
                on_progress(SyncProgress {
                    phase: "Analysing tracks",
                    current: done.fetch_add(1, Ordering::Relaxed) + 1,
                    total,
                });
                match analysis {
                    Ok(analysis) => Some((index, analysis)),
                    Err(e) => {
                        warnings.push(format!("No waveform for '{}': {e}", track.tv.title));
                        None
                    }
                }
            })
            .collect()
    })
}

/// Build the analysis of one audio file: its waveforms. There is no beat grid, since nothing
/// here knows where the beats are.
fn analyze(audio_file: &Path, tempo: f32) -> Result<Analysis, SyncError> {
    let samples = ffmpeg::decode_pcm(audio_file)?;
    if samples.is_empty() {
        return Err(std::io::Error::other("the file has no audio").into());
    }
    let data = PerformanceData {
        sample_rate: ffmpeg::PCM_SAMPLE_RATE,
        sample_count: (samples.len() / 2) as u64,
        tempo: (tempo > 0.0).then(|| f64::from(tempo)),
        ..PerformanceData::default()
    };
    Ok(Analysis::build(&data, Some(Pcm::Interleaved(&samples)))?)
}

/// The tags of pino's category in the export's tag tree.
struct TagIndex {
    category: Option<TagId>,
    by_name: HashMap<String, TagId>,
}

impl TagIndex {
    fn load(export: &mut Export) -> Result<Self, SyncError> {
        let tree = export.tags()?;
        let category = tree
            .iter()
            .find(|tag| tag.is_category && tag.name == TAG_CATEGORY)
            .map(|tag| tag.id);
        let by_name = tree
            .into_iter()
            .filter(|tag| !tag.is_category && Some(tag.category) == category)
            .map(|tag| (tag.name, tag.id))
            .collect();
        Ok(Self { category, by_name })
    }

    /// Make the tags `track` carries in pino's category exactly `names`. Tags of other
    /// categories are not touched.
    fn apply(
        &mut self,
        export: &mut Export,
        track: TrackId,
        names: &[String],
        is_new: bool,
    ) -> Result<(), SyncError> {
        let names: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| !name.is_empty())
            .collect();
        if names.is_empty() && (is_new || self.by_name.is_empty()) {
            return Ok(());
        }

        let mut wanted = Vec::with_capacity(names.len());
        for name in names {
            let id = if let Some(&id) = self.by_name.get(name) {
                id
            } else {
                let category = if let Some(category) = self.category {
                    category
                } else {
                    let category = export.get_or_create_tag_category(TAG_CATEGORY)?;
                    self.category = Some(category);
                    category
                };
                let id = export.get_or_create_tag(category, name)?;
                self.by_name.insert(name.to_owned(), id);
                id
            };
            wanted.push(id);
        }

        let current = if is_new {
            Vec::new()
        } else {
            export.track_tag_ids(track)?
        };
        let ours: HashSet<TagId> = self.by_name.values().copied().collect();
        let stale: Vec<TagId> = current
            .iter()
            .copied()
            .filter(|id| ours.contains(id) && !wanted.contains(id))
            .collect();
        let missing: Vec<TagId> = wanted
            .into_iter()
            .filter(|id| !current.contains(id))
            .collect();
        if !stale.is_empty() {
            export.remove_tags_from_track(track, &stale)?;
        }
        if !missing.is_empty() {
            export.add_tags_to_track(track, &missing)?;
        }
        Ok(())
    }
}

/// A pino color value as a [`rekordlib::color`]: the same numbering, with anything else as none.
fn device_color(value: u8) -> u8 {
    if value <= rekordlib::color::PURPLE {
        value
    } else {
        rekordlib::color::NONE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: DeviceOptions = DeviceOptions {
        analyze: false,
        jobs: 1,
    };

    /// A 1×1 PNG.
    const COVER: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92, 0xef, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// A device directory that is removed with the fixture.
    struct Device(PathBuf);

    impl Device {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("pino-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(dir.join("Contents")).unwrap();
            Self(dir)
        }

        /// Write a silent WAV into `Contents`, optionally with [`COVER`] as its front cover.
        fn audio(&self, name: &str, with_cover: bool) {
            use lofty::config::WriteOptions;
            use lofty::picture::{MimeType, Picture, PictureType};
            use lofty::tag::{Tag, TagExt, TagType};

            let path = self.0.join("Contents").join(name);
            std::fs::write(&path, crate::library::db_tests::silent_wav()).unwrap();
            if with_cover {
                let mut tag = Tag::new(TagType::Id3v2);
                tag.push_picture(
                    Picture::unchecked(COVER.to_vec())
                        .pic_type(PictureType::CoverFront)
                        .mime_type(MimeType::Png)
                        .build(),
                );
                tag.save_to_path(&path, WriteOptions::default()).unwrap();
            }
        }

        fn reconcile(&self, tracks: &[TrackView], options: DeviceOptions) -> Vec<String> {
            let warnings = SyncWarnings::new();
            reconcile_device_db(tracks, &self.0, options, &|_| {}, &warnings).unwrap();
            warnings.into_vec()
        }

        fn tracks(&self) -> Vec<Track> {
            let mut export = Export::open(&self.0).unwrap();
            export.tracks().unwrap().map(Result::unwrap).collect()
        }
    }

    impl Drop for Device {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn track(file_name: &str) -> TrackView {
        TrackView {
            title: file_name.to_owned(),
            files: vec![TrackFileView {
                file_path: file_name.to_owned(),
                format: "wav".to_owned(),
                ..Default::default()
            }],
            ..TrackView::default()
        }
    }

    #[test]
    fn embedded_covers_become_device_artwork() {
        let device = Device::new();
        device.audio("a.wav", true);
        device.audio("b.wav", true);
        device.audio("plain.wav", false);

        let tracks = ["a.wav", "b.wav", "plain.wav"].map(track);
        assert_eq!(device.reconcile(&tracks, QUIET), Vec::<String>::new());

        let artwork: Vec<_> = device
            .tracks()
            .into_iter()
            .map(|track| track.artwork_device_path)
            .collect();
        // Both covered tracks share one artwork; the plain one has none.
        let spec = rekordlib::artwork_spec(1).unwrap();
        assert_eq!(
            artwork,
            [
                spec.thumbnail_path.as_str(),
                spec.thumbnail_path.as_str(),
                ""
            ]
        );
        for (path, size) in [
            (&spec.thumbnail_path, spec.thumbnail_size),
            (&spec.ol_thumbnail_path, spec.thumbnail_size),
            (&spec.medium_path, spec.medium_size),
            (&spec.ol_medium_path, spec.medium_size),
        ] {
            let image = image::open(device.0.join(path.trim_start_matches('/'))).unwrap();
            assert_eq!(
                (image.width(), image.height()),
                (u32::from(size.0), u32::from(size.1))
            );
        }

        // A later push reuses the artwork for the same cover.
        device.audio("c.wav", true);
        let tracks = ["a.wav", "b.wav", "plain.wav", "c.wav"].map(track);
        assert_eq!(device.reconcile(&tracks, QUIET), Vec::<String>::new());
        let c = device
            .tracks()
            .into_iter()
            .find(|track| track.filename == "c.wav")
            .unwrap();
        assert_eq!(c.artwork_device_path, spec.thumbnail_path);
    }

    #[test]
    fn a_second_push_updates_and_removes() {
        let device = Device::new();
        device.audio("a.wav", false);
        device.audio("b.wav", false);

        let mut a = track("a.wav");
        a.tempo = 128.337;
        a.tags = vec!["peak".to_owned(), "vocal".to_owned()];
        assert_eq!(
            device.reconcile(&[a.clone(), track("b.wav")], QUIET),
            Vec::<String>::new()
        );
        let first = device.tracks();
        assert_eq!(first.len(), 2);
        let a_id = first.iter().find(|t| t.filename == "a.wav").unwrap().id;

        // Edit a, drop b.
        a.title = "Renamed".to_owned();
        a.rating = 4;
        a.color = 3;
        a.tags = vec!["vocal".to_owned(), "closer".to_owned()];
        assert_eq!(device.reconcile(&[a], QUIET), Vec::<String>::new());

        let second = device.tracks();
        assert_eq!(second.len(), 1);
        let current = &second[0];
        // The track is the same one, so playlists and history that name it still do.
        assert_eq!(current.id, a_id);
        assert_eq!(current.title, "Renamed");
        assert_eq!((current.rating, current.color), (4, 3));

        let mut export = Export::open(&device.0).unwrap();
        let tree = export.tags().unwrap();
        let mut names: Vec<_> = export
            .track_tag_ids(a_id)
            .unwrap()
            .into_iter()
            .map(|id| tree.iter().find(|tag| tag.id == id).unwrap().name.clone())
            .collect();
        names.sort();
        assert_eq!(names, ["closer", "vocal"]);
    }

    #[test]
    fn what_pino_did_not_export_survives_a_push() {
        let device = Device::new();
        device.audio("a.wav", false);
        assert_eq!(
            device.reconcile(&[track("a.wav")], QUIET),
            Vec::<String>::new()
        );

        // Another program adds a track, a playlist and a player setting.
        let quantize = rekordlib::sys::RL_SETTING_MY_QUANTIZE;
        let off = rekordlib::sys::RL_QUANTIZE_OFF;
        let foreign_id = {
            let mut export = Export::open(&device.0).unwrap();
            let foreign = export
                .add_track(&TrackInput {
                    title: "Foreign",
                    file_path: "/Contents/foreign.mp3",
                    ..TrackInput::default()
                })
                .unwrap();
            let playlist = export
                .create_playlist("Set", rekordlib::PlaylistNodeId::ROOT)
                .unwrap();
            export.add_track_to_playlist(playlist, foreign.id).unwrap();
            export.set_setting(quantize, off).unwrap();
            export.save().unwrap();
            foreign.id
        };

        // Pushing an empty library removes pino's track only.
        assert_eq!(device.reconcile(&[], QUIET), Vec::<String>::new());

        let tracks = device.tracks();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "Foreign");

        let mut export = Export::open(&device.0).unwrap();
        let playlists = export.playlists().unwrap();
        assert_eq!(playlists.len(), 1);
        assert_eq!(
            export.playlist_track_ids(playlists[0].id).unwrap(),
            [foreign_id]
        );
        assert_eq!(export.setting(quantize).unwrap(), Some(off));
    }

    #[test]
    fn analysis_gives_tracks_waveforms() {
        if !ffmpeg::check_available() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let device = Device::new();
        device.audio("a.wav", false);
        let options = DeviceOptions {
            analyze: true,
            jobs: 1,
        };
        assert_eq!(
            device.reconcile(&[track("a.wav")], options),
            Vec::<String>::new()
        );

        let tracks = device.tracks();
        assert!(tracks[0].has_analysis);
        let mut export = Export::open(&device.0).unwrap();
        let mut analysis = export.track_analysis(tracks[0].id).unwrap().unwrap();
        let preview = analysis
            .waveform(rekordlib::WaveformKind::PreviewMono)
            .unwrap();
        assert!(preview.is_some_and(|columns| !columns.is_empty()));
    }

    #[test]
    fn device_colors() {
        assert_eq!(device_color(0), rekordlib::color::NONE);
        assert_eq!(device_color(1), rekordlib::color::PINK);
        assert_eq!(device_color(8), rekordlib::color::PURPLE);
        assert_eq!(device_color(9), rekordlib::color::NONE);
    }
}
