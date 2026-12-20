# Contributing & Commit Guidelines

This repository follows the [Conventional Commits](https://www.conventionalcommits.org/) specification to keep git history clean, consistent, and machine-readable for both humans and AI agents.

For project setup, architecture details, and code comment rules, see `AGENTS.md` and `DEV.md`.

## Commit Guidelines

```text
<type>(<scope>): <short summary>
```

Omit `(<scope>)` only when a commit spans multiple unrelated areas (e.g., `chore: update .gitignore`).

### Rules

- **Language:** Write all commit titles and bodies in **English**.
- **Format:** Use imperative mood, lowercase summary, no trailing period, and keep the subject line under 72 characters.
- **No duplicate type/scope:** Never repeat the type as the scope (use `ci(build):` or `ci:`, not `ci(ci):`).
- **Breaking changes:** Add `!` right before the colon: `refactor(ipc)!: change playback event payload`.
- **Body (optional):** Add a blank line after the subject when context is needed. Explain *why* the change was made, not a line-by-line diff.
- **Atomic commits:** Keep one logical change per commit. Do not mix unrelated work (e.g., `src-tauri/` logic with `landing/` edits or formatting-only sweeps).
- **Exception for `README.md` and `DEV.md`:** Commits that only update `README.md` or `DEV.md` must omit the `type(scope):` prefix and use literally:
  - `update README.md`
  - `update DEV.md`

### Types

| Type | Purpose |
| --- | --- |
| `feat` | New feature or user-facing capability |
| `fix` | Bug fix |
| `docs` | Documentation changes (other than standalone `README.md`/`DEV.md`) and `landing/` updates |
| `style` | Code formatting, whitespace, or lint fixes with no behavior change |
| `refactor` | Code restructuring or cleanup without new features or bug fixes |
| `perf` | Performance or memory optimization |
| `test` | Adding or updating tests |
| `build` | Build config, Tauri bundling, Cargo settings, packaging scripts, or release extras (`Cargo.toml`, `tauri.conf.json`, `scripts/`, `extra/`) |
| `ci` | GitHub Actions workflows and automation (`.github/`) |
| `chore` | Routine maintenance, repo housekeeping, and agent/config docs (`AGENTS.md`, `CLAUDE.md`, `.agents/`) |
| `deps` | Adding, removing, or updating dependencies (Cargo crates, vendored libs) |
| `security` | Security patches, permission/capability changes (`src-tauri/capabilities/`), or vulnerability fixes |
| `revert` | Reverting a previous commit (mention the reverted commit hash or title in the message) |

### Scopes

Always use **lowercase** scopes matching the project structure:

- `frontend` - desktop UI (`frontend/`)
- `backend` - Rust backend and Tauri app logic (`src-tauri/`)
- `ipc` - JS <-> Rust Tauri commands and events
- `configs` - application configuration files (`configs/`)
- `landing` - standalone static site (`landing/`)
- `scripts` - helper and development scripts (`scripts/`)
- `extra` - auxiliary and distribution files outside core app logic (e.g., launchers, platform helpers, release extras in `extra/`)
- `agents` - agent instructions and project map (`.agents/`, `AGENTS.md`, `CLAUDE.md`)
- `<module>` - specific module name when a change is isolated to one area (e.g., `vlc`, `tmdb`)

### Examples

Good:

```text
feat(backend): save playback position on pause
fix(frontend): reset scroll position when switching pages
refactor(ipc)!: rename player state event payload
docs(landing): update release download links
build(extra): add linux start.sh launcher
chore(agents): update MAP.md after module split
update README.md
```

Bad:

```text
docs: update README.md                  # breaks the README.md exception
Fix(Frontend): Fixed playback bug.      # wrong case, past tense, trailing period
feat(backend): добавил сохранение       # non-English message
chore: fix bug and update landing       # mixes unrelated changes
```
