// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::path::PathBuf;

pub fn data_dir() -> PathBuf {
    // Tests get a directory of their own, so they never touch the user's library or
    // preferences.
    if cfg!(test) {
        return std::env::temp_dir().join(format!("pino-test-data-{}", std::process::id()));
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pino")
}

/// Directory for the aoide database (`Library::open` takes a dir).
pub fn db_dir() -> PathBuf {
    data_dir()
}
