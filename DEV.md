# Разработка и сборка

## Rust и Tauri CLI

- **Rust и Cargo** - установка через [rustup](https://rustup.rs/).
- **Tauri CLI v2** - устанавливается один раз глобально:

```bash
cargo install tauri-cli --version "^2.0.0" --locked
```

## Linux

Нужны базовые инструменты сборки C (`gcc`, `pkg-config`), `webkit2gtk-4.1`, `librsvg2` и `alsa`.

**Debian 13 / Ubuntu 24.04:**

```bash
sudo sh -c "apt update && apt install build-essential pkg-config libwebkit2gtk-4.1-dev librsvg2-dev libasound2-dev"
```

**Arch Linux:**

```bash
sudo pacman -S --needed base-devel webkit2gtk-4.1 librsvg alsa-lib
```

**openSUSE (Leap / Tumbleweed):**

```bash
sudo zypper in gcc pkg-config 'pkgconfig(webkit2gtk-4.1)' 'pkgconfig(librsvg-2.0)' 'pkgconfig(alsa)'
```

Для остальных дистрибутивов см. [документацию Tauri](https://v2.tauri.app/start/prerequisites/).

## Windows 10/11

[Microsoft C++ Build Tools](https://v2.tauri.app/start/prerequisites/#microsoft-c-build-tools).

В большинстве актуальных установках Windows 10 и Windows 11 компонент **WebView2** уже есть в системе.

Актуально для старых версий Windows 10 (~1803), сборок LTSC или систем с отключенными обновлениями - установить [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/#download-section) (Evergreen Bootstrapper).

Подробнее в [документации](https://v2.tauri.app/start/prerequisites/#windows).

## Скрипты

_Для запуска скриптов на Windows, требуется git bash (он же просто [git на windows](https://git-scm.com/install/windows)) или смотреть команды в скриптах._

Запуск в режиме разработки _(при первом запуске Cargo скачает и соберет зависимости из `src-tauri/Cargo.toml`):_

```bash
./scripts/run.sh
```

Сборка релизного бинарника:

```bash
./scripts/build.sh
```

Очистка артефактов сборки Rust:

```bash
./scripts/clean.sh
```

Запуск сервера лендинга:

```bash
./scripts/landing.sh
```

Доп. контекст для AI агента:

```bash
npm install -g repomix
```

```bash
./scripts/repomix.sh
```
