# Playr

A music player built around the way you already keep music: files named like
**`ALESTORM chomp chomp.mp3`** (band in capitals, then the song), spread over a few folders.

Written in **Rust** (Tauri 2) with a small HTML/CSS/JS interface. It runs on **Windows and Linux**.

---

## What it does

| | |
|---|---|
| **Bands from file names** | `ALESTORM chomp chomp.mp3` → band *ALESTORM*, song *chomp chomp*. Also understands `Band - Song [youtubeid].webm`, numbered series (`One Piece 11`), and fixes up spacing/case variants (`BEAST IN BLACK` = `BEASTINBLACK`, `ANGUS McSIX` = `ANGUS MCSIX`). |
| **Shuffle a band** | Open **Bands**, hover a band and press the shuffle button – only their songs play. **Mix bands** lets you pick several bands and shuffle them together. |
| **Folder playlists** | Any folder – or several folders together – can be a playlist (sidebar → **+**, Ctrl-click to pick several; add more later with **+ Add folder**). Give it your own picture (right-click the playlist art) or let it use song covers. It always matches what's in the folder: drop a file in or delete one and the playlist (and the queue, if it's playing) follows within a second or two. |
| **Easy selecting** | Click a song and drag up/down to select a whole range (hold Ctrl to add to the selection). |
| **Waveform seek bar** | The progress bar shows the song's waveform – played part in colour, the rest grey. Click or drag to jump. |
| **Volume up to 300 %** | Type an exact percentage next to the volume slider (or scroll on it). Above 100 % is a boost – loud songs can distort. |
| **Cover finder** | In *Edit tags*, right-click the picture (or *Find online*) to get matching artwork from YouTube Music, Deezer and Apple Music. |
| **Resizable everything** | Drag the dividers between the blocks: top bar height, sidebar width, the line between a page's header and its song list (drag it all the way up to hide the header), player bar height (a taller player = bigger cover and waveform), visualizer height, queue width, list column borders and dialog corners. Dividers go as far as the window allows. Double-click a divider to reset it. Plus a band card size slider and *Interface size* in Settings (Ctrl + / Ctrl −). |
| **Visualizer** | Optional strip above the player bar (bars button next to the queue button, or `V`). Hover it to switch between Bars, Mirror, Wave and Circle, or to hide it. |
| **Right-click menu** | Play next / add to queue, **edit tags** (one song or many at once), rename file, **convert to MP3** (one or many), set a rating, move/copy to a folder, show in folder, song stats, delete (to the Recycle Bin / Trash). |
| **Self-adjusting ratings** | Every song starts at 3★. Listening to ≥ 80 % pushes it up; skipping pulls it down (earlier skip = bigger drop). Recent behaviour counts most (90-day half-life), so ratings follow your taste. You can set stars yourself – listening then keeps nudging them. **Smart shuffle** plays well-liked songs more often. |
| **Stats** | A play counts once **80 %** of the song was actually heard (seeking ahead doesn't count). Plays, listening time, skip rate, plays per day, hour of day, top songs, top bands, most skipped, recently played – per 7 / 30 / 90 days, year or all time. Right-click a song → *Song info & stats* for its history. |
| **YouTube Music search** | The top bar searches YouTube Music and shows the first 15 results (Songs / Videos). Click to stream, or **Download** – you choose the folder and the file name (pre-filled as `BAND song name`); yt-dlp + ffmpeg save it as MP3 with tags and cover art. Listens of an online song carry over to the file once you download it. |
| **Typo helper** | Band names that look like typos of each other (`KORPIIKLAANI` / `KORPIKLAANI`) are suggested for merging – no files are renamed, and merges can be undone in Settings. |

### Keyboard

All shortcuts can be changed in **Settings → Keyboard shortcuts** (click one, press new keys). Defaults:
`Space` play/pause · `Ctrl+→/←` next/previous · `Shift+→/←` ±10 s · `Ctrl+↑/↓` volume · `M` mute · `Ctrl+K` or `/` YouTube search ·
`Ctrl+F` filter list · `Ctrl+S` shuffle · `Ctrl+R` repeat · `Ctrl+Q` queue · `V` visualizer · `Enter` play selected · `F2` edit tags · `I` song info ·
`Delete` delete selected · `Ctrl+A` select all · `Alt+1/2/3` songs/bands/stats · `Alt+←` back · `Ctrl+=/−/0` interface size

---

## Install / run (Windows)

* **Installer:** `src-tauri/target/release/bundle/nsis/Playr_1.0.0_x64-setup.exe` (installs for your user, no admin needed).
* **Or portable:** run `src-tauri/target/release/playr.exe` directly.

On first start choose your music folder (e.g. `D:\Music`). Songs appear within
seconds; durations and covers fill in over the next half minute while you can already play.

**Needed for YouTube + converting:** [yt-dlp](https://github.com/yt-dlp/yt-dlp) and [ffmpeg](https://ffmpeg.org/)
on your PATH (`winget install yt-dlp.yt-dlp` and `winget install Gyan.FFmpeg`). Playr finds them
automatically; Settings → *Tools* shows what it found and has an *Update yt-dlp* button. Local
playback works without them.

Your data (play history, ratings, settings) lives in `%APPDATA%\com.folvinboi.playr\playr.db`.
Your music files are only touched when you edit tags, rename, convert, move or delete.

---

## Linux

Playr is cross-platform; build it on the Linux machine.

### 1. Dependencies

Debian / Ubuntu (22.04+):

```bash
sudo apt install build-essential curl file libwebkit2gtk-4.1-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav ffmpeg pipx
pipx install yt-dlp
```

Fedora:

```bash
sudo dnf install webkit2gtk4.1-devel openssl-devel librsvg2-devel gcc gstreamer1-plugins-good gstreamer1-plugins-bad-free ffmpeg-free pipx
pipx install yt-dlp
```

Arch:

```bash
sudo pacman -S --needed webkit2gtk-4.1 base-devel openssl librsvg gst-plugins-good gst-plugins-bad gst-libav ffmpeg yt-dlp
```

Plus Rust: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`

The GStreamer plugins are what the Linux web view uses to decode MP3/M4A/Opus/WebM audio.

### 2. Build

```bash
cd "music playr/src-tauri"
cargo build --release            # → target/release/playr
```

For an installable package (`.deb`, `.rpm`, `.AppImage`):

```bash
cargo install tauri-cli --version "^2"
cargo tauri build
```

Your stats can come along: copy `playr.db` from `%APPDATA%\com.folvinboi.playr\` (Windows) to
`~/.local/share/com.folvinboi.playr/` (Linux). File paths differ between systems, so after the
first scan on Linux Playr re-links songs it recognises by file name and size.

---

## Development

```
src-tauri/        Rust backend (Tauri 2)
  src/naming.rs     band/title detection from file names (+ tests)
  src/stats.rs      rating model (+ tests)
  src/library.rs    folder scanning, move/rename detection, snapshot for the UI
  src/watcher.rs    live folder updates
  src/tags.rs       tag reading/writing (lofty; ffmpeg for WebM/MKV)
  src/fileops.rs    rename / move / delete / convert
  src/youtube.rs    YouTube Music search, streaming proxy, downloads (yt-dlp)
  src/media.rs      media:// protocol for audio, covers and thumbnails
  src/history.rs    play recording and the Stats page queries
ui/               interface (plain ES modules, no build step)
```

* Run tests: `cd src-tauri && cargo test`
* Debug build: `cargo build`, then run `target/debug/playr`
* Separate profile for experiments: set `PLAYR_DATA_DIR=/some/folder` before starting.
