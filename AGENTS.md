# Project Guide

Desktop app built with Tauri v2: Rust backend (`src-tauri/`), vanilla JS/HTML frontend (`frontend/`), and configs (`configs/`). `landing/` is a standalone static site outside the desktop app.

## Language Scope

- **English only:** `AGENTS.md`, `CLAUDE.md`, and all files inside `.agents/` (maps, architecture notes, agent instructions).
- **Russian only:** all code comments inside `frontend/`, `landing/`, `src-tauri/`, and `configs/`.

## Stack and Environment Constraints

- Do NOT use Node.js, npm, bundlers, or frontend frameworks. Never suggest installing npm packages and never create `package.json`.
- Frontend: plain JS (`frontend/js/`) and HTML (`frontend/pages/`).
- Backend: Rust + Tauri v2 (`src-tauri/src/`).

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

## Quality Gates

- Do NOT modify runtime logic when the task is strictly about comments or documentation.
- Do NOT run `git commit` or alter git history unless explicitly requested.
- After editing any `.rs` file, run `cargo check` inside `src-tauri/` to verify compilation.
