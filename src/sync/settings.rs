// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The player preferences a device carries in its `*SETTING.DAT` files.

use super::{SyncError, today};
use rekordlib::{CreateOptions, Export, Status, sys};
use std::path::Path;

/// The file a setting is stored in, which is also the kind of equipment it configures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingFile {
    /// `MYSETTING.DAT`
    My,
    /// `MYSETTING2.DAT`
    My2,
    /// `DJMMYSETTING.DAT`
    Djm,
    /// `DEVSETTING.DAT`
    Dev,
}

impl SettingFile {
    pub const ALL: [SettingFile; 4] = [Self::My, Self::My2, Self::Djm, Self::Dev];

    pub fn label(self) -> &'static str {
        match self {
            Self::My => "Player",
            Self::My2 => "Player (newer models)",
            Self::Djm => "Mixer",
            Self::Dev => "Display",
        }
    }
}

/// One setting: where it lives, what to call it, and the values it takes.
#[derive(Debug)]
pub struct SettingDef {
    pub id: sys::rl_setting,
    pub file: SettingFile,
    pub label: &'static str,
    /// Each value with its label.
    pub options: &'static [(u32, &'static str)],
}

/// A setting as read from a device. `value` is `None` when the device lacks the setting's file,
/// and may be a byte outside `def.options` if something else wrote it.
#[derive(Debug, Clone, Copy)]
pub struct DeviceSetting {
    pub def: &'static SettingDef,
    pub value: Option<u32>,
}

#[derive(Debug)]
pub struct DeviceSettings {
    pub settings: Vec<DeviceSetting>,
    /// The device has no export, and these are a new one's defaults: the user is told, since
    /// nothing on the device holds them yet.
    pub new_export: bool,
}

/// A device without an export gets a new one (`true`) rather than an error, so that its settings
/// can be chosen before the first push instead of only after it. Starting one writes nothing
/// until it is saved, so reading stays harmless. Not `device::open_export`, which loads every
/// track.
///
/// A device with a `PIONEER` directory and no database is opened as it is, not started anew:
/// the settings its players saved are in that directory, and a new export would show (and then
/// save) the defaults in their place.
fn open(dest_dir: &Path) -> Result<(Export, bool), SyncError> {
    match Export::open(dest_dir) {
        Ok(export) => Ok((export, false)),
        Err(e) if matches!(e.status(), Status::NotAnExport) => {
            let options = CreateOptions {
                created_date: &today(),
            };
            Ok((Export::create(dest_dir, &options)?, true))
        }
        Err(e) => Err(e.into()),
    }
}

/// Read every setting of the export at `dest_dir`.
pub fn read_settings(dest_dir: &Path) -> Result<DeviceSettings, SyncError> {
    let (mut export, new_export) = open(dest_dir)?;
    let settings = SETTINGS
        .iter()
        .map(|def| {
            Ok(DeviceSetting {
                def,
                value: export.setting(def.id)?,
            })
        })
        .collect::<Result<_, SyncError>>()?;
    Ok(DeviceSettings {
        settings,
        new_export,
    })
}

/// Write `changes` (setting id and new value) to the export at `dest_dir`. Settings not named
/// keep their values.
pub fn write_settings(
    dest_dir: &Path,
    changes: &[(sys::rl_setting, u32)],
) -> Result<(), SyncError> {
    if changes.is_empty() {
        return Ok(());
    }
    let (mut export, _) = open(dest_dir)?;
    for &(id, value) in changes {
        export.set_setting(id, value)?;
    }
    Ok(export.save()?)
}

/// Every setting rekordlib knows, in the order of its `rekordlib_settings.h`.
pub static SETTINGS: &[SettingDef] = &[
    SettingDef {
        id: sys::RL_SETTING_DEV_OVERVIEW_WAVEFORM_TYPE,
        file: SettingFile::Dev,
        label: "Overview waveform type",
        options: &[
            (
                sys::RL_OVERVIEW_WAVEFORM_TYPE_HALF_WAVEFORM,
                "Half waveform",
            ),
            (
                sys::RL_OVERVIEW_WAVEFORM_TYPE_FULL_WAVEFORM,
                "Full waveform",
            ),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DEV_WAVEFORM_COLOR,
        file: SettingFile::Dev,
        label: "Waveform color",
        options: &[
            (sys::RL_WAVEFORM_COLOR_BLUE, "Blue"),
            (sys::RL_WAVEFORM_COLOR_RGB, "RGB"),
            (sys::RL_WAVEFORM_COLOR_TRI_BAND, "Tri band"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DEV_KEY_DISPLAY_FORMAT,
        file: SettingFile::Dev,
        label: "Key display format",
        options: &[
            (sys::RL_KEY_DISPLAY_FORMAT_CLASSIC, "Classic"),
            (sys::RL_KEY_DISPLAY_FORMAT_ALPHANUMERIC, "Alphanumeric"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DEV_WAVEFORM_CURRENT_POSITION,
        file: SettingFile::Dev,
        label: "Waveform current position",
        options: &[
            (sys::RL_WAVEFORM_CURRENT_POSITION_CENTER, "Center"),
            (sys::RL_WAVEFORM_CURRENT_POSITION_LEFT, "Left"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_CHANNEL_FADER_CURVE,
        file: SettingFile::Djm,
        label: "Channel fader curve",
        options: &[
            (sys::RL_CHANNEL_FADER_CURVE_STEEP_TOP, "Steep top"),
            (sys::RL_CHANNEL_FADER_CURVE_LINEAR, "Linear"),
            (sys::RL_CHANNEL_FADER_CURVE_STEEP_BOTTOM, "Steep bottom"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_CROSSFADER_CURVE,
        file: SettingFile::Djm,
        label: "Crossfader curve",
        options: &[
            (sys::RL_CROSSFADER_CURVE_CONSTANT_POWER, "Constant power"),
            (sys::RL_CROSSFADER_CURVE_SLOW_CUT, "Slow cut"),
            (sys::RL_CROSSFADER_CURVE_FAST_CUT, "Fast cut"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_HEADPHONES_PRE_EQ,
        file: SettingFile::Djm,
        label: "Headphones pre EQ",
        options: &[
            (sys::RL_HEADPHONES_PRE_EQ_POST_EQ, "Post EQ"),
            (sys::RL_HEADPHONES_PRE_EQ_PRE_EQ, "Pre EQ"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_HEADPHONES_MONO_SPLIT,
        file: SettingFile::Djm,
        label: "Headphones mono split",
        options: &[
            (sys::RL_HEADPHONES_MONO_SPLIT_STEREO, "Stereo"),
            (sys::RL_HEADPHONES_MONO_SPLIT_MONO_SPLIT, "Mono split"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_BEAT_FX_QUANTIZE,
        file: SettingFile::Djm,
        label: "Beat FX quantize",
        options: &[
            (sys::RL_BEAT_FX_QUANTIZE_OFF, "Off"),
            (sys::RL_BEAT_FX_QUANTIZE_ON, "On"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_MIC_LOW_CUT,
        file: SettingFile::Djm,
        label: "Mic low cut",
        options: &[
            (sys::RL_MIC_LOW_CUT_OFF, "Off"),
            (sys::RL_MIC_LOW_CUT_ON, "On"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_TALK_OVER_MODE,
        file: SettingFile::Djm,
        label: "Talk over mode",
        options: &[
            (sys::RL_TALK_OVER_MODE_ADVANCED, "Advanced"),
            (sys::RL_TALK_OVER_MODE_NORMAL, "Normal"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_TALK_OVER_LEVEL,
        file: SettingFile::Djm,
        label: "Talk over level",
        options: &[
            (sys::RL_TALK_OVER_LEVEL_MINUS_24_DB, "-24 dB"),
            (sys::RL_TALK_OVER_LEVEL_MINUS_18_DB, "-18 dB"),
            (sys::RL_TALK_OVER_LEVEL_MINUS_12_DB, "-12 dB"),
            (sys::RL_TALK_OVER_LEVEL_MINUS_6_DB, "-6 dB"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_MIDI_CHANNEL,
        file: SettingFile::Djm,
        label: "MIDI channel",
        options: &[
            (sys::RL_MIDI_CHANNEL_ONE, "1"),
            (sys::RL_MIDI_CHANNEL_TWO, "2"),
            (sys::RL_MIDI_CHANNEL_THREE, "3"),
            (sys::RL_MIDI_CHANNEL_FOUR, "4"),
            (sys::RL_MIDI_CHANNEL_FIVE, "5"),
            (sys::RL_MIDI_CHANNEL_SIX, "6"),
            (sys::RL_MIDI_CHANNEL_SEVEN, "7"),
            (sys::RL_MIDI_CHANNEL_EIGHT, "8"),
            (sys::RL_MIDI_CHANNEL_NINE, "9"),
            (sys::RL_MIDI_CHANNEL_TEN, "10"),
            (sys::RL_MIDI_CHANNEL_ELEVEN, "11"),
            (sys::RL_MIDI_CHANNEL_TWELVE, "12"),
            (sys::RL_MIDI_CHANNEL_THIRTEEN, "13"),
            (sys::RL_MIDI_CHANNEL_FOURTEEN, "14"),
            (sys::RL_MIDI_CHANNEL_FIFTEEN, "15"),
            (sys::RL_MIDI_CHANNEL_SIXTEEN, "16"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_MIDI_BUTTON_TYPE,
        file: SettingFile::Djm,
        label: "MIDI button type",
        options: &[
            (sys::RL_MIDI_BUTTON_TYPE_TOGGLE, "Toggle"),
            (sys::RL_MIDI_BUTTON_TYPE_TRIGGER, "Trigger"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_DISPLAY_BRIGHTNESS,
        file: SettingFile::Djm,
        label: "Display brightness",
        options: &[
            (sys::RL_MIXER_DISPLAY_BRIGHTNESS_WHITE, "White"),
            (sys::RL_MIXER_DISPLAY_BRIGHTNESS_ONE, "1"),
            (sys::RL_MIXER_DISPLAY_BRIGHTNESS_TWO, "2"),
            (sys::RL_MIXER_DISPLAY_BRIGHTNESS_THREE, "3"),
            (sys::RL_MIXER_DISPLAY_BRIGHTNESS_FOUR, "4"),
            (sys::RL_MIXER_DISPLAY_BRIGHTNESS_FIVE, "5"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_INDICATOR_BRIGHTNESS,
        file: SettingFile::Djm,
        label: "Indicator brightness",
        options: &[
            (sys::RL_MIXER_INDICATOR_BRIGHTNESS_ONE, "1"),
            (sys::RL_MIXER_INDICATOR_BRIGHTNESS_TWO, "2"),
            (sys::RL_MIXER_INDICATOR_BRIGHTNESS_THREE, "3"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_DJM_CHANNEL_FADER_CURVE_LONG_FADER,
        file: SettingFile::Djm,
        label: "Channel fader curve long fader",
        options: &[
            (
                sys::RL_CHANNEL_FADER_CURVE_LONG_FADER_EXPONENTIAL,
                "Exponential",
            ),
            (sys::RL_CHANNEL_FADER_CURVE_LONG_FADER_SMOOTH, "Smooth"),
            (sys::RL_CHANNEL_FADER_CURVE_LONG_FADER_LINEAR, "Linear"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_ON_AIR_DISPLAY,
        file: SettingFile::My,
        label: "On air display",
        options: &[
            (sys::RL_ON_AIR_DISPLAY_OFF, "Off"),
            (sys::RL_ON_AIR_DISPLAY_ON, "On"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_LCD_BRIGHTNESS,
        file: SettingFile::My,
        label: "LCD brightness",
        options: &[
            (sys::RL_LCD_BRIGHTNESS_ONE, "1"),
            (sys::RL_LCD_BRIGHTNESS_TWO, "2"),
            (sys::RL_LCD_BRIGHTNESS_THREE, "3"),
            (sys::RL_LCD_BRIGHTNESS_FOUR, "4"),
            (sys::RL_LCD_BRIGHTNESS_FIVE, "5"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_QUANTIZE,
        file: SettingFile::My,
        label: "Quantize",
        options: &[(sys::RL_QUANTIZE_OFF, "Off"), (sys::RL_QUANTIZE_ON, "On")],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_AUTO_CUE_LEVEL,
        file: SettingFile::My,
        label: "Auto cue level",
        options: &[
            (sys::RL_AUTO_CUE_LEVEL_MINUS_78_DB, "-78 dB"),
            (sys::RL_AUTO_CUE_LEVEL_MINUS_72_DB, "-72 dB"),
            (sys::RL_AUTO_CUE_LEVEL_MINUS_66_DB, "-66 dB"),
            (sys::RL_AUTO_CUE_LEVEL_MINUS_60_DB, "-60 dB"),
            (sys::RL_AUTO_CUE_LEVEL_MINUS_54_DB, "-54 dB"),
            (sys::RL_AUTO_CUE_LEVEL_MINUS_48_DB, "-48 dB"),
            (sys::RL_AUTO_CUE_LEVEL_MINUS_42_DB, "-42 dB"),
            (sys::RL_AUTO_CUE_LEVEL_MINUS_36_DB, "-36 dB"),
            (sys::RL_AUTO_CUE_LEVEL_MEMORY, "Memory"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_LANGUAGE,
        file: SettingFile::My,
        label: "Language",
        options: &[
            (sys::RL_LANGUAGE_ENGLISH, "English"),
            (sys::RL_LANGUAGE_FRENCH, "French"),
            (sys::RL_LANGUAGE_GERMAN, "German"),
            (sys::RL_LANGUAGE_ITALIAN, "Italian"),
            (sys::RL_LANGUAGE_DUTCH, "Dutch"),
            (sys::RL_LANGUAGE_SPANISH, "Spanish"),
            (sys::RL_LANGUAGE_RUSSIAN, "Russian"),
            (sys::RL_LANGUAGE_KOREAN, "Korean"),
            (sys::RL_LANGUAGE_CHINESE_SIMPLIFIED, "Chinese simplified"),
            (sys::RL_LANGUAGE_CHINESE_TRADITIONAL, "Chinese traditional"),
            (sys::RL_LANGUAGE_JAPANESE, "Japanese"),
            (sys::RL_LANGUAGE_PORTUGUESE, "Portuguese"),
            (sys::RL_LANGUAGE_SWEDISH, "Swedish"),
            (sys::RL_LANGUAGE_CZECH, "Czech"),
            (sys::RL_LANGUAGE_HUNGARIAN, "Hungarian"),
            (sys::RL_LANGUAGE_DANISH, "Danish"),
            (sys::RL_LANGUAGE_GREEK, "Greek"),
            (sys::RL_LANGUAGE_TURKISH, "Turkish"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_JOG_RING_BRIGHTNESS,
        file: SettingFile::My,
        label: "Jog ring brightness",
        options: &[
            (sys::RL_JOG_RING_BRIGHTNESS_OFF, "Off"),
            (sys::RL_JOG_RING_BRIGHTNESS_DARK, "Dark"),
            (sys::RL_JOG_RING_BRIGHTNESS_BRIGHT, "Bright"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_JOG_RING_INDICATOR,
        file: SettingFile::My,
        label: "Jog ring indicator",
        options: &[
            (sys::RL_JOG_RING_INDICATOR_OFF, "Off"),
            (sys::RL_JOG_RING_INDICATOR_ON, "On"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_SLIP_FLASHING,
        file: SettingFile::My,
        label: "Slip flashing",
        options: &[
            (sys::RL_SLIP_FLASHING_OFF, "Off"),
            (sys::RL_SLIP_FLASHING_ON, "On"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_DISC_SLOT_ILLUMINATION,
        file: SettingFile::My,
        label: "Disc slot illumination",
        options: &[
            (sys::RL_DISC_SLOT_ILLUMINATION_OFF, "Off"),
            (sys::RL_DISC_SLOT_ILLUMINATION_DARK, "Dark"),
            (sys::RL_DISC_SLOT_ILLUMINATION_BRIGHT, "Bright"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_EJECT_LOCK,
        file: SettingFile::My,
        label: "Eject lock",
        options: &[
            (sys::RL_EJECT_LOCK_UNLOCK, "Unlock"),
            (sys::RL_EJECT_LOCK_LOCK, "Lock"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_SYNC,
        file: SettingFile::My,
        label: "Sync",
        options: &[(sys::RL_SYNC_OFF, "Off"), (sys::RL_SYNC_ON, "On")],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_PLAY_MODE,
        file: SettingFile::My,
        label: "Play mode",
        options: &[
            (sys::RL_PLAY_MODE_CONTINUE_MODE, "Continue mode"),
            (sys::RL_PLAY_MODE_SINGLE, "Single"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_QUANTIZE_BEAT_VALUE,
        file: SettingFile::My,
        label: "Quantize beat value",
        options: &[
            (sys::RL_QUANTIZE_BEAT_VALUE_EIGHTH_BEAT, "1/8 beat"),
            (sys::RL_QUANTIZE_BEAT_VALUE_QUARTER_BEAT, "1/4 beat"),
            (sys::RL_QUANTIZE_BEAT_VALUE_HALF_BEAT, "1/2 beat"),
            (sys::RL_QUANTIZE_BEAT_VALUE_FULL_BEAT, "1 beat"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_HOTCUE_AUTOLOAD,
        file: SettingFile::My,
        label: "Hot cue autoload",
        options: &[
            (sys::RL_HOT_CUE_AUTO_LOAD_OFF, "Off"),
            (sys::RL_HOT_CUE_AUTO_LOAD_ON, "On"),
            (
                sys::RL_HOT_CUE_AUTO_LOAD_REKORDBOX_SETTING,
                "Rekordbox setting",
            ),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_HOTCUE_COLOR,
        file: SettingFile::My,
        label: "Hot cue color",
        options: &[
            (sys::RL_HOT_CUE_COLOR_OFF, "Off"),
            (sys::RL_HOT_CUE_COLOR_ON, "On"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_NEEDLE_LOCK,
        file: SettingFile::My,
        label: "Needle lock",
        options: &[
            (sys::RL_NEEDLE_LOCK_UNLOCK, "Unlock"),
            (sys::RL_NEEDLE_LOCK_LOCK, "Lock"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_TIME_MODE,
        file: SettingFile::My,
        label: "Time mode",
        options: &[
            (sys::RL_TIME_MODE_ELAPSED, "Elapsed"),
            (sys::RL_TIME_MODE_REMAIN, "Remain"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_JOG_MODE,
        file: SettingFile::My,
        label: "Jog mode",
        options: &[
            (sys::RL_JOG_MODE_VINYL, "Vinyl"),
            (sys::RL_JOG_MODE_CDJ, "CDJ"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_AUTO_CUE,
        file: SettingFile::My,
        label: "Auto cue",
        options: &[(sys::RL_AUTO_CUE_OFF, "Off"), (sys::RL_AUTO_CUE_ON, "On")],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_MASTER_TEMPO,
        file: SettingFile::My,
        label: "Master tempo",
        options: &[
            (sys::RL_MASTER_TEMPO_OFF, "Off"),
            (sys::RL_MASTER_TEMPO_ON, "On"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_TEMPO_RANGE,
        file: SettingFile::My,
        label: "Tempo range",
        options: &[
            (sys::RL_TEMPO_RANGE_SIX_PERCENT, "±6%"),
            (sys::RL_TEMPO_RANGE_TEN_PERCENT, "±10%"),
            (sys::RL_TEMPO_RANGE_SIXTEEN_PERCENT, "±16%"),
            (sys::RL_TEMPO_RANGE_WIDE, "Wide"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY_PHASE_METER,
        file: SettingFile::My,
        label: "Phase meter",
        options: &[
            (sys::RL_PHASE_METER_TYPE1, "Type 1"),
            (sys::RL_PHASE_METER_TYPE2, "Type 2"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY2_VINYL_SPEED_ADJUST,
        file: SettingFile::My2,
        label: "Vinyl speed adjust",
        options: &[
            (sys::RL_VINYL_SPEED_ADJUST_TOUCH_RELEASE, "Touch release"),
            (sys::RL_VINYL_SPEED_ADJUST_TOUCH, "Touch"),
            (sys::RL_VINYL_SPEED_ADJUST_RELEASE, "Release"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY2_JOG_DISPLAY_MODE,
        file: SettingFile::My2,
        label: "Jog display mode",
        options: &[
            (sys::RL_JOG_DISPLAY_MODE_AUTO, "Auto"),
            (sys::RL_JOG_DISPLAY_MODE_INFO, "Info"),
            (sys::RL_JOG_DISPLAY_MODE_SIMPLE, "Simple"),
            (sys::RL_JOG_DISPLAY_MODE_ARTWORK, "Artwork"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY2_PAD_BUTTON_BRIGHTNESS,
        file: SettingFile::My2,
        label: "Pad button brightness",
        options: &[
            (sys::RL_PAD_BUTTON_BRIGHTNESS_ONE, "1"),
            (sys::RL_PAD_BUTTON_BRIGHTNESS_TWO, "2"),
            (sys::RL_PAD_BUTTON_BRIGHTNESS_THREE, "3"),
            (sys::RL_PAD_BUTTON_BRIGHTNESS_FOUR, "4"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY2_JOG_LCD_BRIGHTNESS,
        file: SettingFile::My2,
        label: "Jog LCD brightness",
        options: &[
            (sys::RL_JOG_LCD_BRIGHTNESS_ONE, "1"),
            (sys::RL_JOG_LCD_BRIGHTNESS_TWO, "2"),
            (sys::RL_JOG_LCD_BRIGHTNESS_THREE, "3"),
            (sys::RL_JOG_LCD_BRIGHTNESS_FOUR, "4"),
            (sys::RL_JOG_LCD_BRIGHTNESS_FIVE, "5"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY2_WAVEFORM_DIVISIONS,
        file: SettingFile::My2,
        label: "Waveform divisions",
        options: &[
            (sys::RL_WAVEFORM_DIVISIONS_TIME_SCALE, "Time scale"),
            (sys::RL_WAVEFORM_DIVISIONS_PHRASE, "Phrase"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY2_WAVEFORM,
        file: SettingFile::My2,
        label: "Waveform",
        options: &[
            (sys::RL_WAVEFORM_WAVEFORM, "Waveform"),
            (sys::RL_WAVEFORM_PHASE_METER, "Phase meter"),
        ],
    },
    SettingDef {
        id: sys::RL_SETTING_MY2_BEAT_JUMP_BEAT_VALUE,
        file: SettingFile::My2,
        label: "Beat jump beat value",
        options: &[
            (sys::RL_BEAT_JUMP_BEAT_VALUE_HALF_BEAT, "1/2 beat"),
            (sys::RL_BEAT_JUMP_BEAT_VALUE_ONE_BEAT, "1 beat"),
            (sys::RL_BEAT_JUMP_BEAT_VALUE_TWO_BEAT, "2 beats"),
            (sys::RL_BEAT_JUMP_BEAT_VALUE_FOUR_BEAT, "4 beats"),
            (sys::RL_BEAT_JUMP_BEAT_VALUE_EIGHT_BEAT, "8 beats"),
            (sys::RL_BEAT_JUMP_BEAT_VALUE_SIXTEEN_BEAT, "16 beats"),
            (sys::RL_BEAT_JUMP_BEAT_VALUE_THIRTYTWO_BEAT, "32 beats"),
            (sys::RL_BEAT_JUMP_BEAT_VALUE_SIXTYFOUR_BEAT, "64 beats"),
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn table_is_well_formed() {
        let ids: HashSet<_> = SETTINGS.iter().map(|def| def.id).collect();
        assert_eq!(ids.len(), SETTINGS.len());
        for def in SETTINGS {
            assert!(def.options.len() >= 2, "{}", def.label);
            let values: HashSet<_> = def.options.iter().map(|(value, _)| value).collect();
            assert_eq!(values.len(), def.options.len(), "{}", def.label);
        }
    }

    #[test]
    fn settings_round_trip_through_a_device() {
        let dir = std::env::temp_dir().join(format!("pino-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // The dialog reads whatever directory is typed in, so reading one without an export
        // must leave it untouched.
        let read = read_settings(&dir).unwrap();
        assert!(read.new_export);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let defaults = read.settings;
        assert_eq!(defaults.len(), SETTINGS.len());
        for setting in &defaults {
            let value = setting.value.expect(setting.def.label);
            assert!(
                setting
                    .def
                    .options
                    .iter()
                    .any(|&(option, _)| option == value),
                "{}: {value:#x}",
                setting.def.label
            );
        }

        write_settings(
            &dir,
            &[
                (sys::RL_SETTING_MY_JOG_MODE, sys::RL_JOG_MODE_CDJ),
                (
                    sys::RL_SETTING_DJM_MIDI_CHANNEL,
                    sys::RL_MIDI_CHANNEL_SIXTEEN,
                ),
            ],
        )
        .unwrap();
        let value = |id| {
            read_settings(&dir)
                .unwrap()
                .settings
                .into_iter()
                .find(|setting| setting.def.id == id)
                .unwrap()
                .value
        };
        assert_eq!(
            value(sys::RL_SETTING_MY_JOG_MODE),
            Some(sys::RL_JOG_MODE_CDJ)
        );
        assert_eq!(
            value(sys::RL_SETTING_DJM_MIDI_CHANNEL),
            Some(sys::RL_MIDI_CHANNEL_SIXTEEN)
        );
        // An untouched setting keeps its value.
        let quantize = defaults
            .iter()
            .find(|setting| setting.def.id == sys::RL_SETTING_MY_QUANTIZE)
            .unwrap()
            .value;
        assert_eq!(value(sys::RL_SETTING_MY_QUANTIZE), quantize);
        assert!(!read_settings(&dir).unwrap().new_export);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
