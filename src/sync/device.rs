// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The Rekordbox export is the only record of a device's tracks: a second database beside it
//! would have to be kept in step with it. The export has no place for pino's track ids, though,
//! so a small manifest carries those.

use super::artwork::ArtworkStore;
use super::{SyncError, SyncProgress, SyncWarnings, pino_dir, today, track_identity_key};
use crate::bridge::{TrackFileView, TrackView};
use crate::ffmpeg;
use crate::format::SupportedFormat;
use rayon::iter::{IntoParallelRefIterator, ParallelIterator};
use rekordlib::{
    Analysis, CreateOptions, Export, Pcm, PerformanceData, Status, TagId, Track, TrackId,
    TrackInput, TrackPatch,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The tag category pino's tags live under on the device.
const TAG_CATEGORY: &str = "My Tags";

/// Decoding a track for analysis holds its samples in memory (about 200 MB for ten minutes), so
/// only a few run at once whatever the number of conversion jobs.
const MAX_ANALYSIS_JOBS: usize = 4;

/// Stored in `pino/device.toml`.
#[derive(Serialize, Deserialize, Default)]
struct Manifest {
    /// Device path → pino track id. Keyed by path because that is what identifies a track in
    /// the export.
    #[serde(default)]
    tracks: BTreeMap<String, String>,
    /// Cover hash → artwork id.
    #[serde(default)]
    artwork: BTreeMap<String, u32>,
}

impl Manifest {
    fn path(dest_dir: &Path) -> PathBuf {
        pino_dir(dest_dir).join("device.toml")
    }

    fn load(dest_dir: &Path) -> Option<Self> {
        std::fs::read_to_string(Self::path(dest_dir))
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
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

/// Options of [`Device::reconcile`].
#[derive(Clone, Copy)]
pub(super) struct DeviceOptions {
    /// Analyse tracks that have no analysis yet, so players show their waveforms.
    pub analyze: bool,
    pub jobs: usize,
}

/// Open the export at `dest_dir`, or start a new one when the device has none. Starting one
/// writes nothing until it is saved, so this is safe on a device that is only being read.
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
            let mut export = Export::create(dest_dir, &options)?;
            if e.status() == Status::DatabaseNotFound {
                keep_settings(dest_dir, &mut export);
            }
            Ok((export, Vec::new()))
        }
        Err(e) => Err(e.into()),
    }
}

/// A device that was only ever plugged into players has the settings they saved on it and no
/// database. A new export starts from the defaults, and saving it would put those over what the
/// user set up on the players.
fn keep_settings(dest_dir: &Path, export: &mut Export) {
    let Ok(mut on_device) = Export::open(dest_dir) else {
        return;
    };
    for def in super::settings::SETTINGS {
        if let Ok(Some(value)) = on_device.setting(def.id) {
            // A value the export refuses is not worth failing a push for.
            let _ = export.set_setting(def.id, value);
        }
    }
}

struct Wanted<'a> {
    tv: &'a TrackView,
    /// The device's copy was made from the library's file of the same format, so that file's
    /// bitrate and sample rate are the copy's. `None` if the library no longer has it.
    file: Option<&'a TrackFileView>,
    /// `/Contents/...`: the key a track has in the export.
    device_path: &'a str,
    filename: String,
    audio_file: PathBuf,
    file_type: u16,
    file_size: u32,
}

impl<'a> Wanted<'a> {
    /// `None` if the file's format isn't one pino can export.
    fn new(tv: &'a TrackView, device_path: &'a str, dest_dir: &Path) -> Option<Self> {
        let relative = Path::new(device_path.trim_start_matches('/'));
        let format = SupportedFormat::try_from(relative.extension()?.to_str()?).ok()?;
        let file = tv
            .files
            .iter()
            .find(|file| SupportedFormat::try_from(file.format.as_str()) == Ok(format));
        let filename = relative.file_name()?.to_str()?.to_owned();
        let audio_file = dest_dir.join(relative);
        let file_size = std::fs::metadata(&audio_file)
            .map_or(0, |m| u32::try_from(m.len()).unwrap_or(u32::MAX));

        Some(Self {
            tv,
            file,
            device_path,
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
            file_path: self.device_path,
            filename: &self.filename,
            artwork_device_path,
            analyze_date: if analysis.is_some() { today } else { "" },
            analysis,
            tempo: tv.tempo,
            bitrate: self.file.map_or(0, |file| file.bitrate),
            sample_rate: self.file.map_or(0, |file| file.sample_rate),
            sample_depth: sample_depth(&self.audio_file),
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

    /// Also says whether the patch carries an edit the user made, as opposed to a property of
    /// the file or a new analysis: only the former is worth reporting as an update.
    fn patch<'b>(
        &'b self,
        current: &Track,
        analysis: Option<&'b Analysis>,
        today: &'b str,
    ) -> (Option<TrackPatch<'b>>, bool) {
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
        // The export pads a short comment with spaces, to give the track's row its least size.
        if current.comment.trim_end() != tv.comment.trim_end() {
            patch.comment = Some(tv.comment.as_str());
            changed = true;
        }
        set!(isrc, tv.isrc.as_str());
        set!(lyricist, tv.lyricist.as_str());
        set!(mix_name, tv.mix_name.as_str());
        set!(release_date, tv.release_date.as_str());
        set!(track_number, tv.track_number);
        set!(disc_number, tv.disc_number);
        set!(year, tv.year);
        set!(rating, tv.rating.min(5));
        set!(color, device_color(tv.color));
        // The export stores hundredths of a BPM, so what it hands back is rounded.
        if (current.tempo - tv.tempo).abs() > 0.006 {
            patch.tempo = Some(tv.tempo);
            changed = true;
        }
        let edited = changed;

        set!(duration_secs, tv.duration_secs);
        set!(file_size, self.file_size);
        set!(file_type, self.file_type);
        if let Some(file) = self.file {
            set!(bitrate, file.bitrate);
            set!(sample_rate, file.sample_rate);
        }
        if let Some(analysis) = analysis {
            patch.analysis = Some(analysis);
            patch.analyze_date = Some(today);
            changed = true;
        }
        (changed.then_some(patch), edited)
    }
}

/// Lossy formats have none, and take the 16 bits every track used to be exported with.
fn sample_depth(audio_file: &Path) -> u16 {
    use lofty::config::ParseOptions;
    use lofty::file::AudioFile;
    use lofty::probe::Probe;

    Probe::open(audio_file)
        .ok()
        .and_then(|probe| {
            let options = ParseOptions::new().read_tags(false);
            probe.options(options).read().ok()
        })
        .and_then(|file| file.properties().bit_depth())
        .map_or(16, u16::from)
}

pub(super) struct DeviceTrack {
    pub id: String,
    pub audio_file: PathBuf,
    /// `None` if the export doesn't carry the track, which leaves the file's own tags.
    pub metadata: Option<TrackView>,
}

pub(super) struct Device<'a> {
    dest_dir: &'a Path,
    export: Export,
    /// As they were when the export was opened: the state to diff against.
    existing: Vec<Track>,
    manifest: Manifest,
}

impl<'a> Device<'a> {
    /// `None` if pino never pushed to the device.
    pub fn open(dest_dir: &'a Path) -> Result<Option<Self>, SyncError> {
        let Some(manifest) = Manifest::load(dest_dir) else {
            return Ok(None);
        };
        Self::with_manifest(dest_dir, manifest).map(Some)
    }

    pub fn open_or_new(dest_dir: &'a Path) -> Result<Self, SyncError> {
        let manifest = Manifest::load(dest_dir).unwrap_or_default();
        Self::with_manifest(dest_dir, manifest)
    }

    fn with_manifest(dest_dir: &'a Path, manifest: Manifest) -> Result<Self, SyncError> {
        let (export, existing) = open_export(dest_dir)?;
        Ok(Self {
            dest_dir,
            export,
            existing,
            manifest,
        })
    }

    pub fn track_ids(&self) -> HashSet<&str> {
        self.manifest.tracks.values().map(String::as_str).collect()
    }

    /// The names a new file in `Contents` must avoid, in lowercase because FAT and exFAT ignore
    /// case. Files the export names without pino having put them there count as well: copying
    /// over one would replace another program's track with ours under its row.
    pub fn taken_filenames(&self) -> HashSet<String> {
        let exported = self.existing.iter().map(|track| track.file_path.as_str());
        self.manifest
            .tracks
            .keys()
            .map(String::as_str)
            .chain(exported)
            .filter_map(|path| path.strip_prefix("/Contents/"))
            .filter(|name| !name.contains('/'))
            .map(str::to_lowercase)
            .collect()
    }

    pub fn record(&mut self, filename: &str, id: &str) {
        self.manifest
            .tracks
            .insert(format!("/Contents/{filename}"), id.to_owned());
    }

    pub fn save_manifest(&self) -> Result<(), SyncError> {
        self.manifest.save(self.dest_dir)
    }

    /// Two libraries that import the same music each make up their own ids, so a device one of
    /// them pushed to would look to the other like it holds none of its tracks. A match must be
    /// unambiguous (exactly one track of the library, not on the device already), since a wrong
    /// one would tie a track to another track's file. Nothing is saved here, so that a status
    /// check or a pull can use this without writing to the device.
    pub fn adopt_local_ids(&mut self, local_tracks: &[TrackView]) {
        let local_ids: HashSet<&str> = local_tracks.iter().map(|t| t.id.as_str()).collect();
        if self
            .manifest
            .tracks
            .values()
            .all(|id| local_ids.contains(id.as_str()))
        {
            return;
        }

        let mut local_by_key: HashMap<String, Vec<&TrackView>> = HashMap::new();
        for local in local_tracks {
            if let Some(key) = track_identity_key(local) {
                local_by_key.entry(key).or_default().push(local);
            }
        }
        let existing_by_path = by_path(&self.existing);
        let mut on_device: HashSet<String> = self.manifest.tracks.values().cloned().collect();

        for (path, id) in &mut self.manifest.tracks {
            if local_ids.contains(id.as_str()) {
                continue;
            }
            let Some(key) = existing_by_path
                .get(path.as_str())
                .and_then(|track| track_identity_key(&view_of(track, id, Vec::new())))
            else {
                continue;
            };
            if let Some([local]) = local_by_key.get(&key).map(Vec::as_slice)
                && on_device.insert(local.id.clone())
            {
                id.clone_from(&local.id);
            }
        }
    }

    pub fn missing_from(
        &mut self,
        local_ids: &HashSet<&str>,
    ) -> Result<Vec<DeviceTrack>, SyncError> {
        let tags = TagIndex::load(&mut self.export)?;
        let existing_by_path = by_path(&self.existing);

        let mut missing = Vec::new();
        for (path, id) in &self.manifest.tracks {
            if local_ids.contains(id.as_str()) {
                continue;
            }
            let metadata = match existing_by_path.get(path.as_str()) {
                Some(track) => {
                    let names = tags.names_of(&mut self.export, track.id)?;
                    Some(view_of(track, id, names))
                }
                None => None,
            };
            missing.push(DeviceTrack {
                id: id.clone(),
                audio_file: self.dest_dir.join(path.trim_start_matches('/')),
                metadata,
            });
        }
        Ok(missing)
    }

    /// The export is saved before any file is deleted: a player shown a track whose file is gone
    /// fails to load it, while a file the export does not name is harmless.
    pub fn remove(
        mut self,
        ids: &HashSet<String>,
        warnings: &SyncWarnings,
    ) -> Result<usize, SyncError> {
        let paths: Vec<String> = self
            .manifest
            .tracks
            .iter()
            .filter(|(_, id)| ids.contains(*id))
            .map(|(path, _)| path.clone())
            .collect();
        if paths.is_empty() {
            return Ok(0);
        }

        for track in &self.existing {
            if paths.contains(&track.file_path) {
                self.export.remove_track(track.id, true)?;
            }
        }
        self.export.save()?;

        for path in &paths {
            let audio_file = self.dest_dir.join(path.trim_start_matches('/'));
            match std::fs::remove_file(&audio_file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => warnings.push(format!("Could not delete {}: {e}", audio_file.display())),
            }
            self.manifest.tracks.remove(path);
        }
        self.manifest.save(self.dest_dir)?;
        Ok(paths.len())
    }

    /// Only the tracks both the manifest and `local_tracks` have are touched. The rest of the
    /// export belongs to someone else: playlists, play history and player settings to the user
    /// and their players, other tracks to the program or the library that put them there.
    ///
    /// Returns how many tracks had an edit of the user's applied.
    pub fn reconcile(
        mut self,
        local_tracks: &[TrackView],
        options: DeviceOptions,
        on_progress: &(dyn Fn(SyncProgress) + Sync),
        warnings: &SyncWarnings,
    ) -> Result<usize, SyncError> {
        let dest_dir = self.dest_dir;
        let existing_by_path = by_path(&self.existing);
        let local_by_id: HashMap<&str, &TrackView> =
            local_tracks.iter().map(|t| (t.id.as_str(), t)).collect();

        let mut wanted = Vec::new();
        for (path, id) in &self.manifest.tracks {
            let Some(tv) = local_by_id.get(id.as_str()) else {
                continue;
            };
            match Wanted::new(tv, path, dest_dir) {
                Some(track) => wanted.push(track),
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
                        .get(track.device_path)
                        .is_none_or(|current| !current.has_analysis)
                })
                .collect();
            analyze_tracks(&to_analyze, options.jobs, on_progress, warnings)
        } else {
            HashMap::new()
        };

        let mut artwork = ArtworkStore::new(
            dest_dir,
            &mut self.manifest.artwork,
            self.existing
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

        let export = &mut self.export;
        let today = today();
        let mut tags = TagIndex::load(export)?;
        let mut updated = 0usize;

        for (index, track) in wanted.iter().enumerate() {
            let title = &track.tv.title;
            let waveforms = analyses.get(&index);
            let mut edited = false;
            let (id, is_new) = if let Some(current) = existing_by_path.get(track.device_path) {
                let (patch, metadata_edited) = track.patch(current, waveforms, &today);
                if let Some(patch) = patch {
                    match export.update_track(current.id, &patch) {
                        Ok(()) => edited = metadata_edited,
                        Err(e) => {
                            warnings.push(format!("Failed to update '{title}' in device DB: {e}"));
                        }
                    }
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
            match tags.apply(export, id, &track.tv.tags, is_new) {
                Ok(retagged) => edited |= retagged && !is_new,
                Err(e) => warnings.push(format!("Failed to tag '{title}' in device DB: {e}")),
            }
            updated += usize::from(edited);
        }

        export.save()?;
        self.manifest.save(dest_dir)?;
        Ok(updated)
    }
}

/// The ids of pino's tracks on the device as [`Device::adopt_local_ids`] would leave them, or
/// `None` if pino never pushed to it.
///
/// The export is opened only if the device has a track whose id the library does not know.
/// Parsing it is what takes time on a slow drive, this runs every time the sync dialog looks at
/// a device, and it mostly looks at one this library is in step with.
pub(super) fn track_ids(
    dest_dir: &Path,
    local_tracks: &[TrackView],
) -> Result<Option<HashSet<String>>, SyncError> {
    let Some(mut manifest) = Manifest::load(dest_dir) else {
        return Ok(None);
    };
    let local_ids: HashSet<&str> = local_tracks.iter().map(|t| t.id.as_str()).collect();
    if !manifest
        .tracks
        .values()
        .all(|id| local_ids.contains(id.as_str()))
    {
        let mut device = Device::with_manifest(dest_dir, manifest)?;
        device.adopt_local_ids(local_tracks);
        manifest = device.manifest;
    }
    Ok(Some(manifest.tracks.into_values().collect()))
}

fn by_path(tracks: &[Track]) -> HashMap<&str, &Track> {
    tracks
        .iter()
        .map(|track| (track.file_path.as_str(), track))
        .collect()
}

fn view_of(track: &Track, id: &str, tags: Vec<String>) -> TrackView {
    TrackView {
        id: id.to_owned(),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        genre: track.genre.clone(),
        composer: track.composer.clone(),
        label: track.label.clone(),
        remixer: track.remixer.clone(),
        key: track.key.clone(),
        // The export pads a short comment with spaces, which are not the user's.
        comment: track.comment.trim_end().to_owned(),
        isrc: track.isrc.clone(),
        lyricist: track.lyricist.clone(),
        mix_name: track.mix_name.clone(),
        release_date: track.release_date.clone(),
        duration_secs: track.duration_secs,
        tempo: track.tempo,
        year: track.year,
        track_number: track.track_number,
        disc_number: track.disc_number,
        rating: track.rating,
        color: track.color,
        tags,
        ..TrackView::default()
    }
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
        .filter(|(_, track)| !existing_by_path.contains_key(track.device_path))
        .collect();
    let total = new_tracks.len();

    let mut covers = HashMap::new();
    for (done, &(index, track)) in new_tracks.iter().enumerate() {
        on_progress(SyncProgress {
            phase: "Resizing cover art",
            current: done + 1,
            total,
        });
        // The library's files before the device's copy: a copy converted to WAV or AIFF has
        // lost the cover that the file it was made from still carries.
        let sources = track
            .tv
            .files
            .iter()
            .map(|file| Path::new(&file.file_path))
            .chain([track.audio_file.as_path()]);
        let mut failure = None;
        for source in sources {
            match artwork.import_cover(source) {
                Ok(Some(path)) => {
                    covers.insert(index, path);
                    failure = None;
                    break;
                }
                Ok(None) => {}
                Err(e) => failure = Some(e),
            }
        }
        if let Some(e) = failure {
            warnings.push(format!("No artwork for '{}': {e}", track.tv.title));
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

    let total = tracks.len();
    let done = AtomicUsize::new(0);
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

    fn names_of(&self, export: &mut Export, track: TrackId) -> Result<Vec<String>, SyncError> {
        let by_id: HashMap<TagId, &str> = self
            .by_name
            .iter()
            .map(|(name, &id)| (id, name.as_str()))
            .collect();
        Ok(export
            .track_tag_ids(track)?
            .iter()
            .filter_map(|id| by_id.get(id).map(|&name| name.to_owned()))
            .collect())
    }

    /// Make the tags `track` carries in pino's category exactly `names`, returning whether that
    /// changed any. Tags of other categories are not touched.
    fn apply(
        &mut self,
        export: &mut Export,
        track: TrackId,
        names: &[String],
        is_new: bool,
    ) -> Result<bool, SyncError> {
        let names: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| !name.is_empty())
            .collect();
        if names.is_empty() && (is_new || self.by_name.is_empty()) {
            return Ok(false);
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
        Ok(!stale.is_empty() || !missing.is_empty())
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
    struct Usb(PathBuf);

    impl Usb {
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
            self.reconcile_counting(tracks, options).1
        }

        /// Push `tracks`, whose files are in `Contents` already, returning how many of the
        /// device's tracks that updated, and the warnings.
        fn reconcile_counting(
            &self,
            tracks: &[TrackView],
            options: DeviceOptions,
        ) -> (usize, Vec<String>) {
            let warnings = SyncWarnings::new();
            let mut device = Device::open_or_new(&self.0).unwrap();
            for track in tracks {
                device.record(&track.files[0].file_path, &track.id);
            }
            let updated = device
                .reconcile(tracks, options, &|_| {}, &warnings)
                .unwrap();
            (updated, warnings.into_vec())
        }

        fn tracks(&self) -> Vec<Track> {
            let mut export = Export::open(&self.0).unwrap();
            export.tracks().unwrap().map(Result::unwrap).collect()
        }
    }

    impl Drop for Usb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn track(file_name: &str) -> TrackView {
        TrackView {
            id: format!("id-{file_name}"),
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
        let device = Usb::new();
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
    fn a_cover_the_device_copy_lost_comes_from_the_library() {
        let device = Usb::new();
        device.audio("converted.wav", false);
        device.audio("original.wav", true);
        let mut converted = track("converted.wav");
        converted.files.push(TrackFileView {
            file_path: device
                .0
                .join("Contents/original.wav")
                .to_string_lossy()
                .into_owned(),
            format: "flac".to_owned(),
            ..Default::default()
        });
        assert_eq!(device.reconcile(&[converted], QUIET), Vec::<String>::new());
        assert_eq!(
            device.tracks()[0].artwork_device_path,
            rekordlib::artwork_spec(1).unwrap().thumbnail_path
        );
    }

    #[test]
    fn settings_saved_by_a_player_survive_the_first_push() {
        let device = Usb::new();
        // What a player leaves: settings, and no database.
        std::fs::create_dir_all(device.0.join("PIONEER")).unwrap();
        let jog_mode = rekordlib::sys::RL_SETTING_MY_JOG_MODE;
        let cdj = rekordlib::sys::RL_JOG_MODE_CDJ;
        crate::sync::settings::write_settings(&device.0, &[(jog_mode, cdj)]).unwrap();

        assert_eq!(device.reconcile(&[], QUIET), Vec::<String>::new());
        let mut export = Export::open(&device.0).unwrap();
        assert_eq!(export.setting(jog_mode).unwrap(), Some(cdj));
    }

    #[test]
    fn the_export_tells_a_24_bit_file_from_a_16_bit_one() {
        let device = Usb::new();
        device.audio("16.wav", false);
        let mut wav = crate::library::db_tests::silent_wav();
        // The same header, saying three bytes a sample.
        wav[28..32].copy_from_slice(&24_000u32.to_le_bytes());
        wav[32..34].copy_from_slice(&3u16.to_le_bytes());
        wav[34..36].copy_from_slice(&24u16.to_le_bytes());
        std::fs::write(device.0.join("Contents/24.wav"), wav).unwrap();

        let tracks = ["16.wav", "24.wav"].map(track);
        assert_eq!(device.reconcile(&tracks, QUIET), Vec::<String>::new());
        let mut depths: Vec<_> = device
            .tracks()
            .into_iter()
            .map(|track| (track.filename, track.sample_depth))
            .collect();
        depths.sort();
        assert_eq!(
            depths,
            [("16.wav".to_owned(), 16), ("24.wav".to_owned(), 24)]
        );
    }

    #[test]
    fn a_second_push_updates() {
        let device = Usb::new();
        device.audio("a.wav", false);
        device.audio("b.wav", false);

        let mut a = track("a.wav");
        a.tempo = 128.337;
        a.tags = vec!["peak".to_owned(), "vocal".to_owned()];
        let tracks = [a.clone(), track("b.wav")];
        assert_eq!(device.reconcile(&tracks, QUIET), Vec::<String>::new());
        let first = device.tracks();
        assert_eq!(first.len(), 2);
        let a_id = first.iter().find(|t| t.filename == "a.wav").unwrap().id;

        assert_eq!(device.reconcile_counting(&tracks, QUIET).0, 0);

        a.title = "Renamed".to_owned();
        a.rating = 4;
        a.color = 3;
        a.tags = vec!["vocal".to_owned(), "closer".to_owned()];
        let tracks = [a, track("b.wav")];
        assert_eq!(
            device.reconcile_counting(&tracks, QUIET),
            (1, Vec::<String>::new())
        );

        let second = device.tracks();
        assert_eq!(second.len(), 2);
        let current = second.iter().find(|t| t.filename == "a.wav").unwrap();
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

        // A change of tags alone counts as an update too.
        let mut retagged = tracks[0].clone();
        retagged.tags.pop();
        assert_eq!(
            device.reconcile_counting(&[retagged], QUIET),
            (1, Vec::<String>::new())
        );
    }

    #[test]
    fn what_pino_did_not_export_survives_a_push() {
        let device = Usb::new();
        device.audio("a.wav", false);
        let a = track("a.wav");
        assert_eq!(
            device.reconcile(std::slice::from_ref(&a), QUIET),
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

        // A push from a library that no longer has pino's track changes none of it, and leaves
        // that track on the device too.
        assert_eq!(device.reconcile(&[], QUIET), Vec::<String>::new());

        let mut titles: Vec<_> = device.tracks().into_iter().map(|t| t.title).collect();
        titles.sort();
        assert_eq!(titles, ["Foreign", "a.wav"]);

        let mut export = Export::open(&device.0).unwrap();
        let playlists = export.playlists().unwrap();
        assert_eq!(playlists.len(), 1);
        assert_eq!(
            export.playlist_track_ids(playlists[0].id).unwrap(),
            [foreign_id]
        );
        assert_eq!(export.setting(quantize).unwrap(), Some(off));

        // The device still knows the track is pino's, and only that one.
        let mut opened = Device::open(&device.0).unwrap().unwrap();
        let missing = opened.missing_from(&HashSet::new()).unwrap();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].id, a.id);
    }

    #[test]
    fn the_export_hands_back_what_was_pushed() {
        let device = Usb::new();
        device.audio("a.wav", false);
        let pushed = TrackView {
            title: "Tïtle 日本語".to_owned(),
            artist: "Artist".to_owned(),
            album: "Album".to_owned(),
            genre: "Genre".to_owned(),
            composer: "Composer".to_owned(),
            label: "Label".to_owned(),
            remixer: "Remixer".to_owned(),
            key: "Amin".to_owned(),
            comment: "A comment".to_owned(),
            isrc: "GBAYE0601498".to_owned(),
            lyricist: "Lyricist".to_owned(),
            mix_name: "Extended".to_owned(),
            release_date: "2024-01-15".to_owned(),
            duration_secs: 321,
            tempo: 128.25,
            year: 2024,
            track_number: 7,
            disc_number: 2,
            rating: 4,
            color: 3,
            tags: vec!["peak".to_owned(), "two words".to_owned()],
            ..track("a.wav")
        };
        assert_eq!(
            device.reconcile(std::slice::from_ref(&pushed), QUIET),
            Vec::<String>::new()
        );

        let mut opened = Device::open(&device.0).unwrap().unwrap();
        let mut missing = opened.missing_from(&HashSet::new()).unwrap();
        let pulled = missing.remove(0);
        assert_eq!(pulled.audio_file, device.0.join("Contents/a.wav"));
        let mut metadata = pulled.metadata.unwrap();
        metadata.tags.sort();
        // The export knows nothing of the library's own files.
        assert_eq!(
            metadata,
            TrackView {
                files: Vec::new(),
                ..pushed
            }
        );
    }

    #[test]
    fn a_track_another_library_pushed_takes_this_librarys_id() {
        let device = Usb::new();
        for name in ["a.wav", "b.wav", "c.wav"] {
            device.audio(name, false);
        }
        let described = |name: &str, id: &str, title: &str| TrackView {
            id: id.to_owned(),
            title: title.to_owned(),
            artist: "Artist".to_owned(),
            duration_secs: 200,
            ..track(name)
        };
        let theirs = [
            described("a.wav", "their-a", "One"),
            described("b.wav", "their-b", "Two"),
            described("c.wav", "shared", "Three"),
        ];
        assert_eq!(device.reconcile(&theirs, QUIET), Vec::<String>::new());

        // This library has the first track under its own id, the third under the same one, and
        // two tracks that could each be the second.
        let ours = [
            described("x.wav", "our-a", "one"),
            described("y.wav", "shared", "Three"),
            described("z.wav", "our-b1", "Two"),
            described("w.wav", "our-b2", "Two"),
        ];
        let mut opened = Device::open(&device.0).unwrap().unwrap();
        opened.adopt_local_ids(&ours);
        let mut ids: Vec<_> = opened.track_ids().into_iter().collect();
        ids.sort_unstable();
        assert_eq!(ids, ["our-a", "shared", "their-b"]);
    }

    #[test]
    fn a_device_pino_never_pushed_to_is_unknown() {
        let device = Usb::new();
        assert!(Device::open(&device.0).unwrap().is_none());
        // Looking wrote nothing.
        assert!(!device.0.join("PIONEER").exists());
        assert!(!device.0.join("pino").exists());
    }

    #[test]
    fn analysis_gives_tracks_waveforms() {
        if !ffmpeg::check_available() {
            eprintln!("ffmpeg not found; skipping");
            return;
        }
        let device = Usb::new();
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
