# Playr

A music player built around the way you already keep music: files named like
**`ALESTORM chomp chomp.mp3`** (band in capitals, then the song), spread over a few folders.

Written entirely in **Rust**: a native interface (egui) and its own audio engine (Symphonia + cpal),
no web view. It's built to be light — about 100 MB of memory, ~0 % CPU when idle and ~1–2 % of one
core while playing. It runs on **Windows and Linux**.

---

## What it does

| | |
|---|---|
| **Bands from file names** | `ALESTORM chomp chomp.mp3` → band *ALESTORM*, song *chomp chomp*. Also understands `Band - Song [youtubeid].webm`, numbered series (`One Piece 11`), and fixes up spacing/case variants (`BEAST IN BLACK` = `BEASTINBLACK`, `ANGUS McSIX` = `ANGUS MCSIX`). |
| **Shuffle a band** | Open **Bands**, hover a band and press the shuffle button – only their songs play. **Mix bands** lets you pick several bands and shuffle them together. |
| **Folder playlists** | Any folder – or several folders together – can be a playlist (sidebar → **+**, Ctrl-click to pick several; add more later with **+ Add folder**). Give it your own picture (right-click the playlist art) or let it use song covers. It always matches what's in the folder: drop a file in or delete one and the playlist (and the queue, if it's playing) follows within a second or two. |
| **Custom mixes** | Playlists you make by hand, not tied to a folder (sidebar → *Custom mixes* → **+**). Drag songs onto one from any list – your songs, a band, a YouTube playlist – and they're added at the end; drop them on **+ New mix** (it shows up while you drag) to make one out of them. Your files and online songs mix freely: online ones stream until you download them (☁ / ⬇ on the row). |
| **Drag songs anywhere** | Drag a song (or a selection) sideways out of a list – or a song out of the queue – and drop it on the queue, on one of your *Custom mixes*, or on one of **your own YouTube playlists** – then it's added there on YouTube too (on Liked music: liked). Your files go up as the YouTube Music song they are: one you downloaded is that very video, the others are looked for there, and the ones not found for sure are shown to you to check. Playlists that aren't yours (or come from Spotify) and folder playlists don't take songs; the label next to the pointer says why. |
| **Easy selecting** | Click a song and drag up/down to select a whole range (hold Ctrl to add to the selection). |
| **Sorting** | Click a column name (Title, Band, Album, Rating, Plays, Time) to sort by it, and again to reverse. Songs without an album stay at the bottom when sorting by album. Drag the lines between the column names to make columns wider or narrower; double-click one to put them back. |
| **Waveform seek bar** | The progress bar shows the song's waveform – played part in colour, the rest grey. Click or drag to jump. |
| **Volume up to 300 %** | Type an exact percentage next to the volume slider. Above 100 % is a boost – loud songs can distort. |
| **Cover finder** | In *Edit tags*, right-click the picture (or *Find online*) to get matching artwork from YouTube Music, Deezer and Apple Music. |
| **Fill tags online** | *Edit tags* → *Fill from online*, or right-click songs or a band → *Fill tags online…*. Each song is first recognised by its sound (via Shazam – only a fingerprint of 12 seconds is sent), so even files like `One Piece 11.mp3` are identified; songs it doesn't know are looked up by their file name. Then MusicBrainz, Apple Music, Deezer and YouTube Music are asked: details at least two of them agree on are filled in, and details only one service has (with none disagreeing) are shown with a ⚠ for you to accept song by song. You see every change before anything is saved. |
| **Resizable panels** | Drag the edges of the sidebar and the queue. Click a sidebar heading (*Library*, *Folder playlists*, *Custom mixes*, *YouTube playlists*) to fold that section away; a + marks folded ones. Plus a band card size slider and *Interface size* in Settings (Ctrl + / Ctrl −). |
| **Visualizer** | Optional, in the empty space right of a list's header – All songs, a band, a playlist or mix (button next to the queue button, or `V`). Click it for the next style, or right-click to pick Bars, Mirror, Wave or Circle (the cover inside a ring); ✕ in its corner hides it. It only redraws while music plays and it's on screen. |
| **Mini player** | A small window with just the song, previous / play / next, the seek bar and volume (button next to the queue button, or `Ctrl+M`). Drop-downs for the queue and the visualizer, a pin to keep it above other windows, and a button back to the full player, which returns to where it was. Playr reopens in whichever one you closed it in. |
| **Media keys** | Keyboard media keys work even when Playr is in the background, and Windows shows the song in its media overlay (MPRIS on Linux). |
| **Formats** | MP3, FLAC, M4A/AAC, ALAC, OGG Vorbis, WAV play natively; anything else ffmpeg can read (Opus/WebM, WMA, …) plays through ffmpeg. |
| **Right-click menu** | Play next / add to queue, **edit tags** (one song or many at once), rename file, **convert to MP3** (one or many), set a rating, move/copy to a folder, show in folder, song stats, delete (to the Recycle Bin / Trash). |
| **Self-adjusting ratings** | Every song starts at 3★. Listening to ≥ 80 % pushes it up; skipping pulls it down (earlier skip = bigger drop). Recent behaviour counts most (90-day half-life), so ratings follow your taste. You can set stars yourself – listening then keeps nudging them. **Smart shuffle** plays well-liked songs more often. |
| **Stats** | A play counts once **80 %** of the song was actually heard (seeking ahead doesn't count). Plays, listening time, skip rate, plays per day, hour of day, top songs, top bands, most skipped, recently played – per 7 / 30 / 90 days, year or all time. Right-click a song → *Song info & stats* for its history. |
| **YouTube Music search** | The top bar searches YouTube Music and shows the first results (Songs / Videos / Playlists). On *Playlists*, click one to import it (see below), or right-click → *Copy link*. Click a song to stream, or **Download** – you choose the folder and the file name (pre-filled as `BAND song name`); yt-dlp + ffmpeg save it as MP3 with tags and cover art. Listens of an online song carry over to the file once you download it. |
| **YouTube playlists** | ＋ next to *YouTube playlists* in the sidebar imports one from a link, or, with your YouTube sign-in set up (below), from a list of your own playlists, private ones and your Liked music too. Its songs stream; the ones you already have (✔) play from your own files. Drag songs onto the queue or a playlist, and download any one (⬇ on its row) or all of them (one at a time, into a folder of your choice). It **stays in sync** with YouTube – when Playr starts, every 15 minutes and when you open it (or *Sync now*): songs added or removed there, their order, and the name (unless you renamed it in Playr). When it's your own playlist, taking songs out or renaming it in Playr does the same on YouTube (in Liked music, taking a song out unlikes it). Downloaded files are never touched by syncing. Spotify links work as well… kind of: Playr reads a public Spotify playlist's song list and finds each song on YouTube Music (you check the matches; only the first 100 songs, as that's all Spotify shows without a sign-in). Nothing plays from Spotify. After that it follows the playlist on Spotify the same way, and songs that weren't found for sure wait on its page under *Check them*. |
| **Export to YouTube** | A folder playlist's ⋯ menu → *Export to YouTube…* finds each song on YouTube Music, lets you check the matches, and creates the playlist on your account (private, unlisted or public). After that it **stays in sync**: songs added to the folder go up by themselves when they're found for sure (the rest wait under *Songs not on YouTube yet…*), and songs gone from the folder come off the YouTube copy – unless lots leave at once, which looks like a mistake (a moved folder), so Playr asks instead. *Stop syncing to YouTube* keeps the YouTube copy as it is. Uses your YouTube sign-in (below). |
| **Typo helper** | Band names that look like typos of each other (`KORPIIKLAANI` / `KORPIKLAANI`) are suggested for merging – no files are renamed, and merges can be undone in Settings. |

### Keyboard

All shortcuts can be changed in **Settings → Keyboard shortcuts** (click one, press new keys). Defaults:
`Space` play/pause · `Ctrl+→/←` next/previous · `Shift+→/←` ±10 s · `Ctrl+↑/↓` volume · `M` mute · `Ctrl+K` or `/` YouTube search ·
`Ctrl+F` filter list · `Ctrl+S` shuffle · `Ctrl+R` repeat · `Ctrl+Q` queue · `V` visualizer · `Ctrl+M` mini player · `Enter` play selected · `F2` edit tags · `I` song info ·
`Delete` delete selected · `Ctrl+A` select all · `Alt+1/2/3` songs/bands/stats · `Alt+←` back · `Ctrl+=/−/0` interface size

---

## Install / run (Windows)

Playr is a single portable file: `target/release/playr.exe` (build it with `cargo build --release`).
Copy it anywhere you like — it keeps its data in your user profile, not next to the exe.

On first start choose your music folder (e.g. `D:\Music`). Songs appear within
seconds; durations and covers fill in over the next half minute while you can already play.

**Needed for YouTube + converting:** [yt-dlp](https://github.com/yt-dlp/yt-dlp) and [ffmpeg](https://ffmpeg.org/)
on your PATH (`winget install yt-dlp.yt-dlp` and `winget install Gyan.FFmpeg`). Playr finds them
automatically; Settings → *Tools* shows what it found and has an *Update yt-dlp* button (Playr
also updates it by itself, at most every few hours, when YouTube playback fails). Local
playback works without them.

**Your YouTube account:** in Settings → *YouTube* → *Sign-in*, choose a browser you're signed in
to YouTube with (or a `cookies.txt` export) and press *Test*. Playr borrows that sign-in to list
your playlists, import private ones and your Liked music, and export playlists to YouTube, signing
its requests the way YouTube Music's website does (no quota). The cookies are only kept in memory;
Firefox-based browsers are read directly (YouTube's cookies only), others through yt-dlp. Playback
uses the sign-in only when YouTube says *"Sign in to confirm you're not a bot"* – it sometimes
distrusts a network for a while (many requests, a VPN, a shared IP). Firefox-based browsers work
while open; Chrome-based ones may need to be closed, and on Windows Chrome, Edge and Brave may not
let their cookies be read at all.

**The official API instead** (for when your browser's sign-in can't be read) uses YouTube's Data
API through a free Google Cloud project of your own; Settings → *YouTube* → *Or use YouTube's
official API instead* walks you through it:
create a project, enable *YouTube Data API v3*, set up the consent screen as *External* and press
*Publish app* (otherwise Google ends the link every 7 days), create an OAuth client of type *Desktop
app*, download its JSON and choose it in Playr, then *Link account*. Google warns that the app isn't
verified – it's your own, so *Advanced → Go to …* is fine. The project's daily quota allows adding
about 200 songs a day to playlists; if it runs out, export again the next day and Playr carries on.

Your data (play history, ratings, settings, the last queue) lives in `%APPDATA%\com.folvinboi.playr\playr.db`.
Your music files are only touched when you edit tags, rename, convert, move or delete.

---

## Linux

Playr is cross-platform; build it on the Linux machine.

### 1. Dependencies

Debian / Ubuntu:

```bash
sudo apt install build-essential pkg-config libasound2-dev libxkbcommon-dev libgl1-mesa-dev ffmpeg pipx
pipx install yt-dlp
```

Fedora:

```bash
sudo dnf install gcc pkgconf alsa-lib-devel libxkbcommon-devel mesa-libGL-devel ffmpeg-free pipx
pipx install yt-dlp
```

Arch:

```bash
sudo pacman -S --needed base-devel alsa-lib libxkbcommon mesa ffmpeg yt-dlp
```

Plus Rust: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`

Sound goes through ALSA (PipeWire and PulseAudio provide it). Works on X11 and Wayland.

### 2. Build

```bash
cd "music playr"
cargo build --release            # → target/release/playr
```

Your stats can come along: copy `playr.db` from `%APPDATA%\com.folvinboi.playr\` (Windows) to
`~/.local/share/com.folvinboi.playr/` (Linux). File paths differ between systems, so after the
first scan on Linux Playr re-links songs it recognises by file name and size.

---

## Development

```
src/
  main.rs           starts the core and the window
  ui/               the interface (egui): views, track list, player bar, dialogs, shortcuts
  audio/            audio engine: decoder thread, sound card output, HTTP streaming, ffmpeg fallback
  player.rs         queue, shuffle/repeat, listening sessions (the 80 % rule)
  model.rs          the interface's view of the library (bands, covers, search text)
  api.rs            everything the interface asks the library to do
  naming.rs         band/title detection from file names (+ tests)
  stats.rs          rating model (+ tests)
  library.rs        folder scanning, move/rename detection, snapshots
  watcher.rs        live folder updates
  tags.rs           tag reading/writing (lofty; ffmpeg for WebM/MKV)
  fileops.rs        rename / move / delete / convert
  youtube.rs        YouTube Music search, stream resolving, downloads (yt-dlp)
  myplaylists.rs    playlists made by hand (your files and online songs)
  ytplaylists.rs    imported YouTube playlists, adding songs to your own, batch downloads, exporting
  ytweb.rs          your YouTube account through the browser's sign-in (YouTube Music's web API)
  ytapi.rs          the same through the official YouTube Data API (OAuth), optional
  spotify.rs        reads a public Spotify playlist's song list (for importing it via YouTube Music)
  covers.rs         cover art and thumbnails
  history.rs        play recording and the Stats page queries
```

* Run tests: `cargo test`
* Debug build: `cargo build`, then run `target/debug/playr`
* Separate profile for experiments: set `PLAYR_DATA_DIR=/some/folder` before starting.
