// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod ffmpeg;
mod format;
mod library;
mod paths;
mod prefs;
mod sync;
mod ui;

use std::sync::Arc;

fn main() {
    // Opened before the UI starts: the first tracks are on screen with the window.
    let lib = Arc::new(library::Library::open(&paths::data_dir()).expect("open library"));
    let tracks = lib.all_tracks().unwrap_or_default();
    ui::run(lib, tracks);
}
