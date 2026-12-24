# Project Guide

Desktop app built with Tauri v2: Rust backend (`src-tauri/`), vanilla JS/HTML frontend (`frontend/`), configs (`configs/`), and localization dictionaries (`locales/`). `landing/` is a standalone static site outside the desktop app.

## Language Scope

- **English only:** `AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md`, all files inside `.agents/` (maps, architecture notes, agent instructions), and git commit messages.
- **Russian only:** all code comments inside `frontend/`, `landing/`, `src-tauri/`, `configs/`, and `locales/` (comments only, not keys or string values).

## Stack and Environment Constraints

- Do NOT use Node.js, npm, bundlers, or frontend frameworks. Never suggest installing npm packages and never create `package.json`.
- Frontend: plain JS (`frontend/js/`) and HTML (`frontend/pages/`).
- Backend: Rust + Tauri v2 (`src-tauri/src/`).

## Localization (i18n)

- Do NOT hardcode user-facing UI text, labels, placeholders, tooltips, error/status messages, or formatted app log strings in HTML, JS, or Rust. Store all such text in `locales/`.
- Do NOT create new files in `locales/` unless explicitly requested; only add or edit keys in existing locale files (e.g., `locales/ru.toml`).
- Keep TOML keys in English `snake_case`, and preserve existing string wording verbatim (including intentional English or stylized labels like `SERVER: STOPPED` or `error`) unless explicitly asked to rewrite or translate copy.
- Usage:
  - HTML: `data-i18n`, `data-i18n-placeholder`, `data-i18n-title`, `data-i18n-aria` (applied automatically by `frontend/js/router.js`).
  - JS: `t(key, params)` and `tp(key, count, params)` from `frontend/js/i18n.js`.
  - Rust: `i18n::t(key)`, `i18n::tf(key, params)`, and `i18n::tp(key, count, params)` from `src-tauri/src/i18n.rs`.
- Do NOT localize machine identifiers (IPC command/event names, Rust enum values, `data-status`/`data-route` attributes, file paths, URLs, or raw external process logs).

## Notifications

- Always use the in-app notification engine (never native OS notifications or ad-hoc toast/alert UI). Pass pre-localized strings via `t()` / `i18n::t()`.
- **Urgency presets:** `trivial`, `normal`, `important`, `critical` (sticky, manual close only). Cards with `actions` auto-promote below `important`.
- **Modes:** pass a string or `{ message }` alone for a compact nameless toast (no close button, click-to-dismiss); pass any combination of `title`, `description`, `image` (`imageAlt`), `actions`, `urgency` for a full card.
- **Deduplication & lifecycle:** omit `id` to stack independent cards; pass a fixed `id` to update an active card in place and reset its timer. Modal and fullscreen placement/transitions are handled automatically.
- **Actions & styling:** action clicks do NOT dismiss unless `dismiss: true` / `.dismiss_on_click()`. Customize specific notifications via `variant` (`data-variant` attribute), `className`, or `vars` (`--notif-*` CSS variables).
- **JS (`frontend/js/components/notifications.js`):**
  - `notify(message | options)` -> returns handle `{ id, dismiss(), update(patch), setAction(index, patch) }`; also `updateNotification(id, patch)` and `dismissNotification(id)`.
  - Action item: `{ label, onClick(handle, event), primary?, dismiss? }`.
  - `registerNotificationAction(name, fn)` registers named frontend handlers callable from Rust buttons.
- **Rust (`src-tauri/src/notify.rs`):**
  - `notify::emit(&app, payload)` and `notify::dismiss(&app, id)`.
  - Build payload with `NotificationPayload::new()` or `NotificationPayload::compact(msg)` plus `.with_id/message/title/description/image/image_alt/urgency/action/variant/class_name/var(...)` (`Urgency::Trivial | Normal | Important | Critical`).
  - Declarative buttons: `NotificationAction::route(label, hash)`, `::command(label, cmd, args)`, `::custom(label, name, payload)` with optional `.primary()` and `.dismiss_on_click()`.

## Repomix Freshness

- Before reading any snapshot in `repomix/` for the first time in a session, run `./scripts/repomix.sh`.
- Never edit files inside `repomix/` manually.

## Project Map (`.agents/MAP.md`)

- Read `.agents/MAP.md` before starting any task. If it does not exist, inspect the codebase and create it from actual code.
- Update `.agents/MAP.md` ONLY on structural changes: adding, removing, or renaming files, changing Tauri commands/events, or changing module responsibilities. Do NOT touch it when only comments or internal logic change.
- Structure the file into exactly 4 sections: `Frontend`, `Backend`, `Configs`, and `IPC Contract: JS <-> Rust`.
- Completeness: cover every source file and every Tauri command/event. Never omit entries to shorten the file.
- Per-file format (`Frontend`, `Backend`, `Configs`): one bullet per file (`- path: one short sentence describing its primary role`).
- IPC format (`IPC Contract: JS <-> Rust`): two compact Markdown tables:
  - `Commands (JS -> Rust)`: `command | JS caller(s) | Rust handler`
  - `Events (Rust -> JS)`: `event | Rust emitter | JS listener(s)`
- Keep entries dense by excluding noise: do NOT list internal helper functions, struct/object fields, HTML/DOM layout details, implementation steps, or code snippets.

## Code Comment Rules (Russian)

- **Excluded files:** never add or modify comments in `frontend/js/vendor/*`, `frontend/css/monochrome.css`, `src-tauri/build.rs`, `src-tauri/Cargo.*`, `src-tauri/tauri.conf.json`, or `src-tauri/capabilities/*`.
- Write all code comments in Russian.
- Start comments with a lowercase letter (unless starting with a proper noun, acronym, or identifier like `Rust`, `Tauri`, `VLC`, `TMDB`).
- Explain intent ("why") and cross-module links (e.g., which Tauri command JS invokes), not obvious syntax line by line.
- Treat existing comments as potentially outdated or wrong: verify behavior against actual code, then rewrite or delete anything inaccurate.
- In Rust, use `///` only for public functions, structs, and Tauri commands; use `//` for inline logic notes.
- Strict character ban in comments:
  - Never use `ё` (always write `е`).
  - Never use em/en dashes (`—`, `–`), Unicode arrows (`→`, `←`, `↔`), guillemets (`«»`), or emojis.
  - Use plain ASCII alternatives instead: `-`, `->`, and `"`.

## Comment Style Examples

Good:

```js
// отправляет текущую позицию в Rust (vlc.rs) для сохранения прогресса при паузе
```

```rust
/// сохраняет позицию просмотра и синхронизирует состояние плеера
```

Bad:

```js
// Вызываем функцию и передаём данные — серверу → 🎬
```

## Git and Commits

- Do NOT run `git commit`, stage files, or alter git history unless explicitly requested by the user.
- When asked to create commits, read and strictly follow `CONTRIBUTING.md`: English-only messages, Conventional Commits format, lowercase project scopes, and the `update README.md` / `update DEV.md` exception.
- Keep commits atomic: split unrelated changes into separate commits rather than bundling everything into one.

## Quality Gates

- Do NOT modify runtime logic when the task is strictly about comments or documentation.
- After editing any `.rs` file, run `cargo check` inside `src-tauri/` to verify compilation.
- After editing any file in `locales/` or `src-tauri/src/i18n.rs`, run `cargo test i18n` inside `src-tauri/` to verify locale parsing, interpolation, and pluralization.
