// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use crate::format::SupportedFormat;
use std::path::Path;
use std::process::Command;

fn ffmpeg_command() -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new("ffmpeg");
    // Without a console of its own, the app would get one opened for every ffmpeg run.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Convert `src` to `target`, keeping the embedded cover art where the target can hold it.
pub fn convert(src: &Path, dest: &Path, target: SupportedFormat) -> std::io::Result<()> {
    // WAV cannot carry a cover and ffmpeg does not write one into AIFF.
    let can_hold_cover = matches!(
        target,
        SupportedFormat::Mp3 | SupportedFormat::M4a | SupportedFormat::Flac
    );
    if can_hold_cover && run(src, dest, target, true).is_ok() {
        return Ok(());
    }
    // Also the fallback when the cover is in a format the target container rejects.
    run(src, dest, target, false)
}

fn run(src: &Path, dest: &Path, target: SupportedFormat, keep_cover: bool) -> std::io::Result<()> {
    let mut cmd = ffmpeg_command();
    cmd.args(["-i"]).arg(src).args(["-y", "-loglevel", "error"]);
    if keep_cover {
        cmd.args(["-map", "0:a", "-map", "0:v?", "-c:v", "copy"])
            .args(["-disposition:v", "attached_pic"]);
    } else {
        cmd.arg("-vn");
    }

    match target {
        SupportedFormat::Mp3 => {
            cmd.args(["-b:a", "320k"]);
        }
        SupportedFormat::M4a => {
            cmd.args(["-b:a", "256k"]);
        }
        _ => {}
    }

    cmd.arg(dest);

    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(std::io::Error::other(format!(
            "ffmpeg failed: {}",
            stderr.trim()
        )));
    }
    Ok(())
}

/// Sample rate of [`decode_pcm`]'s output: the only one the device waveform analysis supports.
pub const PCM_SAMPLE_RATE: u32 = 44_100;

/// Decode `src` to interleaved stereo samples in [-1, 1) at [`PCM_SAMPLE_RATE`].
pub fn decode_pcm(src: &Path) -> std::io::Result<Vec<f32>> {
    use std::io::Read;
    use std::process::Stdio;

    let mut child = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(src)
        .args(["-vn", "-f", "f32le", "-ac", "2", "-ar"])
        .arg(PCM_SAMPLE_RATE.to_string())
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // Not read, so not piped: a full pipe would stall ffmpeg.
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("stdout is piped");

    // Converted chunk by chunk, so the raw bytes of a whole track are never held too.
    let mut samples = Vec::new();
    let mut chunk = vec![0u8; 1 << 16];
    let mut filled = 0;
    loop {
        let read = stdout.read(&mut chunk[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
        let whole = filled - filled % 4;
        samples.extend(
            chunk[..whole]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes)),
        );
        chunk.copy_within(whole..filled, 0);
        filled -= whole;
    }

    if !child.wait()?.success() {
        return Err(std::io::Error::other("ffmpeg could not decode the file"));
    }
    // Whole stereo frames only.
    samples.truncate(samples.len() - samples.len() % 2);
    Ok(samples)
}

pub fn check_available() -> bool {
    ffmpeg_command()
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}
