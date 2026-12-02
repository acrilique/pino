// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The user interface, built with GPUI.

mod library;
mod sync_dialog;
mod table;
mod task;
#[cfg(test)]
mod tests;
mod theme;
mod tracks;

use crate::bridge::TrackView;
use crate::library::Library;
use gpui_kit::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use std::sync::Arc;

/// Open the window and run the application until it is closed.
pub fn run(lib: Arc<Library>, tracks: Vec<TrackView>) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::apply(cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1100.), px(720.)),
                    cx,
                ))),
                titlebar: Some(gpui_kit::TitlebarOptions {
                    title: Some("pino".into()),
                    ..Default::default()
                }),
                app_id: Some("com.acrilique.pino".to_owned()),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| library::LibraryView::new(lib, tracks, window, cx))
            })
            .expect("open the window");

            // One window: closing it ends the application.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}
