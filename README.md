# pino

A desktop app for exporting audio libraries to Pioneer-compatible USB drives, powered by the [rekordlib](https://github.com/acrilique/rekordlib) library.

Built with [GPUI](https://www.gpui.rs/) and [GPUI Kit](https://gpui-kit.com/).

## Features

- SQLite-backed music library
- Audio format conversion via FFmpeg (MP3, M4A, etc.)
- Bidirectional sync with USB devices (pull from device, push to device)
- A push keeps what is already on the device: playlists, play history and tracks exported by other programs
- Tracks removed from the library are not pulled back from a device, and can be removed from it too
- Waveforms for the tracks pushed to a device, analysed from the audio
- Player settings of a device (the `*SETTING.DAT` files) can be changed from the sync dialog
- Metadata extraction from audio file tags, with in-app editing written back to the files

## Installation

### Pre-requisites

FFmpeg is required for audio format conversion and for generating waveforms. Please find out how to install it on your platform [here](https://ffmpeg.org/download.html). Without it, tracks are pushed as they are and without waveforms.

On Linux, the app draws with Vulkan, so a Vulkan driver is needed.

### Option A: Pre-built binaries

You can download pre-built binaries of the app from the [releases page](https://github.com/acrilique/pino/releases).

### Option B: Building from source

## Requirements

- Rust. To install it on your system, follow the instructions on the [official Rust website](https://www.rust-lang.org/tools/install).
- Zig 0.17, which builds rekordlib. See the [Zig download page](https://ziglang.org/download/). Set the `ZIG` environment variable if the executable is not called `zig`.
- On Debian and Ubuntu, these packages:

```sh
sudo apt-get install build-essential lld libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig-dev
```

## Getting Started

Run the app:

```sh
cargo run --release
```

Run the tests:

```sh
cargo test
```

Build an installer for your platform with [cargo-packager](https://github.com/crabnebula-dev/cargo-packager):

```sh
cargo install cargo-packager --locked
cargo build --release
cargo packager --release
```
