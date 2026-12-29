<div class="bp-frame bp-frame--grid bp-frame--crosshair">
  <div class="bp-cluster bp-gap-6">
    <img class="landing-hero__logo" src="landing/img/pluck.webp" alt="Pluck logo" width="150" height="150" style="width: 150px; height: 150px;">
    <div style="display: flex; flex-direction: column; justify-content: center;">
      <h1>Pluck</h1>
      <em>— free and open-source. It just works.</em>
    </div>
  </div>
</div>
<div class="bp-hatch"></div>

<br>

Легковесный нативный десктопный оркестратор локального инстанса Lampac.

Pluck обеспечивает интеграцию с локальным backend-сервером, управление его жизненным циклом и предоставляет удобный интерфейс для работы с медиатекой: просмотра метаданных, каталогов, информации о фильмах, сериалах, мультфильмах, аниме и актерах, актуальных лент и пользовательских закладок.

Построен на [Rust](https://rust-lang.org/) + [Tauri v2](https://v2.tauri.app/).

![Pluck Hero Banner](https://nzsh-cdn-like.pages.dev/img/hub/pluck/pluck-hero-banner.webp)

## Главные возможности

- Обновление Lampac и самого приложения в один клик.
- Актуальные ленты "В кино", "В тренде", "Популярное" и т.д.
- Поиск по тайтлам и актерам
- Закладки "Смотрю", "Потом" и "Просмотрено".
- Коллекции полнометражных фильмов/мультфильмов/аниме из одной серии.
- _И многое другое._

## Особенности архитектуры

- **Нативный WebView** - использование системных движков рендеринга вместо встроенного Chromium (Electron).
- **Оркестрация backend** - управление жизненным циклом локального экземпляра Lampac: запуск, перезапуск, мониторинг состояния и корректное завершение процессов.
- **Изоляция и безопасность (IPC)** - разграничение взаимодействия между интерфейсом и системным слоем Rust средствами Tauri v2.
- **Минимальный размер** - компактные нативные сборки без необходимости поставлять отдельный браузерный runtime.

## Установка

[Подробнее](https://nzsh.cc/app/pluck/) (для чайников).

### Зависимости / Требования

Поддерживаемые платформы:

- Windows 10/11 x64
- Linux x64

Релиз идет в виде отдельных бинарных файлов ELF/EXE, без пакетов `.deb`, `.rpm`, `.AppImage` и установщика, поэтому для запуска требуются зависимости.

### Linux

Нужен пакет `webkit2gtk-4.1`.

**Debian:**

```bash
sudo sh -c "apt update && apt install libwebkit2gtk-4.1-0"
```

**Arch:**

```bash
sudo pacman -S --needed webkit2gtk-4.1
```

**openSUSE:**

```bash
sudo zypper in libwebkit2gtk-4_1-0
```

**Fedora:**

```bash
sudo dnf install webkit2gtk4.1
```

### Windows

В большинстве актуальных установках Windows 10 и Windows 11 компонент **WebView2** уже есть в системе.

Если не работает (актуально для старых версий Windows 10, сборок LTSC или систем с отключенными обновлениями) - установить [WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/#download-section) (Evergreen Bootstrapper).

## Разработка и сборка

Смотреть: [DEV.md](DEV.md).

## Кредиты

- [Tauri](https://tauri.app/)
- [Lampac](https://github.com/lampac-nextgen/lampac)
- [ArtPlayer](https://github.com/zhw2590582/artplayer)
- [hls.js](https://github.com/video-dev/hls.js/)
- [dash.js](https://github.com/dash-industry-forum/dash.js/)

## Отказ от ответственности

Программное обеспечение предоставляется «как есть» (as-is), без каких-либо явных или подразумеваемых гарантий. Автор или авторы не несут ответственности за работоспособность приложения на конкретном оборудовании, сохранность пользовательских данных, а также за любые прямые или косвенные убытки, связанные с его использованием.

## Лицензия

[AGPL-3.0](LICENSE)
