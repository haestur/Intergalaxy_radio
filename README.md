# Межгалактическое радио (Intergalactic Radio)

**«Межгалактическое радио» (Intergalactic Radio)** — кроссплатформенный музыкальный агрегатор для **Windows**, **Linux** и **Android**, объединяющий медиатеки, поиск, подписки на исполнителей, гибридные плейлисты и единую очередь воспроизведения из шести стриминговых платформ в одном лёгком приложении на базе **Rust**, **Tauri v2** и **SolidJS**.

---

## Основные возможности

- **6 стриминговых платформ в одном окне:** Яндекс Музыка (`YM`), VK Музыка (`VK`), YouTube Music (`YT`), Spotify (`SP`), SoundCloud (`SC`) и Apple Music (`AM`).
- **Агрегированный поиск и дедупликация:** локальный полнотекстовый поиск **SQLite FTS5** дополняется параллельным онлайн-поиском по всем подключённым сервисам. Одинаковые треки объединяются в один `CanonicalTrack` по `ISRC`, нормализованному названию (Jaro–Winkler ≥ 0.92), транслитерации кириллица/латиница и допуску по длительности (±3000 мс).
- **Гибридные (межсервисные) плейлисты:** один плейлист может содержать треки из разных сервисов с индивидуальным предпочтительным источником, сортировкой позиций и экспортом/импортом в JSON.
- **Автоматический фоллбэк и предзагрузка:** если основной источник трека недоступен, `PlayerController` автоматически переключается на следующий доступный источник из `track_sources`. За 10 секунд до конца трека выполняется предзагрузка следующего трека очереди.
- **Кросс-сервисный лайк артистов:** лайк/подписка на исполнителя ставит фоновые задачи в персистентную очередь `sync_queue` с поиском артиста по остальным подключённым платформам (с подтверждением по дискографии и поддержкой ручной привязки `needs_manual_link`).
- **Системная интеграция с ОС:**
  - **Windows / Linux:** нативное воспроизведение через `rodio` + `symphonia` (MP3/AAC/M4A/FLAC/OGG/WAV), локальный loopback HTTP-прокси (включая расшифровку AES-128 HLS и демультиплексирование MPEG-TS), а также системные медиаклавиши **SMTC** / **MPRIS** (`souvlaki`).
  - **Android:** фоновое воспроизведение через Foreground Service (`RadioMediaService`, `MediaPlayer`, `MediaSession`, обработка аудиофокуса и `ACTION_AUDIO_BECOMING_NOISY`, уведомление `MediaStyle` с кнопками управления).
- **Изолированное хранение секретов:** OAuth-токены и сессионные заголовки не сохраняются в открытом виде в SQLite или WebView storage — для доступа используется трейт `SecretStore` (системный `keyring` на Desktop + зашифрованное локальное хранилище `ChaCha20-Poly1305` как резервный вариант / Android).

---

## Поддерживаемые сервисы

| Сервис | Бейдж | Авторизация | Источник аудиопотока |
| --- | :---: | --- | --- |
| **Яндекс Музыка** | `YM` | OAuth (браузерное окно или ручной токен) | Прямой поток (`download-info`: MP3 / AAC / FLAC) |
| **VK Музыка** | `VK` | Веб-сессия (куки) или OAuth-токен | Прямой поток (MP3 / HLS AES-128) |
| **YouTube Music** | `YT` | Сессионные заголовки / куки (`SAPISIDHASH`) или OAuth-токен | Innertube `youtubei/v1/player` (AAC / Opus / HLS) + IFrame `WebPlayback` мост |
| **Spotify** | `SP` | OAuth 2.0 PKCE или токен доступа | `WebPlayback` (требуется интеграция Spotify Web Playback SDK на клиенте) |
| **SoundCloud** | `SC` | OAuth-токен или сессионные куки (`oauth_token`) + динамический `client_id` | Прямой поток (прогрессивный MP3 / HLS) |
| **Apple Music** | `AM` | Developer JWT + `Music-User-Token` | `WebPlayback` (требуется интеграция Apple MusicKit JS на клиенте) |

---

## Архитектура

Приложение разделено на три изолированных слоя со строгим однонаправленным потоком зависимостей:

```text
src/ (SolidJS UI)  ──[Tauri IPC / Events]──▶  src-tauri/ (Адаптер ОС)  ──▶  crates/radio-core/ (Ядро Rust)
```

### Структура репозитория

```text
Intergalaxy_radio/
├── crates/
│   └── radio-core/                 # Платформонезависимое ядро бизнес-логики (Rust)
│       ├── src/
│       │   ├── crypto/             # Трейт SecretStore и MasterCipher (ChaCha20-Poly1305)
│       │   ├── db/                 # Пул SQLite (sqlx), миграции 001_init, 002_fts5, 003_preferences
│       │   ├── matcher/            # Нормализация, транслитерация, ISRC + Jaro-Winkler дедупликация
│       │   ├── player/             # PlayerController, трейт AudioSink, очередь, фоллбэк, предзагрузка
│       │   ├── providers/          # MusicProvider + адаптеры: yandex, vk, ytmusic, spotify, soundcloud, apple
│       │   ├── sync/               # Синхронизация медиатеки, кросс-сервисные лайки, воркер sync_queue
│       │   ├── search.rs           # Агрегированный поиск (локальный FTS5 + онлайн) и ранжирование
│       │   ├── models.rs           # Канонические DTO и контракты сериализации (camelCase)
│       │   └── error.rs            # Типизированные ошибки (thiserror)
│       └── tests/                  # Интеграционные wiremock-тесты и JSON-фикстуры
├── src-tauri/                      # Системная оболочка Tauri v2
│   ├── src/
│   │   ├── audio/                  # HybridAudioSink: rodio + loopback HTTP/HLS/YT-IFrame прокси
│   │   ├── auth_browser.rs         # Встроенное окно авторизации (Desktop/Mobile) и перехват кук/токенов
│   │   ├── commands/               # #[tauri::command] обёртки и рассылка событий
│   │   ├── os_media/               # Интеграция со SMTC / MPRIS (souvlaki) и Android MediaSession
│   │   ├── android_media.rs        # JNI-мост к org.intergalactic.radio.RadioMediaService
│   │   ├── secrets.rs              # PlatformSecretStore (OS Keyring + EncryptedVaultStore)
│   │   └── lib.rs                  # Инициализация приложения, фоновый тикер и обработчик медиаклавиш
│   ├── capabilities/default.json   # Разрешения Tauri v2 для главного окна
│   └── tauri.conf.json             # Конфигурация приложения и бандлов
├── src/                            # Фронтенд (SolidJS + TypeScript strict + Tailwind CSS v4)
│   ├── api/                        # Типизированные вызовы invoke() и подписки на Tauri Events
│   ├── stores/                     # Глобальные сторы: playerStore, libraryStore, accountsStore
│   ├── components/                 # PlayerBar, Sidebar, TrackTable, ProviderBadge
│   └── pages/                      # Library, Search, Playlists, Artists, Connections
├── scripts/
│   └── configure_android_background.py  # Патчер AndroidManifest.xml, MainActivity.kt и RadioMediaService.kt
├── .github/workflows/build.yml     # CI, мультиплатформенная сборка и публикация релизов
├── SPEC.md                         # Полная техническая спецификация и дорожная карта (Этапы 1–8)
└── AGENTS.md                       # Архитектурные правила и регламент разработки
```

---

## Технологический стек

- **Ядро:** Rust (edition 2021), `tokio`, `reqwest` (`rustls-tls`), `sqlx` (SQLite + WAL + FTS5), `thiserror`, `tracing`, `chacha20poly1305`.
- **Оболочка и звук:** Tauri v2, `rodio` (`symphonia-aac`, `symphonia-isomp4`), `souvlaki`, `keyring`, `aes`/`cbc` (HLS), `jni` (Android).
- **Интерфейс:** SolidJS 1.9, TypeScript 5.7 (`strict`, `noUncheckedIndexedAccess`), Tailwind CSS v4, Vite 6, Vitest + `@solidjs/testing-library`.

---

## Локальная разработка и проверка

### Требования

- **Rust** (stable, `rustfmt`, `clippy`)
- **Node.js 22+** и `npm`
- **Linux системные зависимости для Tauri:**
  ```bash
  sudo apt-get install -y libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libdbus-1-dev libasound2-dev
  ```

### Команды

```bash
# Установка зависимостей фронтенда
npm install

# Запуск в режиме разработки (Desktop)
npx tauri dev

# Проверка Rust (форматирование, линтер, тесты)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Проверка фронтенда (типы, юнит-тесты, сборка)
npm run typecheck
npm run test
npm run build
```

---

## Сборка и релизы (GitHub Actions)

Пайплайн описан в [`.github/workflows/build.yml`](.github/workflows/build.yml) и собирает артефакты для:
- **Linux (`x86_64`):** `.deb`, `.AppImage`
- **Windows (`x86_64`):** `.msi`, `.exe` (NSIS)
- **Android (`aarch64` + `armv7`):** подписанный универсальный `.apk`

### Как выпустить релиз (за один прогон workflow при `push`)

Воркфлоу запускается **ровно один раз** на `push` в `main`/`master` (без дублирования по триггеру `push.tags`). Релиз создаётся автоматически, если выполнено одно из условий:

1. **Тег с версией указан в сообщении коммита** (в заголовке или директивой `tag:` / `release:` в теле коммита), например:
   ```bash
   git commit -m "v0.49" -m "- Исправлено воспроизведение YouTube Music
   - Обновлена документация в README.md"
   git push origin main
   ```
   Также поддерживаются форматы `v0.49.0`, `v0.49.0-beta.1`, `build 0.49`, `release 0.49`, `update 0.49`, `tag: v0.49`.
2. **К коммиту привязан локальный git-тег `v*`** и отправлен вместе с веткой (`git push origin main --follow-tags`): запускается один прогон ветки, который обнаружит тег на `HEAD` и опубликует релиз.
3. **Ручной запуск** через `workflow_dispatch` с параметрами `release_tag` и `release_notes`.

В **Release Notes** автоматически попадает описание/комментарии из коммита (тело коммита, либо полное сообщение коммита, если в заголовке помимо версии есть пояснение). Все собранные бандлы (`.deb`, `.AppImage`, `.msi`, `.exe`, `.apk`) прикрепляются к релизу на GitHub.

---

## Дорожная карта

Дальнейшие этапы развития описаны в [`SPEC.md`](SPEC.md) (раздел 9):
- **Этап 7:** локальные аудиофайлы (`provider = "local"`), управляемый LRU-кэш и офлайн-скачивание, поддержка self-hosted серверов Navidrome / OpenSubsonic.
- **Этап 8:** синхронизированные тексты песен (`.lrc` / `LRCLIB`) и полноэкранный мобильный плеер.

---

## Лицензия

MIT (см. [`LICENSE`](LICENSE)).
