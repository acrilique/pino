// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

use rekordlib::file_type;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportedFormat {
    Mp3,
    Wav,
    Aiff,
    M4a,
    Flac,
}

impl TryFrom<&str> for SupportedFormat {
    type Error = String;

    fn try_from(ext: &str) -> Result<Self, Self::Error> {
        match ext.to_ascii_lowercase().as_str() {
            "mp3" => Ok(Self::Mp3),
            "wav" => Ok(Self::Wav),
            "aiff" | "aif" => Ok(Self::Aiff),
            "aac" | "m4a" => Ok(Self::M4a),
            "flac" => Ok(Self::Flac),
            _ => Err(format!("unknown format '{ext}'")),
        }
    }
}

impl From<SupportedFormat> for &'static str {
    fn from(fmt: SupportedFormat) -> Self {
        match fmt {
            SupportedFormat::Mp3 => "mp3",
            SupportedFormat::Wav => "wav",
            SupportedFormat::Aiff => "aiff",
            SupportedFormat::M4a => "m4a",
            SupportedFormat::Flac => "flac",
        }
    }
}

impl SupportedFormat {
    /// The format as a device export stores it: one of [`rekordlib::file_type`].
    pub fn device_file_type(self) -> u16 {
        match self {
            Self::Mp3 => file_type::MP3,
            Self::Wav => file_type::WAV,
            Self::Aiff => file_type::AIFF,
            Self::M4a => file_type::M4A,
            Self::Flac => file_type::FLAC,
        }
    }
}

impl fmt::Display for SupportedFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str((*self).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_round_trips() {
        for fmt in [
            SupportedFormat::Mp3,
            SupportedFormat::Wav,
            SupportedFormat::Aiff,
            SupportedFormat::M4a,
            SupportedFormat::Flac,
        ] {
            let ext: &str = fmt.into();
            assert_eq!(SupportedFormat::try_from(ext), Ok(fmt));
        }
    }

    #[test]
    fn extension_aliases_and_case() {
        assert_eq!(SupportedFormat::try_from("AIF"), Ok(SupportedFormat::Aiff));
        assert_eq!(SupportedFormat::try_from("aac"), Ok(SupportedFormat::M4a));
        assert!(SupportedFormat::try_from("ogg").is_err());
    }
}
