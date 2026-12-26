<img src="assets/icons/128x128.png" width="72" align="right" alt="">

# Playr

A lightweight music player for **Windows and Linux**, built around files named like
**`ALESTORM chomp chomp.mp3`**: band in capitals, then the song.

Written entirely in **Rust**, with a native interface (egui) and its own audio engine. No web view,
about 100 MB of memory and next to no CPU.

## Features

- **Bands from file names**: browse, shuffle or mix bands without tidying your tags first
- **Playlists**: from folders (always in sync with them) or made by hand, with drag and drop
- **YouTube Music**: search, stream, download, and import or export playlists that stay in sync
- **Spotify playlists**: import public ones (first 100 songs), matched to YouTube Music
- **Mixes n' Radio**: genre and band mixes based on your library, plus internet radio
- **Lyrics**: timed when available, from your files or online
- **Tags and covers**: edit many songs at once, or recognise songs by their sound and fill in the rest
- **Ratings and stats**: ratings follow what you finish and what you skip, and smart shuffle uses them
- **Visualizer, mini player, waveform seek bar, media keys**, and shortcuts you can change
- **Formats**: MP3, AAC/M4A, FLAC, ALAC, OGG, Opus, WAV, AIFF, WMA, APE, WavPack, and the sound of
  WebM, MKV and MP4 files

## Build

You need [Rust](https://rustup.rs) 1.95 or newer.

```bash
git clone https://github.com/FolvinPlayr/playr.git
cd playr
cargo build --release
```

The result is one portable file: `target/release/playr` (`playr.exe` on Windows).

<details>
<summary>Packages needed on Linux</summary>

```bash
# Debian / Ubuntu
sudo apt install build-essential pkg-config libasound2-dev libxkbcommon-dev libgl1-mesa-dev
# Fedora
sudo dnf install gcc pkgconf alsa-lib-devel libxkbcommon-devel mesa-libGL-devel
# Arch
sudo pacman -S --needed base-devel alsa-lib libxkbcommon mesa
```

</details>

## Good to know

- **YouTube features** need [yt-dlp](https://github.com/yt-dlp/yt-dlp) and [Deno](https://deno.com).
  Playr offers to install them when they're needed, or use *Settings → Tools*.
- **Your own YouTube playlists** need a sign-in: pick your browser in *Settings → YouTube*.
- **Your data** (stats, ratings, settings) is in `%APPDATA%\com.folvinboi.playr` on Windows and
  `~/.local/share/com.folvinboi.playr` on Linux. Copy `playr.db` to move it to another computer.
- **Your music files** only change when you edit, rename, convert, move or delete them.

## Development

`cargo test` runs the tests. Set `PLAYR_DATA_DIR=/some/folder` to try things in a separate profile.
