// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The library window, driven through real clicks and keys in a headless window.

use super::library::LibraryView;
use crate::bridge::TrackView;
use crate::library::Library;
use crate::prefs::Column;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, Modifiers, MouseButton, Point,
    TestAppContext, Window, WindowBounds, WindowOptions, px, size,
};
use std::path::PathBuf;
use std::sync::Arc;

/// A library of two silent tracks in a window, removed with the fixture.
struct Fixture {
    dir: PathBuf,
    lib: Arc<Library>,
    window: AnyWindowHandle,
    view: Entity<LibraryView>,
}

impl Fixture {
    fn new(cx: &mut TestAppContext) -> Self {
        let dir = std::env::temp_dir().join(format!("pino-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<_> = ["a.wav", "b.wav"].iter().map(|n| dir.join(n)).collect();
        for file in &files {
            std::fs::write(file, crate::library::db_tests::silent_wav()).unwrap();
        }
        let lib = Arc::new(Library::open(&dir.join("db")).unwrap());
        lib.import_files_with_progress(&files, None).unwrap();
        let tracks = lib.all_tracks().unwrap();
        assert_eq!(tracks.len(), 2);

        cx.update(gpui_kit::init);
        let (window, view) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Point::default(),
                        size(px(1200.), px(600.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| LibraryView::new(lib.clone(), tracks, window, cx)),
            )
            .expect("open test window")
        });
        Self {
            dir,
            lib,
            window,
            view,
        }
    }

    /// The artist the table shows in a row, and the id of the track there.
    fn row(&self, row_ix: usize, cx: &mut TestAppContext) -> (String, String) {
        cx.update(|cx| {
            let table = self.view.read(cx).table().read(cx);
            let track = table.delegate().row(row_ix);
            (track.artist.clone(), track.id.clone())
        })
    }

    /// The tracks the table shows, in library order.
    fn tracks(&self, cx: &mut TestAppContext) -> Vec<TrackView> {
        cx.update(|cx| {
            let table = self.view.read(cx).table().read(cx);
            table.delegate().tracks().to_vec()
        })
    }

    /// Show a column that is hidden by default.
    fn show_column(&self, column: Column, cx: &mut TestAppContext) {
        cx.update(|cx| {
            self.view.read(cx).table().clone().update(cx, |table, cx| {
                assert!(table.delegate().is_hidden(column));
                table.delegate_mut().toggle_column(column);
                table.refresh(cx);
            });
        });
    }

    fn selected(&self, cx: &mut TestAppContext) -> Vec<String> {
        cx.update(|cx| self.view.read(cx).table().read(cx).delegate().selected())
    }
}

/// Click the element a screen reader would call `label`, such as a menu item.
fn click_label(window: &mut Window, label: &str, cx: &mut App) {
    let center = window.find_by_label(label).bounds().center();
    window.pointer_down(center, MouseButton::Left, cx);
    window.pointer_up(center, MouseButton::Left, cx);
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[gpui_kit::test]
fn typing_in_a_cell_edits_the_track(cx: &mut TestAppContext) {
    let fx = Fixture::new(cx);
    let (_, id) = fx.row(0, cx);

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(("artist", 0usize), cx);
        window.input("Someone", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    // The table shows the edit, and the library stored it. The table is sorted by artist, so
    // the edited track is now below the one that still has none.
    assert_eq!(fx.row(1, cx), ("Someone".to_owned(), id.clone()));
    let stored = fx.lib.all_tracks().unwrap();
    let artist = |id: &str| stored.iter().find(|t| t.id == id).unwrap().artist.clone();
    assert_eq!(artist(&id), "Someone");
    let (_, other) = fx.row(0, cx);
    assert_eq!(artist(&other), "");
}

#[gpui_kit::test]
fn escape_leaves_the_cell_as_it_was(cx: &mut TestAppContext) {
    let fx = Fixture::new(cx);

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(("artist", 0usize), cx);
        window.input("Nobody", cx);
        window.press("escape", cx);
        // The cell is plain text again.
        assert!(window.try_find(("artist", 0usize)).is_some());
    })
    .unwrap();
    cx.run_until_parked();

    assert_eq!(fx.row(0, cx).0, "");
    assert!(
        fx.lib
            .all_tracks()
            .unwrap()
            .iter()
            .all(|t| t.artist.is_empty())
    );
}

#[gpui_kit::test]
fn clicks_select_rows(cx: &mut TestAppContext) {
    let fx = Fixture::new(cx);
    let (first, second) = (fx.row(0, cx).1, fx.row(1, cx).1);

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(("row", 0usize), cx);
    })
    .unwrap();
    assert_eq!(fx.selected(cx), std::slice::from_ref(&first));

    cx.update_window(fx.window, |_, window, cx| {
        window.click_with_modifiers(("row", 1usize), Modifiers::shift(), cx);
    })
    .unwrap();
    assert_eq!(fx.selected(cx), [first, second.clone()]);

    cx.update_window(fx.window, |_, window, cx| {
        window.click(("row", 1usize), cx);
    })
    .unwrap();
    assert_eq!(fx.selected(cx), [second]);
}

#[gpui_kit::test]
fn stars_rate_a_track(cx: &mut TestAppContext) {
    let fx = Fixture::new(cx);
    fx.show_column(Column::Rating, cx);
    let (_, id) = fx.row(0, cx);
    let rating = |fx: &Fixture, cx: &mut TestAppContext| {
        fx.tracks(cx).iter().find(|t| t.id == id).unwrap().rating
    };

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        // The third star of the first row.
        window.click(("star", 3usize), cx);
    })
    .unwrap();
    assert_eq!(rating(&fx, cx), 3);

    // Clicking the current rating clears it.
    cx.update_window(fx.window, |_, window, cx| {
        window.click(("star", 3usize), cx);
    })
    .unwrap();
    assert_eq!(rating(&fx, cx), 0);
}

#[gpui_kit::test]
fn tags_are_typed_into_their_cell(cx: &mut TestAppContext) {
    let fx = Fixture::new(cx);
    fx.show_column(Column::Tags, cx);
    let (_, id) = fx.row(0, cx);
    let tags = |fx: &Fixture, cx: &mut TestAppContext| {
        fx.tracks(cx)
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .tags
            .clone()
    };

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(("tags", 0usize), cx);
        // A comma ends a tag, Enter ends the last one.
        window.input("peak, vocal", cx);
        window.press("enter", cx);
    })
    .unwrap();
    assert_eq!(tags(&fx, cx), ["peak", "vocal"]);

    // Backspace with nothing typed takes the last tag off.
    cx.update_window(fx.window, |_, window, cx| {
        window.press("backspace", cx);
    })
    .unwrap();
    assert_eq!(tags(&fx, cx), ["peak"]);

    cx.run_until_parked();
    let stored = fx.lib.all_tracks().unwrap();
    assert_eq!(stored.iter().find(|t| t.id == id).unwrap().tags, ["peak"]);
}

#[gpui_kit::test]
fn the_row_menu_removes_the_selected_tracks(cx: &mut TestAppContext) {
    let fx = Fixture::new(cx);
    let (_, kept) = fx.row(1, cx);

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(("row", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        click_label(window, "Remove track", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let shown: Vec<String> = fx.tracks(cx).into_iter().map(|t| t.id).collect();
    assert_eq!(shown, std::slice::from_ref(&kept));
    assert_eq!(fx.lib.track_ids().unwrap(), [kept]);
}

#[gpui_kit::test]
fn removing_the_last_file_of_a_track_removes_its_row(cx: &mut TestAppContext) {
    let fx = Fixture::new(cx);

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window
            .within(("row", 0usize))
            .right_click(("format", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        click_label(window, "Remove wav file", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let shown: Vec<String> = fx.tracks(cx).into_iter().map(|t| t.id).collect();
    assert_eq!(shown.len(), 1);
    assert_eq!(fx.lib.track_ids().unwrap(), shown);
}

#[gpui_kit::test]
fn the_heading_menu_shows_and_hides_columns(cx: &mut TestAppContext) {
    let fx = Fixture::new(cx);
    let hidden = |fx: &Fixture, column, cx: &mut TestAppContext| {
        cx.update(|cx| {
            let table = fx.view.read(cx).table().read(cx);
            table.delegate().is_hidden(column)
        })
    };
    assert!(hidden(&fx, Column::Genre, cx));

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(("heading", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        click_label(window, "Genre", cx);
    })
    .unwrap();
    assert!(!hidden(&fx, Column::Genre, cx));

    // The new column is there to edit.
    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("genre", 0usize)).is_some());
        window.right_click(("heading", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        // The heading of the new column is called "Genre" too; the menu item is the last.
        let item = window
            .find_all_by_label("Genre")
            .pop()
            .unwrap()
            .bounds()
            .center();
        window.pointer_down(item, MouseButton::Left, cx);
        window.pointer_up(item, MouseButton::Left, cx);
    })
    .unwrap();
    assert!(hidden(&fx, Column::Genre, cx));
}

#[gpui_kit::test]
fn the_sync_dialog_removes_from_the_device_when_asked_twice(cx: &mut TestAppContext) {
    let fx = Fixture::new(cx);
    let usb = fx.dir.join("usb");
    std::fs::create_dir_all(&usb).unwrap();
    let on_device = || {
        let mut export = rekordlib::Export::open(&usb).unwrap();
        export.tracks().unwrap().count()
    };
    let click = |id: &'static str, cx: &mut TestAppContext| {
        cx.update_window(fx.window, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("sync", cx);
        window.click("dest", cx);
        window.input(usb.to_str().unwrap(), cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    // Waveforms need ffmpeg, which a test machine may lack.
    click("analyze", cx);
    click("push", cx);
    assert_eq!(on_device(), 2);

    let (_, removed) = fx.row(0, cx);
    fx.lib.delete_track(&removed).unwrap();
    click("recheck", cx);

    click("remove", cx);
    assert_eq!(on_device(), 2);
    click("remove", cx);
    assert_eq!(on_device(), 1);
}

#[gpui_kit::test]
fn the_sync_dialog_pushes_and_edits_settings(cx: &mut TestAppContext) {
    use rekordlib::sys;

    let fx = Fixture::new(cx);
    let usb = fx.dir.join("usb");
    std::fs::create_dir_all(&usb).unwrap();

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("sync", cx);
        window.click("dest", cx);
        window.input(usb.to_str().unwrap(), cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        // Waveforms need ffmpeg, which a test machine may lack.
        window.click("analyze", cx);
        window.click("push", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let mut export = rekordlib::Export::open(&usb).unwrap();
    let mut paths: Vec<_> = export
        .tracks()
        .unwrap()
        .map(|track| track.unwrap().file_path)
        .collect();
    paths.sort();
    assert_eq!(paths, ["/Contents/a.wav", "/Contents/b.wav"]);
    drop(export);

    // Change a player setting and save it to the device.
    let language = sys::RL_SETTING_MY_LANGUAGE;
    let read = |id| {
        crate::sync::settings::read_settings(&usb)
            .unwrap()
            .settings
            .into_iter()
            .find(|setting| setting.def.id == id)
            .unwrap()
            .value
    };
    assert_eq!(read(language), Some(sys::RL_LANGUAGE_ENGLISH));

    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("pane-settings", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.click(("setting", language as usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        click_label(window, "Dutch", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let pending = cx.update(|cx| fx.view.read(cx).sync().read(cx).pending_settings());
    assert_eq!(pending, 1);
    cx.update_window(fx.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("save-settings", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (pending, read_back) = cx.update(|cx| {
        let sync = fx.view.read(cx).sync().read(cx);
        (sync.pending_settings(), sync.has_settings())
    });
    assert_eq!((pending, read_back), (0, true));
    assert_eq!(read(language), Some(sys::RL_LANGUAGE_DUTCH));
}

#[gpui_kit::test]
fn the_sync_dialog_edits_settings_before_the_first_push(cx: &mut TestAppContext) {
    use rekordlib::sys;

    let fx = Fixture::new(cx);
    let usb = fx.dir.join("usb");
    std::fs::create_dir_all(&usb).unwrap();
    let step = |cx: &mut TestAppContext, act: &dyn Fn(&mut Window, &mut App)| {
        cx.update_window(fx.window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let language = || {
        crate::sync::settings::read_settings(&usb)
            .unwrap()
            .settings
            .into_iter()
            .find(|setting| setting.def.id == sys::RL_SETTING_MY_LANGUAGE)
            .unwrap()
            .value
    };

    step(cx, &|window, cx| {
        window.click("sync", cx);
        window.click("dest", cx);
        window.input(usb.to_str().unwrap(), cx);
        window.press("enter", cx);
    });
    step(cx, &|window, cx| window.click("pane-settings", cx));
    assert!(cx.update(|cx| fx.view.read(cx).sync().read(cx).has_settings()));
    assert_eq!(std::fs::read_dir(&usb).unwrap().count(), 0);

    step(cx, &|window, cx| {
        window.click(("setting", sys::RL_SETTING_MY_LANGUAGE as usize), cx);
    });
    step(cx, &|window, cx| click_label(window, "Dutch", cx));
    step(cx, &|window, cx| window.click("save-settings", cx));
    assert_eq!(language(), Some(sys::RL_LANGUAGE_DUTCH));

    // A push takes a device without a manifest for a new one, and must not start the export
    // over.
    step(cx, &|window, cx| window.click("pane-sync", cx));
    step(cx, &|window, cx| {
        // Waveforms need ffmpeg, which a test machine may lack.
        window.click("analyze", cx);
        window.click("push", cx);
    });
    let mut export = rekordlib::Export::open(&usb).unwrap();
    assert_eq!(export.tracks().unwrap().count(), 2);
    drop(export);
    assert_eq!(language(), Some(sys::RL_LANGUAGE_DUTCH));
}

/// Draw the window with the real offscreen renderer and save what it looks like, to check the
/// look by eye: `PINO_SCREENSHOT_DIR=/some/dir cargo test screenshots -- --ignored`.
#[test]
#[ignore = "writes screenshots; needs a GPU or a software Vulkan driver"]
#[allow(clippy::too_many_lines)]
fn screenshots() {
    use crate::bridge::TrackField;
    use gpui_kit::HeadlessAppContext;

    let Ok(out) = std::env::var("PINO_SCREENSHOT_DIR") else {
        eprintln!("PINO_SCREENSHOT_DIR is not set; nothing to do");
        return;
    };
    let out = PathBuf::from(out);

    let dir = std::env::temp_dir().join(format!("pino-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let demo = [
        (
            "One More Time",
            "Daft Punk",
            "Discovery",
            123.0,
            5,
            4,
            &["peak", "vocal"][..],
        ),
        (
            "Windowlicker",
            "Aphex Twin",
            "Windowlicker",
            127.5,
            4,
            7,
            &["weird"][..],
        ),
        (
            "Teardrop",
            "Massive Attack",
            "Mezzanine",
            77.0,
            0,
            0,
            &[][..],
        ),
        ("Glue", "Bicep", "Bicep", 130.0, 3, 5, &["closer"][..]),
    ];
    let files: Vec<_> = (0..demo.len())
        .map(|n| dir.join(format!("{n}.wav")))
        .collect();
    for file in &files {
        std::fs::write(file, crate::library::db_tests::silent_wav()).unwrap();
    }
    let lib = Arc::new(Library::open(&dir.join("db")).unwrap());
    lib.import_files_with_progress(&files, None).unwrap();
    let mut tracks = lib.all_tracks().unwrap();
    tracks.sort_by(|a, b| a.files[0].file_path.cmp(&b.files[0].file_path));
    for (track, (title, artist, album, tempo, rating, color, tags)) in tracks.iter().zip(demo) {
        for field in [
            TrackField::Title(title.to_owned()),
            TrackField::Artist(artist.to_owned()),
            TrackField::Album(album.to_owned()),
            TrackField::Tempo(tempo),
            TrackField::Rating(rating),
            TrackField::Color(color),
            TrackField::Tags(tags.iter().map(|&t| t.to_owned()).collect()),
        ] {
            lib.update_track(&track.id, &field).unwrap();
        }
    }
    let tracks = lib.all_tracks().unwrap();
    let usb = dir.join("usb");
    std::fs::create_dir_all(&usb).unwrap();

    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(gpui_kit::init);
    cx.update(super::theme::apply);
    let (window, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Point::default(),
                        size(px(1100.), px(720.)),
                    ))),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| LibraryView::new(lib.clone(), tracks, window, cx)),
            )
        })
        .unwrap();
    let shot = |cx: &mut HeadlessAppContext, name: &str| {
        // Let background work end and entrance animations play out.
        for _ in 0..10 {
            cx.run_until_parked();
            cx.advance_clock(std::time::Duration::from_millis(100));
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        let image = cx
            .capture_screenshot(window)
            .expect("offscreen rendering must be available");
        image.save(out.join(format!("{name}.png"))).unwrap();
    };

    cx.update(|cx| {
        view.read(cx).table().clone().update(cx, |table, cx| {
            for column in [Column::Bpm, Column::Rating, Column::Color, Column::Tags] {
                table.delegate_mut().toggle_column(column);
            }
            table.refresh(cx);
        });
    });
    shot(&mut cx, "1-library");

    cx.update_window(window, |_, window, cx| {
        window.click(("row", 1usize), cx);
        window.click_with_modifiers(("row", 2usize), Modifiers::shift(), cx);
        window.click(("artist", 0usize), cx);
    })
    .unwrap();
    shot(&mut cx, "2-editing");

    cx.update_window(window, |_, window, cx| {
        window.press("escape", cx);
        window.right_click(("row", 2usize), cx);
    })
    .unwrap();
    shot(&mut cx, "3-row-menu");

    cx.update_window(window, |_, window, cx| {
        window.press("escape", cx);
        window.click("sync", cx);
        window.click("dest", cx);
        window.input(usb.to_str().unwrap(), cx);
        window.press("enter", cx);
    })
    .unwrap();
    shot(&mut cx, "4-sync");

    cx.update_window(window, |_, window, cx| {
        window.click("analyze", cx);
        window.click("push", cx);
    })
    .unwrap();
    shot(&mut cx, "5-pushed");

    cx.update_window(window, |_, window, cx| window.click("pane-settings", cx))
        .unwrap();
    shot(&mut cx, "6-settings");

    drop(cx);
    let _ = std::fs::remove_dir_all(&dir);
}
