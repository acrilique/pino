// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Long library and device operations, run off the UI thread.

use crate::sync::SyncProgress;
use gpui_kit::{AppContext as _, Context};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How often the progress of a running operation is shown.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Run `operation` on a background thread. While it runs, `on_progress` is called on the view
/// with the latest progress it reported; when it ends, `on_done` is called with its result.
pub fn run_with_progress<V: 'static, T: Send + 'static>(
    cx: &mut Context<V>,
    operation: impl FnOnce(&(dyn Fn(SyncProgress) + Sync)) -> T + Send + 'static,
    on_progress: impl Fn(&mut V, SyncProgress, &mut Context<V>) + 'static,
    on_done: impl FnOnce(&mut V, T, &mut Context<V>) + 'static,
) {
    let latest: Arc<Mutex<Option<SyncProgress>>> = Arc::default();
    let reported = latest.clone();
    let operation = cx.background_spawn(async move {
        operation(&|progress| *reported.lock().unwrap() = Some(progress))
    });

    cx.spawn(async move |view, cx| {
        let ticker = cx.spawn({
            let view = view.clone();
            async move |cx| {
                loop {
                    cx.background_executor().timer(PROGRESS_INTERVAL).await;
                    let Some(progress) = latest.lock().unwrap().take() else {
                        continue;
                    };
                    if view
                        .update(cx, |view, cx| on_progress(view, progress, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });
        let result = operation.await;
        drop(ticker);
        view.update(cx, |view, cx| on_done(view, result, cx)).ok();
    })
    .detach();
}
