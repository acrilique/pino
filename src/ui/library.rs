// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The main view: the toolbar and the track table.

use super::sync_dialog::{SyncDialog, SyncDialogEvent};
use super::table::TrackTable;
use super::task::run_with_progress;
use crate::bridge::TrackView;
use crate::library::Library;
use crate::sync::{self, SyncProgress};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::table::{DataTable, TableEvent, TableState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, ClickEvent, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Window, div, px,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// How long typing must pause before the search runs.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);

pub struct LibraryView {
    lib: Arc<Library>,
    table: Entity<TableState<TrackTable>>,
    search: Entity<InputState>,
    sync: Entity<SyncDialog>,
    /// An import is running.
    importing: bool,
    progress: Option<SyncProgress>,
    /// The pending search, replaced (and so cancelled) by the next keystroke.
    search_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl LibraryView {
    pub fn new(
        lib: Arc<Library>,
        tracks: Vec<TrackView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search tracks…"));
        let edit_input = cx.new(|cx| InputState::new(window, cx));
        let tag_input = cx.new(|cx| InputState::new(window, cx).placeholder("Add tag…"));
        let sync = cx.new(|cx| {
            let mut sync = SyncDialog::new(lib.clone(), window, cx);
            sync.set_tracks(&tracks, cx);
            sync
        });

        let table = cx.new(|cx| {
            let delegate =
                TrackTable::new(lib.clone(), tracks, edit_input.clone(), tag_input.clone());
            TableState::new(delegate, window, cx)
                // The delegate keeps its own selection, of several rows.
                .row_selectable(false)
                .col_selectable(false)
                .col_resizable(true)
                .col_movable(true)
                .sortable(true)
        });
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |view, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    view.search_changed(cx);
                }
            }),
            cx.subscribe_in(&edit_input, window, {
                let table = table.clone();
                move |_, _, event: &InputEvent, _, cx| {
                    table.update(cx, |table, cx| {
                        table.delegate_mut().on_edit_input(event, cx);
                    });
                }
            }),
            cx.subscribe_in(&tag_input, window, {
                let table = table.clone();
                move |_, _, event: &InputEvent, window, cx| {
                    table.update(cx, |table, cx| {
                        table.delegate_mut().on_tag_input(event, window, cx);
                    });
                }
            }),
            cx.subscribe_in(&table, window, |_, table, event: &TableEvent, _, cx| {
                if let TableEvent::ColumnWidthsChanged(widths) = event {
                    table.update(cx, |table, _| table.delegate_mut().set_widths(widths));
                }
            }),
            // The track count in the toolbar follows the table.
            cx.observe(&table, |_, _, cx| cx.notify()),
            cx.subscribe(&sync, |view, _, event: &SyncDialogEvent, cx| match event {
                SyncDialogEvent::LibraryChanged => view.reload(cx),
            }),
        ];

        Self {
            lib,
            table,
            search,
            sync,
            importing: false,
            progress: None,
            search_task: None,
            _subscriptions: subscriptions,
        }
    }

    /// Show the tracks that match `query`, or all of them when it is empty.
    fn load_tracks(&mut self, query: String, delay: Duration, cx: &mut Context<Self>) {
        let lib = self.lib.clone();
        self.search_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(delay).await;
            let tracks = cx
                .background_spawn(async move {
                    if query.is_empty() {
                        lib.all_tracks()
                    } else {
                        lib.search_tracks(&query)
                    }
                    .unwrap_or_default()
                })
                .await;
            view.update(cx, |view, cx| {
                // The search hides tracks from the table, not from a sync.
                if view.search.read(cx).value().trim().is_empty() {
                    view.sync
                        .update(cx, |sync, cx| sync.set_tracks(&tracks, cx));
                }
                view.table.update(cx, |table, cx| {
                    table.delegate_mut().set_tracks(tracks);
                    cx.notify();
                });
            })
            .ok();
        }));
    }

    fn search_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_owned();
        self.load_tracks(query, SEARCH_DEBOUNCE, cx);
    }

    /// Load the tracks again, as the search currently filters them.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_owned();
        self.load_tracks(query, Duration::ZERO, cx);
    }

    /// Ask for a folder, or for files, and import the audio in them.
    fn import(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.importing {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: !folder,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            view.update_in(cx, |view, window, cx| {
                view.run_import(paths, folder, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn run_import(
        &mut self,
        paths: Vec<PathBuf>,
        folder: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lib = self.lib.clone();
        self.importing = true;
        self.progress = None;
        cx.notify();

        let window_handle = window.window_handle();
        run_with_progress(
            cx,
            move |on_progress| {
                if folder {
                    let mut imported = 0;
                    let mut warnings = Vec::new();
                    for path in &paths {
                        match sync::import_folder(&lib, path, on_progress) {
                            Ok(result) => {
                                imported += result.imported;
                                warnings.extend(result.warnings);
                            }
                            Err(e) => warnings.push(format!("{}: {e}", path.display())),
                        }
                    }
                    (imported, warnings)
                } else {
                    let result = sync::import_files(&lib, paths, on_progress);
                    (result.imported, result.warnings)
                }
            },
            |view, progress, cx| {
                view.progress = Some(progress);
                cx.notify();
            },
            move |view, (imported, warnings), cx| {
                view.importing = false;
                view.progress = None;
                if imported > 0 {
                    // Show everything, the new tracks included.
                    let search = view.search.clone();
                    window_handle
                        .update(cx, |_, window, cx| {
                            search.update(cx, |search, cx| search.set_value("", window, cx));
                        })
                        .ok();
                    view.load_tracks(String::new(), Duration::ZERO, cx);
                }
                if !warnings.is_empty() {
                    window_handle
                        .update(cx, |_, window, cx| show_warnings(warnings, window, cx))
                        .ok();
                }
                cx.notify();
            },
        );
    }

    fn open_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sync = self.sync.clone();
        sync.update(cx, SyncDialog::opened);
        window.open_dialog(cx, move |dialog, _, cx| {
            // A push or a pull has to finish before the dialog can go.
            let busy = sync.read(cx).is_busy();
            dialog
                .title("Sync to USB")
                .w(px(620.))
                .overlay_closable(!busy)
                .keyboard(!busy)
                .close_button(!busy)
                // Enter belongs to the fields of the dialog, not to closing it.
                .on_ok(|_, _, _| false)
                .child(sync.clone())
        });
    }
}

/// List the warnings of an import in a dialog.
fn show_warnings(warnings: Vec<String>, window: &mut Window, cx: &mut gpui_kit::App) {
    let warnings: Vec<SharedString> = warnings.into_iter().map(SharedString::from).collect();
    window.open_dialog(cx, move |dialog, _, cx| {
        dialog.title("Import warnings").w(px(620.)).child(
            v_flex()
                .id("import-warnings")
                .max_h(px(360.))
                .overflow_y_scroll()
                .gap_1()
                .text_sm()
                .text_color(cx.theme().warning)
                .children(warnings.iter().cloned().map(|warning| div().child(warning))),
        )
    });
}

#[cfg(test)]
impl LibraryView {
    pub fn table(&self) -> &Entity<TableState<TrackTable>> {
        &self.table
    }

    pub fn sync(&self) -> &Entity<SyncDialog> {
        &self.sync
    }
}

impl Render for LibraryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let track_count = self.table.read(cx).delegate().tracks().len();
        let count_label = if track_count == 1 {
            "1 track".to_owned()
        } else {
            format!("{track_count} tracks")
        };

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                h_flex()
                    .p_2()
                    .gap_2()
                    .child(
                        Button::new("import-folder")
                            .icon(IconName::FolderOpen)
                            .tooltip("Import folder")
                            .disabled(self.importing)
                            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                view.import(true, window, cx);
                            })),
                    )
                    .child(
                        Button::new("import-files")
                            .icon(IconName::File)
                            .tooltip("Import files")
                            .disabled(self.importing)
                            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                view.import(false, window, cx);
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.search).cleanable(true)),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(count_label),
                    )
                    .child(
                        Button::new("sync")
                            .primary()
                            .label("Sync")
                            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                view.open_sync(window, cx);
                            })),
                    ),
            )
            .when(self.importing, |this| {
                this.child(progress_row("import-progress", self.progress.as_ref(), cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(DataTable::new(&self.table).small().stripe(true)),
            )
    }
}

/// A progress bar with what is being done and how far it is.
pub fn progress_row(
    id: &'static str,
    progress: Option<&SyncProgress>,
    cx: &gpui_kit::App,
) -> impl IntoElement + use<> {
    let (phase, current, total) = progress.map_or(("Starting…", 0, 0), |progress| {
        (progress.phase, progress.current, progress.total)
    });
    #[allow(clippy::cast_precision_loss)]
    let percent = if total == 0 {
        0.0
    } else {
        current as f32 / total as f32 * 100.0
    };
    h_flex()
        .px_2()
        .pb_2()
        .gap_2()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(phase)
        .child(
            div().flex_1().child(
                Progress::new(id)
                    // Before a total is known there is nothing to measure against.
                    .loading(total == 0)
                    .value(percent),
            ),
        )
        .when(total > 0, |row| row.child(format!("{current}/{total}")))
}
