// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use gpui_kit::App;
use gpui_kit::component::{Theme, ThemeRegistry};

/// Pino's colors. Change `assets/theme.json` to re-theme the app.
const THEME: &str = include_str!("../../assets/theme.json");
const THEME_NAME: &str = "Pino";

/// Make pino's theme the one every component draws with.
pub fn apply(cx: &mut App) {
    if let Err(e) = ThemeRegistry::global_mut(cx).load_themes_from_str(THEME) {
        eprintln!("theme not loaded: {e}");
        return;
    }
    let theme = ThemeRegistry::global(cx).themes().get(THEME_NAME).cloned();
    if let Some(theme) = theme {
        Theme::update(cx, |current| current.apply_config(&theme));
    }
}
