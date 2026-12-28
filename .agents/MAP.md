# Project Map

Structural index of **Pluck** (Tauri desktop client for Lampac): file roles and JS <-> Rust IPC contracts for AI agents. Built from actual code; see `AGENTS.md` for update rules.

## Project Context (Repomix)

The `repomix/` contains snapshots of the codebase. **Never edit files in `repomix/`**.

- `repomix/frontend.xml` - frontend (excluding CSS).
- `repomix/backend.xml` - backend.
- `repomix/project-context.xml` - the full project codebase (use this for end-to-end features that involve both the frontend and the backend).
- `repomix/frontend-css-classes.xml` - CSS classes allowed in `frontend/` (shared UI CSS + app styles).
- `repomix/landing-css-classes.xml` - CSS classes allowed in `landing/` (shared UI CSS + landing styles).
- `repomix/locales-categories.xml` - unique TOML section headers from `locales/*`.

## Frontend

- `frontend/index.html`: Single-page app shell loading global navigation, the topbar Shazam history popover, the root notification container, vendor player/stream libraries (ArtPlayer, hls.js, dash.js), and the client router.
- `frontend/js/i18n.js`: Client-side i18n loader fetching the active locale bundle via IPC, formatting interpolated and pluralized strings, and translating DOM `data-i18n*` attributes.
- `frontend/js/router.js`: Hash-based client router managing i18n, notification, and Shazam history initialization, deep-link routing, `data-external` link handling, template loading and translation, page lifecycles, history navigation, scroll restoration, global search, and the server status badge.
- `frontend/js/store.js`: Global reactive state store caching runtime status, logs, update progress, home feed, watching/viewed/later lists, Shazam history change notifications, and Tauri event subscriptions.
- `frontend/js/utils/media.js`: Shared formatting and query-building utilities for clocks, durations, episode keys, sync summaries, status blocks, and video requests.
- `frontend/js/utils/share.js`: Share-link builder generating landing URLs with ASCII `tl` slugs and copying them to the clipboard with in-app notification feedback.
- `frontend/js/components/notifications.js`: In-app notification engine managing compact and rich cards, urgency timers, deduplication, modal/fullscreen stack transitions, and backend event handling.
- `frontend/js/components/photo-placeholder.js`: Shared image-fallback helpers creating and styling placeholder blocks (`NO COVER` for titles, `NO PHOTO` for people) and toggling image visibility.
- `frontend/js/components/player.js`: Modal ArtPlayer controller coordinating stream resolution, playback events, keyboard/mouse shortcuts, fullscreen sync, episode switching, progress commits, still capture, Shazam recognition, and VLC handoff.
- `frontend/js/components/player/engines.js`: Stream playback adapter managing MPEG-DASH, HLS, and native HTML5 video attachment on ArtPlayer, in-player quality controls, and VLC target extraction.
- `frontend/js/components/player/progress.js`: Watch-progress tracking module handling playback session state, completion thresholds, saved timecodes, and sync commits.
- `frontend/js/components/player/shazam.js`: Music-recognition controller mounting the in-player Shazam button, animating synchronized progress-wave and backdrop-glow effects, capturing from ArtPlayer or active VLC sessions, and displaying result notifications.
- `frontend/js/components/player/stills.js`: Frame-capture controller mounting the in-player still button, capturing native-resolution PNG frames with CORS fallback, invoking Rust persistence, and showing preview notifications with a reveal action.
- `frontend/js/components/player/subtitles.js`: Subtitle controller managing external WebVTT fetching, in-player external/HLS/DASH track switching, and the custom cue overlay.
- `frontend/js/components/player/vlc-bridge.js`: Frontend bridge for querying VLC availability, managing external VLC sessions, and syncing VLC progress and exit events.
- `frontend/js/components/shazam-history.js`: Topbar Shazam history popover controller supporting debounced track search, paginated scrolling, external track links, single-track and full-history deletion with confirmation, and database stats display.
- `frontend/js/components/video-tab.js`: Title video-source browser handling balancer fetching, season/episode/voice filtering, and sync slot highlighting.
- `frontend/js/pages/root.js`: Home page controller rendering the TMDB catalog feed along with the watching, later, and viewed library tabs and their list actions.
- `frontend/js/pages/title.js`: Movie and series detail page controller managing metadata rendering, resume actions, poster later/share buttons, the collection widget, and the info/video tabs.
- `frontend/js/pages/person.js`: Person detail page controller rendering biography data, the share button, and filterable, sortable filmography credits.
- `frontend/js/pages/search.js`: Search results page controller supporting paginated title and person queries with media-type filtering.
- `frontend/js/pages/config.js`: Configuration controller managing `config/app.json` app settings via generic `data-setting` bindings, the `init.conf` JSON editor with syntax highlighting, and double-confirmed `data/` clearing.
- `frontend/js/pages/update.js`: Runtime and app updates page controller managing .NET/Lampac updates and downgrades, Pluck self-updates, server start/stop controls, footer repo/license links, and log output.
- `frontend/pages/root.html`: HTML template for the home feed, watching, later, and viewed tabs.
- `frontend/pages/title.html`: HTML template for title details, video source filters, and the modal video player.
- `frontend/pages/person.html`: HTML template for person details and filmography listings.
- `frontend/pages/search.html`: HTML template for search results and pagination controls.
- `frontend/pages/config.html`: HTML template for the `config/app.json` app settings panel, the `init.conf` JSON editor, data storage cards, and confirmation dialogs.
- `frontend/pages/update.html`: HTML template for runtime/app version cards, server controls, and the live log terminal.

## Backend

- `src-tauri/build.rs`: Tauri Cargo build script invoking `tauri_build::build()`.
- `src-tauri/src/main.rs`: Desktop binary entry point delegating startup to `app_lib::run()`.
- `src-tauri/src/lib.rs`: Tauri application setup, single-instance and deep-link wiring, managed state registration, autostart/shutdown hooks, and IPC command handlers.
- `src-tauri/src/i18n.rs`: Embedded TOML localization engine flattening locale dictionaries, handling interpolation and CLDR pluralization, and serving the active bundle to the frontend.
- `src-tauri/src/notify.rs`: Notification payload builder and `app-notify` event emitter for showing or dismissing in-app notifications from Rust.
- `src-tauri/src/runtime.rs`: Versioned .NET 10 and Lampac runtime manager handling update checks, downloads, extraction, downgrades, pruning, and data symlinks.
- `src-tauri/src/server.rs`: Lampac child-process lifecycle manager handling config sync, stdout/stderr log buffering, health-check polling, and OS process cleanup.
- `src-tauri/src/single_instance.rs`: Cross-platform single-instance lock and activation relay using a Unix socket with flock on Linux and a Named Pipe on Windows.
- `src-tauri/src/deep_link.rs`: Deep-link `pluck://` URL parser and validator, cold/warm start delivery queue, and Windows HKCU protocol registration.
- `src-tauri/src/tmdb.rs`: Metadata client fetching home feeds, title details, person details, search results, and movie collections through Lampac's TMDB/CUB proxy.
- `src-tauri/src/video.rs`: Video source aggregator querying Lampac balancers, normalizing voice names, resolving and probing streams, and converting subtitles to WebVTT.
- `src-tauri/src/sync.rs`: Watch-state synchronization client reading and persisting timecodes plus watching, later, and viewed items via Lampac's storage and timecode APIs.
- `src-tauri/src/config.rs`: App settings (`config/app.json`) fault-tolerant loading and atomic patch persistence, user `init.conf` validation, proxy-list reading, and atomic persistence plus Lampac `data/` usage statistics and scoped cleanup.
- `src-tauri/src/updater.rs`: Self-updater for the Pluck binary checking GitHub Releases, downloading and extracting platform archives, replacing the executable, and restarting.
- `src-tauri/src/vlc.rs`: External VLC player integration handling binary discovery, HTTP-interface launch, session tracking, progress polling, Shazam playback preparation, and process termination.
- `src-tauri/src/stills.rs`: Video still persistence saving full-resolution PNG frames to `stills/` with sanitized unique filenames and opening the folder in the system file manager.
- `src-tauri/src/external.rs`: External OS opener validating allowlisted URL schemes and opening the embedded `LICENSE` via a read-only temporary `.txt` file.
- `src-tauri/src/shazam/mod.rs`: Shazam module facade managing recognition cancellation state, staged forward capture orchestration, and IPC command handlers.
- `src-tauri/src/shazam/audio.rs`: In-memory stream audio extractor and decoder supporting HLS, DASH, and HTTP Range direct containers via Symphonia with optional system `ffmpeg` fallback to 16 kHz mono PCM.
- `src-tauri/src/shazam/fingerprint.rs`: Wrapper around `songrec-lib` generating Shazam audio signatures from 16 kHz mono PCM buffers.
- `src-tauri/src/shazam/client.rs`: Direct Shazam discovery v5 HTTP client with strict `.no_proxy()` isolation and opt-in `init.conf` SOCKS5/HTTP proxy fallback.
- `src-tauri/src/shazam/db.rs`: Bundled SQLite (`data/shazam.db`) persistence layer storing deduplicated recognized tracks with paginated Unicode search, history cleanup, and database stats.

## Configs

- `locales/*.toml`: Localization dictionaries for UI text, formatted app logs, and backend messages shared by Rust, JavaScript, and HTML templates.
- `configs/voices.toml`: Voice normalization rules defining noise tokens, stripped words, category aliases, studio synonyms, and balancer-based groupings.
- `configs/init.conf.default`: Embedded default Lampac configuration template seeded to `config/init.conf` on first run, defining local listen settings, skipped modules, Chromium/online/SISI options, and TMDB proxy rules.
- `src-tauri/Cargo.toml`: Rust crate manifest declaring package metadata, repository URL for self-updates, and cross-platform dependencies.
- `src-tauri/tauri.conf.json`: Tauri application configuration specifying frontend path, window settings, identifier, and global Tauri API exposure.

## IPC Contract: JS <-> Rust

### Commands (JS -> Rust)

| Command                      | JS caller(s)                                                                                                   | Rust handler                                        |
| ---------------------------- | -------------------------------------------------------------------------------------------------------------- | --------------------------------------------------- |
| `get_i18n_bundle`            | `frontend/js/i18n.js`                                                                                          | `src-tauri/src/lib.rs::get_i18n_bundle`             |
| `take_pending_deep_link`     | `frontend/js/router.js`                                                                                        | `src-tauri/src/lib.rs::take_pending_deep_link`      |
| `get_runtime_status`         | `frontend/js/store.js`                                                                                         | `src-tauri/src/lib.rs::get_runtime_status`          |
| `get_server_logs`            | `frontend/js/store.js`                                                                                         | `src-tauri/src/lib.rs::get_server_logs`             |
| `check_updates`              | `frontend/js/store.js`                                                                                         | `src-tauri/src/lib.rs::check_updates`               |
| `update_dotnet`              | `frontend/js/pages/update.js`                                                                                  | `src-tauri/src/lib.rs::update_dotnet`               |
| `downgrade_dotnet`           | `frontend/js/pages/update.js`                                                                                  | `src-tauri/src/lib.rs::downgrade_dotnet`            |
| `update_lampac`              | `frontend/js/pages/update.js`                                                                                  | `src-tauri/src/lib.rs::update_lampac`               |
| `downgrade_lampac`           | `frontend/js/pages/update.js`                                                                                  | `src-tauri/src/lib.rs::downgrade_lampac`            |
| `update_app`                 | `frontend/js/pages/update.js`                                                                                  | `src-tauri/src/lib.rs::update_app`                  |
| `start_lampac`               | `frontend/js/pages/update.js`                                                                                  | `src-tauri/src/lib.rs::start_lampac`                |
| `stop_lampac`                | `frontend/js/pages/update.js`                                                                                  | `src-tauri/src/lib.rs::stop_lampac`                 |
| `get_home_feed`              | `frontend/js/store.js`                                                                                         | `src-tauri/src/lib.rs::get_home_feed`               |
| `get_media_details`          | `frontend/js/pages/title.js`                                                                                   | `src-tauri/src/lib.rs::get_media_details`           |
| `get_media_collection`       | `frontend/js/pages/title.js`                                                                                   | `src-tauri/src/lib.rs::get_media_collection`        |
| `get_person_details`         | `frontend/js/pages/person.js`                                                                                  | `src-tauri/src/lib.rs::get_person_details`          |
| `search_tmdb`                | `frontend/js/pages/search.js`                                                                                  | `src-tauri/src/lib.rs::search_tmdb`                 |
| `get_video_sources`          | `frontend/js/components/video-tab.js`, `frontend/js/components/player.js`                                      | `src-tauri/src/lib.rs::get_video_sources`           |
| `resolve_video_stream`       | `frontend/js/components/player.js`                                                                             | `src-tauri/src/lib.rs::resolve_video_stream`        |
| `probe_stream`               | `frontend/js/components/player.js`                                                                             | `src-tauri/src/lib.rs::probe_stream`                |
| `fetch_subtitle_vtt`         | `frontend/js/components/player/subtitles.js`                                                                   | `src-tauri/src/lib.rs::fetch_subtitle_vtt`          |
| `get_watching_list`          | `frontend/js/store.js`                                                                                         | `src-tauri/src/lib.rs::get_watching_list`           |
| `get_viewed_list`            | `frontend/js/store.js`                                                                                         | `src-tauri/src/lib.rs::get_viewed_list`             |
| `get_later_list`             | `frontend/js/store.js`                                                                                         | `src-tauri/src/lib.rs::get_later_list`              |
| `get_title_sync`             | `frontend/js/pages/title.js`                                                                                   | `src-tauri/src/lib.rs::get_title_sync`              |
| `commit_watch_progress`      | `frontend/js/components/player/progress.js`                                                                    | `src-tauri/src/lib.rs::commit_watch_progress`       |
| `mark_title_viewed`          | `frontend/js/pages/root.js`, `frontend/js/pages/title.js`                                                      | `src-tauri/src/lib.rs::mark_title_viewed`           |
| `add_to_later`               | `frontend/js/pages/title.js`                                                                                   | `src-tauri/src/lib.rs::add_to_later`                |
| `remove_from_watching`       | `frontend/js/pages/root.js`, `frontend/js/pages/title.js`                                                      | `src-tauri/src/lib.rs::remove_from_watching`        |
| `remove_from_viewed`         | `frontend/js/pages/root.js`                                                                                    | `src-tauri/src/lib.rs::remove_from_viewed`          |
| `remove_from_later`          | `frontend/js/pages/root.js`, `frontend/js/pages/title.js`                                                      | `src-tauri/src/lib.rs::remove_from_later`           |
| `return_to_watching`         | `frontend/js/pages/root.js`                                                                                    | `src-tauri/src/lib.rs::return_to_watching`          |
| `get_app_settings`           | `frontend/js/pages/config.js`                                                                                  | `src-tauri/src/lib.rs::get_app_settings`            |
| `update_app_settings`        | `frontend/js/pages/config.js`                                                                                  | `src-tauri/src/lib.rs::update_app_settings`         |
| `get_init_conf`              | `frontend/js/pages/config.js`                                                                                  | `src-tauri/src/lib.rs::get_init_conf`               |
| `save_init_conf`             | `frontend/js/pages/config.js`                                                                                  | `src-tauri/src/lib.rs::save_init_conf`              |
| `download_default_init_conf` | `frontend/js/pages/config.js`                                                                                  | `src-tauri/src/lib.rs::download_default_init_conf`  |
| `get_data_stats`             | `frontend/js/pages/config.js`                                                                                  | `src-tauri/src/lib.rs::get_data_stats`              |
| `clear_lampac_data`          | `frontend/js/pages/config.js`                                                                                  | `src-tauri/src/lib.rs::clear_lampac_data`           |
| `vlc_info`                   | `frontend/js/components/player/vlc-bridge.js`                                                                  | `src-tauri/src/vlc.rs::vlc_info`                    |
| `open_in_vlc`                | `frontend/js/components/player/vlc-bridge.js`                                                                  | `src-tauri/src/vlc.rs::open_in_vlc`                 |
| `close_vlc_session`          | `frontend/js/components/player/vlc-bridge.js`                                                                  | `src-tauri/src/vlc.rs::close_vlc_session`           |
| `vlc_prepare_shazam`         | `frontend/js/components/player/shazam.js`                                                                      | `src-tauri/src/vlc.rs::vlc_prepare_shazam`          |
| `save_still`                 | `frontend/js/components/player/stills.js`                                                                      | `src-tauri/src/stills.rs::save_still`               |
| `open_stills_dir`            | `frontend/js/components/player/stills.js`                                                                      | `src-tauri/src/stills.rs::open_stills_dir`          |
| `open_external_url`          | `frontend/js/router.js`, `frontend/js/components/player/shazam.js`, `frontend/js/components/shazam-history.js` | `src-tauri/src/external.rs::open_external_url`      |
| `open_license`               | `frontend/js/pages/update.js`                                                                                  | `src-tauri/src/external.rs::open_license`           |
| `shazam_recognize`           | `frontend/js/components/player/shazam.js`                                                                      | `src-tauri/src/shazam/mod.rs::shazam_recognize`     |
| `shazam_cancel`              | `frontend/js/components/player/shazam.js`                                                                      | `src-tauri/src/shazam/mod.rs::shazam_cancel`        |
| `shazam_list_tracks`         | `frontend/js/components/shazam-history.js`                                                                     | `src-tauri/src/shazam/mod.rs::shazam_list_tracks`   |
| `shazam_delete_track`        | `frontend/js/components/shazam-history.js`                                                                     | `src-tauri/src/shazam/mod.rs::shazam_delete_track`  |
| `shazam_clear_history`       | `frontend/js/components/shazam-history.js`                                                                     | `src-tauri/src/shazam/mod.rs::shazam_clear_history` |
| `shazam_get_stats`           | `frontend/js/components/shazam-history.js`                                                                     | `src-tauri/src/shazam/mod.rs::shazam_get_stats`     |

### Events (Rust -> JS)

| Event              | Rust emitter                  | JS listener(s)                                |
| ------------------ | ----------------------------- | --------------------------------------------- |
| `app-notify`       | `src-tauri/src/notify.rs`     | `frontend/js/store.js`                        |
| `deep-link`        | `src-tauri/src/deep_link.rs`  | `frontend/js/store.js`                        |
| `lampac-log`       | `src-tauri/src/server.rs`     | `frontend/js/store.js`                        |
| `runtime-progress` | `src-tauri/src/lib.rs`        | `frontend/js/store.js`                        |
| `server-status`    | `src-tauri/src/server.rs`     | `frontend/js/store.js`                        |
| `shazam:stage`     | `src-tauri/src/shazam/mod.rs` | `frontend/js/store.js`                        |
| `vlc:progress`     | `src-tauri/src/vlc.rs`        | `frontend/js/components/player/vlc-bridge.js` |
| `vlc:exit`         | `src-tauri/src/vlc.rs`        | `frontend/js/components/player/vlc-bridge.js` |
