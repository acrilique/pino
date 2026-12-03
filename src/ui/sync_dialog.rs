// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The sync dialog: pushing to a device, pulling from it, and its player settings.

use super::library::progress_row;
use super::task::run_with_progress;
use crate::bridge::TrackView;
use crate::format::SupportedFormat;
use crate::library::Library;
use crate::sync::settings::{self, DeviceSetting, SettingFile};
use crate::sync::{self, SyncProgress, SyncStatus};
use crate::{ffmpeg, prefs};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FORMATS: [(SupportedFormat, &str); 5] = [
    (SupportedFormat::Mp3, "MP3"),
    (SupportedFormat::Wav, "WAV"),
    (SupportedFormat::Aiff, "AIFF"),
    (SupportedFormat::M4a, "AAC/M4A"),
    (SupportedFormat::Flac, "FLAC"),
];

const MAX_JOBS: usize = 32;

/// Sent to whoever shows the library.
pub enum SyncDialogEvent {
    /// A pull or a push added tracks or files to the library.
    LibraryChanged,
}

#[derive(Clone, Copy, PartialEq)]
enum LogKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Copy, PartialEq)]
enum Pane {
    Sync,
    Settings,
}

/// The player settings of the device, as last read from it.
#[derive(Default)]
enum DeviceSettings {
    /// Not read yet for the current destination.
    #[default]
    Unread,
    Reading,
    Read(settings::DeviceSettings),
    Failed(String),
}

// Independent switches and states of a form, not a state machine in disguise.
#[allow(clippy::struct_excessive_bools)]
pub struct SyncDialog {
    lib: Arc<Library>,
    dest: Entity<InputState>,
    dest_dir: String,
    /// The formats each track of the library has a file in.
    track_formats: Vec<Vec<SupportedFormat>>,

    format_enabled: [bool; 5],
    auto_convert: bool,
    convert_to: Option<SupportedFormat>,
    analyze: bool,
    jobs: usize,
    /// A conversion was asked for and ffmpeg was not found.
    ffmpeg_missing: bool,

    pushing: bool,
    pulling: bool,
    removing: bool,
    /// Removing from the device was asked for once, and deletes only when asked again.
    confirm_remove: bool,
    checking: bool,
    /// Counts the device checks, so that the answer to an old one is dropped.
    check_generation: u64,
    status: Option<SyncStatus>,
    dest_error: Option<String>,
    progress: Option<SyncProgress>,
    log: Vec<(LogKind, SharedString)>,

    pane: Pane,
    settings: DeviceSettings,
    /// Settings changed here and not yet written to the device.
    pending_settings: HashMap<u32, u32>,
    saving_settings: bool,

    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SyncDialogEvent> for SyncDialog {}

#[cfg(test)]
impl SyncDialog {
    /// How many setting changes wait to be saved.
    pub fn pending_settings(&self) -> usize {
        self.pending_settings.len()
    }

    /// The device's settings were read.
    pub fn has_settings(&self) -> bool {
        matches!(self.settings, DeviceSettings::Read(_))
    }
}

impl SyncDialog {
    pub fn new(lib: Arc<Library>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dest_dir = prefs::load_dest_dir();
        let dest = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("/path/to/usb")
                .default_value(dest_dir.clone())
        });
        let subscription =
            cx.subscribe_in(&dest, window, |dialog, dest, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    let typed = dest.read(cx).value().trim().to_owned();
                    dialog.set_dest(typed, cx);
                }
            });

        let mut dialog = Self {
            lib,
            dest,
            dest_dir,
            track_formats: Vec::new(),
            format_enabled: [true, true, true, true, false],
            auto_convert: true,
            convert_to: None,
            analyze: true,
            jobs: std::thread::available_parallelism().map_or(4, std::num::NonZero::get),
            ffmpeg_missing: false,
            pushing: false,
            pulling: false,
            removing: false,
            confirm_remove: false,
            checking: false,
            check_generation: 0,
            status: None,
            dest_error: None,
            progress: None,
            log: Vec::new(),
            pane: Pane::Sync,
            settings: DeviceSettings::Unread,
            pending_settings: HashMap::new(),
            saving_settings: false,
            _subscriptions: vec![subscription],
        };
        dialog.check_device(cx);
        dialog
    }

    /// A push, a pull or a removal is running.
    pub fn is_busy(&self) -> bool {
        self.pushing || self.pulling || self.removing
    }

    /// Something is writing to the device. Saving the settings counts: it opens the export on
    /// its own, and of two copies of an export saved in turn the second undoes the first.
    fn device_locked(&self) -> bool {
        self.is_busy() || self.saving_settings
    }

    /// Tell the dialog what the library holds, to count the tracks a push would convert.
    pub fn set_tracks(&mut self, tracks: &[TrackView], cx: &mut Context<Self>) {
        self.track_formats = tracks
            .iter()
            .map(|track| {
                track
                    .files
                    .iter()
                    .filter_map(|file| SupportedFormat::try_from(file.format.as_str()).ok())
                    .collect()
            })
            .collect();
        cx.notify();
    }

    /// The dialog is about to be shown.
    pub fn opened(&mut self, cx: &mut Context<Self>) {
        if !self.is_busy() {
            self.check_device(cx);
        }
    }

    fn enabled_formats(&self) -> Vec<SupportedFormat> {
        FORMATS
            .iter()
            .zip(self.format_enabled)
            .filter(|(_, enabled)| *enabled)
            .map(|((format, _), _)| *format)
            .collect()
    }

    /// How many tracks have no file in any of the allowed formats.
    fn need_conversion(&self) -> usize {
        let allowed = self.enabled_formats();
        if allowed.is_empty() {
            return 0;
        }
        self.track_formats
            .iter()
            .filter(|formats| !formats.iter().any(|format| allowed.contains(format)))
            .count()
    }

    fn log(&mut self, kind: LogKind, message: impl Into<SharedString>) {
        self.log.push((kind, message.into()));
    }

    // ── Destination ──────────────────────────────────────────────────────────

    fn set_dest(&mut self, dest_dir: String, cx: &mut Context<Self>) {
        if dest_dir == self.dest_dir {
            return;
        }
        self.dest_dir = dest_dir;
        if !self.dest_dir.is_empty() {
            prefs::save_dest_dir(&self.dest_dir);
        }
        self.settings = DeviceSettings::Unread;
        self.pending_settings.clear();
        self.check_device(cx);
        if self.pane == Pane::Settings {
            self.read_settings(cx);
        }
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select".into()),
        });
        cx.spawn_in(window, async move |dialog, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let dest_dir = path.to_string_lossy().into_owned();
            dialog
                .update_in(cx, |dialog, window, cx| {
                    dialog.dest.update(cx, |dest, cx| {
                        dest.set_value(dest_dir.clone(), window, cx);
                    });
                    dialog.set_dest(dest_dir, cx);
                })
                .ok();
        })
        .detach();
    }

    /// Count what a push and a pull would move between the library and the device.
    fn check_device(&mut self, cx: &mut Context<Self>) {
        self.check_generation += 1;
        self.confirm_remove = false;
        self.status = None;
        self.dest_error = None;
        self.checking = false;
        cx.notify();
        if self.dest_dir.is_empty() {
            return;
        }
        let dest = PathBuf::from(&self.dest_dir);
        if !dest.is_dir() {
            self.dest_error = Some(format!("Cannot access \"{}\".", self.dest_dir));
            return;
        }

        self.checking = true;
        let generation = self.check_generation;
        let lib = self.lib.clone();
        let check = cx.background_spawn(async move { sync::check_sync_status(&lib, &dest) });
        cx.spawn(async move |dialog, cx| {
            let result = check.await;
            dialog
                .update(cx, |dialog, cx| {
                    if dialog.check_generation != generation {
                        return;
                    }
                    dialog.checking = false;
                    match result {
                        Ok(status) => dialog.status = Some(status),
                        Err(e) => dialog.dest_error = Some(format!("Error checking device: {e}")),
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    // ── Push and pull ────────────────────────────────────────────────────────

    /// Check what was chosen, then push, or say what is wrong.
    fn push_clicked(&mut self, cx: &mut Context<Self>) {
        if self.ffmpeg_missing {
            // Asked again after the warning: go on without converting.
            self.ffmpeg_missing = false;
            self.push(None, cx);
            return;
        }

        let allowed = self.enabled_formats();
        if allowed.is_empty() {
            self.log(LogKind::Error, "Select at least one allowed format.");
            cx.notify();
            return;
        }
        let convert_to = if self.auto_convert && self.need_conversion() > 0 {
            let Some(format) = self.convert_to else {
                self.log(LogKind::Error, "Select a conversion target format.");
                cx.notify();
                return;
            };
            if !allowed.contains(&format) {
                self.log(
                    LogKind::Error,
                    "Conversion target must be one of the allowed formats.",
                );
                cx.notify();
                return;
            }
            Some(format)
        } else {
            None
        };

        if convert_to.is_some() && !ffmpeg::check_available() {
            self.ffmpeg_missing = true;
            cx.notify();
        } else {
            self.push(convert_to, cx);
        }
    }

    fn push(&mut self, convert_to: Option<SupportedFormat>, cx: &mut Context<Self>) {
        let config = sync::SyncConfig {
            supported_formats: self.enabled_formats(),
            convert_to,
            jobs: self.jobs,
            analyze: self.analyze,
        };
        let lib = self.lib.clone();
        let dest = PathBuf::from(&self.dest_dir);
        self.log.clear();
        self.progress = None;
        self.pushing = true;
        cx.notify();

        run_with_progress(
            cx,
            move |on_progress| sync::sync(&lib, &dest, &config, on_progress),
            Self::show_progress,
            |dialog, result, cx| {
                dialog.pushing = false;
                dialog.progress = None;
                match result {
                    Ok(result) => {
                        dialog.log(LogKind::Success, result.to_string());
                        for warning in &result.warnings {
                            dialog.log(LogKind::Warning, warning.clone());
                        }
                        if result.converted > 0 {
                            // The converted files are new files of their tracks.
                            cx.emit(SyncDialogEvent::LibraryChanged);
                        }
                    }
                    Err(e) => dialog.log(LogKind::Error, format!("Sync failed: {e}")),
                }
                // What was read may be the defaults of a device that had no export until now.
                dialog.settings = DeviceSettings::Unread;
                dialog.check_device(cx);
            },
        );
    }

    fn pull(&mut self, cx: &mut Context<Self>) {
        let lib = self.lib.clone();
        let dest = PathBuf::from(&self.dest_dir);
        self.log.clear();
        self.log(LogKind::Info, "Pulling tracks from device...");
        self.progress = None;
        self.pulling = true;
        cx.notify();

        run_with_progress(
            cx,
            move |on_progress| sync::pull_from_remote(&lib, &dest, on_progress),
            Self::show_progress,
            |dialog, result, cx| {
                dialog.pulling = false;
                dialog.progress = None;
                match result {
                    Ok(result) => {
                        dialog.log(
                            LogKind::Success,
                            format!("Pulled {} track(s) from device.", result.pulled),
                        );
                        for warning in &result.warnings {
                            dialog.log(LogKind::Warning, warning.clone());
                        }
                        if result.pulled > 0 {
                            cx.emit(SyncDialogEvent::LibraryChanged);
                        }
                    }
                    Err(e) => dialog.log(LogKind::Error, format!("Pull failed: {e}")),
                }
                dialog.check_device(cx);
            },
        );
    }

    /// Asked twice, since what is deleted from the device (files, playlist and history entries)
    /// does not come back.
    fn remove_clicked(&mut self, cx: &mut Context<Self>) {
        if !self.confirm_remove {
            self.confirm_remove = true;
            cx.notify();
            return;
        }
        self.confirm_remove = false;

        let lib = self.lib.clone();
        let dest = PathBuf::from(&self.dest_dir);
        self.log.clear();
        self.progress = None;
        self.removing = true;
        cx.notify();

        run_with_progress(
            cx,
            move |_| sync::remove_from_device(&lib, &dest),
            Self::show_progress,
            |dialog, result, cx| {
                dialog.removing = false;
                match result {
                    Ok(result) => {
                        dialog.log(
                            LogKind::Success,
                            format!("Removed {} track(s) from device.", result.removed),
                        );
                        for warning in &result.warnings {
                            dialog.log(LogKind::Warning, warning.clone());
                        }
                    }
                    Err(e) => dialog.log(LogKind::Error, format!("Removal failed: {e}")),
                }
                dialog.check_device(cx);
            },
        );
    }

    fn show_progress(&mut self, progress: SyncProgress, cx: &mut Context<Self>) {
        self.progress = Some(progress);
        cx.notify();
    }

    // ── Player settings ──────────────────────────────────────────────────────

    fn show_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        self.pane = pane;
        if pane == Pane::Settings && matches!(self.settings, DeviceSettings::Unread) {
            self.read_settings(cx);
        }
        cx.notify();
    }

    fn read_settings(&mut self, cx: &mut Context<Self>) {
        if self.dest_dir.is_empty() {
            self.settings = DeviceSettings::Unread;
            return;
        }
        self.settings = DeviceSettings::Reading;
        cx.notify();
        let dest = PathBuf::from(&self.dest_dir);
        let read = cx.background_spawn({
            let dest = dest.clone();
            async move { settings::read_settings(&dest) }
        });
        cx.spawn(async move |dialog, cx| {
            let result = read.await;
            dialog
                .update(cx, |dialog, cx| {
                    // The destination changed while the device was being read.
                    if Path::new(&dialog.dest_dir) != dest {
                        return;
                    }
                    dialog.settings = match result {
                        Ok(settings) => DeviceSettings::Read(settings),
                        Err(e) => DeviceSettings::Failed(e.to_string()),
                    };
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        let changes: Vec<(u32, u32)> = self
            .pending_settings
            .iter()
            .map(|(&id, &v)| (id, v))
            .collect();
        let dest = PathBuf::from(&self.dest_dir);
        self.saving_settings = true;
        cx.notify();
        let write = cx.background_spawn(async move { settings::write_settings(&dest, &changes) });
        cx.spawn(async move |dialog, cx| {
            let result = write.await;
            dialog
                .update(cx, |dialog, cx| {
                    dialog.saving_settings = false;
                    match result {
                        Ok(()) => {
                            dialog.pending_settings.clear();
                            dialog.read_settings(cx);
                        }
                        Err(e) => {
                            dialog.settings = DeviceSettings::Failed(format!(
                                "The settings could not be saved: {e}"
                            ));
                        }
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    // ── Rendering ────────────────────────────────────────────────────────────

    fn render_destination(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.is_busy();
        v_flex()
            .gap_1()
            .child(field_label("Destination", cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.dest).id("dest").disabled(busy)),
                    )
                    .child(
                        Button::new("browse")
                            .label("Browse")
                            .disabled(busy)
                            .on_click(cx.listener(|dialog, _: &ClickEvent, window, cx| {
                                dialog.browse(window, cx);
                            })),
                    )
                    .child(
                        Button::new("recheck")
                            .icon(IconName::Redo)
                            .tooltip("Re-check device")
                            .disabled(busy || self.checking)
                            .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| {
                                dialog.check_device(cx);
                            })),
                    ),
            )
    }

    /// What a push and a pull would do, or why that is not known.
    fn render_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.dest_dir.is_empty() {
            return None;
        }
        let theme = cx.theme();
        if let Some(error) = &self.dest_error {
            return Some(status_line("✕", error.clone(), theme.danger).into_any_element());
        }
        if self.checking {
            let line = status_line("⟳", "Checking device...", theme.muted_foreground);
            return Some(line.into_any_element());
        }
        let status = self.status?;
        if status.to_push == 0 && status.to_pull == 0 && status.removed == 0 {
            if self.is_busy() || !self.log.is_empty() {
                return None;
            }
            let line = status_line("✓", "Everything is up to date.", theme.success);
            return Some(line.into_any_element());
        }
        Some(
            v_flex()
                .gap_1()
                .when(status.to_push > 0, |this| {
                    this.child(status_line(
                        "↑",
                        format!("{} track(s) to push to device", status.to_push),
                        theme.foreground,
                    ))
                })
                .when(status.to_pull > 0, |this| {
                    this.child(status_line(
                        "↓",
                        format!("{} track(s) on device not in your library", status.to_pull),
                        theme.foreground,
                    ))
                })
                .when(status.removed > 0, |this| {
                    this.child(status_line(
                        "✕",
                        format!(
                            "{} track(s) removed from your library still on device",
                            status.removed
                        ),
                        theme.foreground,
                    ))
                })
                .into_any_element(),
        )
    }

    fn render_push(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let need_conversion = self.need_conversion();
        let busy = self.is_busy();
        let push_label: SharedString = if self.pushing {
            "Pushing...".into()
        } else if self.ffmpeg_missing {
            format!("Push without conversion (skip {need_conversion} files)").into()
        } else {
            "Push to device".into()
        };

        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(field_label("Allowed formats", cx))
                    .child(
                        h_flex()
                            .gap_4()
                            .flex_wrap()
                            .children(FORMATS.iter().enumerate().map(|(format_ix, (_, name))| {
                                Checkbox::new(("format", format_ix))
                                    .label(*name)
                                    .checked(self.format_enabled[format_ix])
                                    .disabled(busy)
                                    .on_click(cx.listener(move |dialog, checked: &bool, _, cx| {
                                        dialog.format_enabled[format_ix] = *checked;
                                        cx.notify();
                                    }))
                            })),
                    ),
            )
            .child(
                Checkbox::new("analyze")
                    .label("Generate waveforms (needs ffmpeg)")
                    .checked(self.analyze)
                    .disabled(busy)
                    .on_click(cx.listener(|dialog, checked: &bool, _, cx| {
                        dialog.analyze = *checked;
                        cx.notify();
                    })),
            )
            .when(need_conversion > 0 && !self.ffmpeg_missing, |this| {
                this.child(self.render_conversion(need_conversion, cx))
            })
            .when(self.ffmpeg_missing && !self.pushing, |this| {
                this.child(
                    div().text_sm().text_color(cx.theme().danger).child(
                        "ffmpeg is required for audio conversion but was not found in PATH.",
                    ),
                )
            })
            .child(
                Button::new("push")
                    .primary()
                    .label(push_label)
                    .disabled(self.device_locked())
                    .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| {
                        dialog.push_clicked(cx);
                    })),
            )
    }

    /// The choices for tracks that have no file in an allowed format.
    fn render_conversion(
        &self,
        need_conversion: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.is_busy();
        v_flex()
            .gap_2()
            .p_3()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().warning)
            .child(div().text_sm().child(format!(
                "{need_conversion} track(s) have no file in any of the selected formats."
            )))
            .child(
                Checkbox::new("auto-convert")
                    .label("Convert them during sync to")
                    .checked(self.auto_convert)
                    .disabled(busy)
                    .on_click(cx.listener(|dialog, checked: &bool, _, cx| {
                        dialog.auto_convert = *checked;
                        cx.notify();
                    })),
            )
            .when(self.auto_convert, |this| {
                this.child(
                    h_flex().gap_1().children(
                        FORMATS
                            .iter()
                            .enumerate()
                            .filter(|(format_ix, _)| self.format_enabled[*format_ix])
                            .map(|(format_ix, &(format, name))| {
                                Button::new(("convert-to", format_ix))
                                    .small()
                                    .label(name)
                                    .selected(self.convert_to == Some(format))
                                    .disabled(busy)
                                    .on_click(cx.listener(move |dialog, _: &ClickEvent, _, cx| {
                                        dialog.convert_to = Some(format);
                                        cx.notify();
                                    }))
                            }),
                    ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(field_label("Parallel jobs", cx))
                        .child(
                            Button::new("fewer-jobs")
                                .small()
                                .icon(IconName::Minus)
                                .disabled(busy || self.jobs <= 1)
                                .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| {
                                    dialog.jobs = dialog.jobs.saturating_sub(1).max(1);
                                    cx.notify();
                                })),
                        )
                        .child(div().w(px(24.)).text_center().child(self.jobs.to_string()))
                        .child(
                            Button::new("more-jobs")
                                .small()
                                .icon(IconName::Plus)
                                .disabled(busy || self.jobs >= MAX_JOBS)
                                .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| {
                                    dialog.jobs = (dialog.jobs + 1).min(MAX_JOBS);
                                    cx.notify();
                                })),
                        ),
                )
            })
    }

    fn render_log(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .id("sync-log")
            .max_h(px(180.))
            .overflow_y_scroll()
            .gap_1()
            .p_2()
            .rounded(theme.radius)
            .bg(theme.muted)
            .text_sm()
            .children(self.log.iter().map(|(kind, message)| {
                let color = match kind {
                    LogKind::Info => theme.muted_foreground,
                    LogKind::Success => theme.success,
                    LogKind::Warning => theme.warning,
                    LogKind::Error => theme.danger,
                };
                div().text_color(color).child(message.clone())
            }))
    }

    fn render_sync_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = !self.dest_dir.is_empty() && !self.checking && self.dest_error.is_none();
        let status = self.status.filter(|_| ready);
        v_flex()
            .gap_4()
            .children(self.render_status(cx))
            .when(status.is_some_and(|status| status.to_pull > 0), |this| {
                this.child(
                    Button::new("pull")
                        .label(if self.pulling {
                            "Pulling..."
                        } else {
                            "Pull from device"
                        })
                        .disabled(self.device_locked())
                        .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| dialog.pull(cx))),
                )
            })
            .when_some(
                status.map(|status| status.removed).filter(|n| *n > 0),
                |this, removed| {
                    let label: SharedString = if self.removing {
                        "Removing...".into()
                    } else if self.confirm_remove {
                        format!("Delete {removed} track(s) and their files from the device").into()
                    } else {
                        "Remove from device".into()
                    };
                    this.child(
                        Button::new("remove")
                            .when(self.confirm_remove, Button::danger)
                            .label(label)
                            .disabled(self.device_locked())
                            .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| {
                                dialog.remove_clicked(cx);
                            })),
                    )
                },
            )
            // Also with nothing new to push: a push carries edits to the device too, and
            // analyses tracks that have no waveform there yet.
            .when(status.is_some(), |this| this.child(self.render_push(cx)))
            .when(self.is_busy(), |this| {
                this.child(progress_row("sync-progress", self.progress.as_ref(), cx))
            })
            .when(!self.log.is_empty(), |this| this.child(self.render_log(cx)))
    }

    fn render_settings_pane(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let message = |text: SharedString, color: Hsla| {
            div()
                .text_sm()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let device_settings = match &self.settings {
            DeviceSettings::Unread => {
                return message("Choose a destination to see its settings.".into(), muted);
            }
            DeviceSettings::Reading => return message("Reading device...".into(), muted),
            DeviceSettings::Failed(error) => {
                return v_flex()
                    .gap_2()
                    .child(message(
                        "The player settings could not be read.".into(),
                        muted,
                    ))
                    .child(message(error.clone().into(), cx.theme().danger))
                    .into_any_element();
            }
            DeviceSettings::Read(read) => read,
        };
        let new_export = device_settings.new_export;
        let device_settings = &device_settings.settings;

        let dialog = cx.entity();
        let pending = self.pending_settings.len();
        let locked = self.device_locked();
        v_flex()
            .gap_3()
            .when(new_export, |this| {
                this.child(message(
                    "This device has no export yet. These are the defaults: change them now, \
                     or after pushing."
                        .into(),
                    muted,
                ))
            })
            .child(
                v_flex()
                    .id("device-settings")
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .gap_3()
                    .children(SettingFile::ALL.into_iter().map(|file| {
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(file.label()),
                            )
                            .children(
                                device_settings
                                    .iter()
                                    .filter(|setting| setting.def.file == file)
                                    .map(|setting| {
                                        self.render_setting(setting, locked, dialog.clone(), cx)
                                    }),
                            )
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("save-settings")
                            .primary()
                            .label(if self.saving_settings {
                                "Saving...".to_owned()
                            } else if pending == 0 {
                                "Save to device".to_owned()
                            } else {
                                format!("Save {pending} change(s) to device")
                            })
                            .disabled(locked || pending == 0)
                            .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| {
                                dialog.save_settings(cx);
                            })),
                    )
                    .child(
                        Button::new("discard-settings")
                            .label("Discard")
                            .disabled(locked || pending == 0)
                            .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| {
                                dialog.pending_settings.clear();
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// One setting: its name, and a menu of the values it takes.
    fn render_setting(
        &self,
        setting: &DeviceSetting,
        locked: bool,
        dialog: Entity<Self>,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let def = setting.def;
        let pending = self.pending_settings.get(&def.id).copied();
        let current = pending.or(setting.value);
        let label_of = |value: u32| {
            def.options
                .iter()
                .find(|(option, _)| *option == value)
                // A byte some other program wrote.
                .map_or_else(|| format!("{value:#04x}"), |(_, label)| (*label).to_owned())
        };
        let device_value = setting.value;

        h_flex()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    // A change waiting to be saved stands out.
                    .when(pending.is_some(), |label| {
                        label.text_color(cx.theme().primary)
                    })
                    .child(def.label),
            )
            .child(
                Button::new(("setting", def.id as usize))
                    .small()
                    .label(current.map_or_else(|| "Not set".to_owned(), label_of))
                    .dropdown_caret(true)
                    .disabled(locked)
                    .dropdown_menu(move |menu: PopupMenu, _, _| {
                        def.options.iter().fold(menu, |menu, &(value, label)| {
                            let dialog = dialog.clone();
                            menu.item(
                                PopupMenuItem::new(label)
                                    .checked(current == Some(value))
                                    .on_click(move |_, _, cx| {
                                        dialog.update(cx, |dialog, cx| {
                                            if device_value == Some(value) {
                                                dialog.pending_settings.remove(&def.id);
                                            } else {
                                                dialog.pending_settings.insert(def.id, value);
                                            }
                                            cx.notify();
                                        });
                                    }),
                            )
                        })
                    }),
            )
    }
}

fn field_label(text: &'static str, cx: &App) -> impl IntoElement + use<> {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn status_line(icon: &'static str, text: impl Into<SharedString>, color: Hsla) -> gpui_kit::Div {
    h_flex()
        .gap_2()
        .text_color(color)
        .child(icon)
        .child(text.into())
}

impl Render for SyncDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = self.pane;
        let busy = self.is_busy();
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("pane-sync")
                            .small()
                            .label("Sync")
                            .selected(pane == Pane::Sync)
                            .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| {
                                dialog.show_pane(Pane::Sync, cx);
                            })),
                    )
                    .child(
                        Button::new("pane-settings")
                            .small()
                            .label("Player settings")
                            .selected(pane == Pane::Settings)
                            .disabled(busy)
                            .on_click(cx.listener(|dialog, _: &ClickEvent, _, cx| {
                                dialog.show_pane(Pane::Settings, cx);
                            })),
                    ),
            )
            .child(self.render_destination(cx))
            .child(match pane {
                Pane::Sync => self.render_sync_pane(cx).into_any_element(),
                Pane::Settings => self.render_settings_pane(cx),
            })
    }
}
