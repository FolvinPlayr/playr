// Bridge to the Rust backend.

const T = window.__TAURI__;

export const invoke = (cmd, args = {}) => T.core.invoke(cmd, args);
export const listen = (event, fn) => T.event.listen(event, (e) => fn(e.payload));

// "http://media.localhost/" on Windows, "media://localhost/" on Linux/macOS.
const MEDIA_BASE = T.core.convertFileSrc('', 'media');
export const mediaUrl = (path) => MEDIA_BASE + path;
export const trackSrc = (id) => mediaUrl(`track/${id}`);
export const ytSrc = (videoId) => mediaUrl(`yt/${videoId}`);
export const thumbOf = (t) => (t && t.hasCover ? mediaUrl(`thumb/${t.id}?v=${t.mtime}`) : null);
export const coverOf = (t) => (t && t.hasCover ? mediaUrl(`cover/${t.id}?v=${t.mtime}`) : null);
export const playlistImage = (pl) => (pl && pl.image ? mediaUrl(`plimg/${pl.id}?v=${pl.image}`) : null);

export async function setWindowTitle(title) {
  try {
    await T.window.getCurrentWindow().setTitle(title);
  } catch { /* not critical */ }
}

export const api = {
  bootstrap: () => invoke('bootstrap'),
  library: () => invoke('get_library'),
  rescan: () => invoke('rescan'),
  pickFolder: (title, start) => invoke('pick_folder', { title, start }),
  pickFile: (title, images = false) => invoke('pick_file', { title, images }),
  addLibraryFolder: (path) => invoke('add_library_folder', { path }),
  removeLibraryFolder: (path) => invoke('remove_library_folder', { path }),
  pickFolders: (title) => invoke('pick_folders', { title }),
  addPlaylist: (paths, recursive = true, name = null) => invoke('add_playlist', { paths, recursive, name }),
  addPlaylistFolders: (id, paths) => invoke('add_playlist_folders', { id, paths }),
  removePlaylistFolder: (id, path) => invoke('remove_playlist_folder', { id, path }),
  setPlaylistFolderRecursive: (id, path, recursive) => invoke('set_playlist_folder_recursive', { id, path, recursive }),
  renamePlaylist: (id, name) => invoke('rename_playlist', { id, name }),
  setPlaylistImage: (id, path) => invoke('set_playlist_image', { id, path }),
  waveform: (id) => invoke('waveform', { id }),
  coverSuggestions: (artist, title) => invoke('cover_suggestions', { artist, title }),
  fetchCover: (url) => invoke('fetch_cover', { url }),
  addSubfolderPlaylists: (parent) => invoke('add_subfolder_playlists', { parent }),
  removePlaylist: (id) => invoke('remove_playlist', { id }),
  updateSettings: (patch) => invoke('update_settings', { patch }),
  recordPlay: (session) => invoke('record_play', { session }),
  heartbeat: (session) => invoke('play_heartbeat', { session }),
  setRating: (ids, rating) => invoke('set_rating', { ids, rating }),
  resetStats: (ids) => invoke('reset_stats', { ids }),
  stats: (days) => invoke('get_stats', { days }),
  trackDetails: (id) => invoke('track_details', { id }),
  readTags: (ids) => invoke('read_tags', { ids }),
  writeTags: (req) => invoke('write_tags', { req }),
  renameTrack: (id, name) => invoke('rename_track', { id, name }),
  imagePreview: (path) => invoke('image_preview', { path }),
  convert: (ids, quality, deleteOriginal) => invoke('convert_tracks', { ids, quality, deleteOriginal }),
  deleteTracks: (ids) => invoke('delete_tracks', { ids }),
  moveTracks: (ids, dest, copy) => invoke('move_tracks', { ids, dest, copy }),
  reveal: (path) => invoke('reveal_path', { path }),
  openFolder: (path) => invoke('open_folder', { path }),
  openUrl: (url) => invoke('open_url', { url }),
  mergeBand: (fromKey, intoName) => invoke('merge_band', { fromKey, intoName }),
  unmergeBand: (aliasKey) => invoke('unmerge_band', { aliasKey }),
  ytSearch: (query, kind) => invoke('yt_search', { query, kind }),
  ytPrepare: (videoId) => invoke('yt_prepare', { videoId }),
  ytDownload: (req) => invoke('yt_download', { req }),
  defaultName: (artist, title) => invoke('default_download_name', { artist, title }),
  jobs: () => invoke('list_jobs'),
  cancelJob: (id) => invoke('cancel_job', { id }),
  clearJobs: () => invoke('clear_jobs'),
  checkTools: () => invoke('check_tools'),
  updateYtdlp: () => invoke('update_ytdlp'),
  folderOptions: () => invoke('folder_options'),
};
