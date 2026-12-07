# SPEC.md — Техническое задание: «Межгалактическое радио» (Intergalactic Radio)

## 1. Обзор продукта и цели

**«Межгалактическое радио» (Intergalactic Radio)** — кроссплатформенный десктопный и мобильный агрегатор музыкальных стриминговых сервисов, объединяющий медиатеки, поиск, подписки на артистов и плейлисты из шести платформ в одном легком приложении.

### Целевые платформы
* **Windows:** Windows 10 / 11 (x86_64), дистрибутивы `.msi` и `.exe` (NSIS).
* **Linux:** Дистрибутивы x86_64 (Ubuntu 22.04+, Fedora, Arch), пакеты `.AppImage` и `.deb`.
* **Android:** Android 10+ (API 29+, архитектуры `aarch64`, `armv7`), пакет `.apk`.

### Ключевые возможности
1. **Единый доступ к 6 сервисам:** Яндекс Музыка, VK Музыка, YouTube Music, Spotify, SoundCloud, Apple Music.
2. **Гибридные (межсервисные) плейлисты:** Создание плейлистов внутри приложения с добавлением треков из разных сервисов в единую очередь воспроизведения и автоматическим фоллбэком при недоступности основного источника.
3. **Кросс-сервисный лайк артистов:** Лайк или подписка на артиста в одном сервисе автоматически ставит задачу на поиск и лайк этого же артиста во всех остальных подключенных аккаунтах.
4. **Агрегированная медиатека:** Сбор любимых треков, альбомов, артистов и плейлистов со всех платформ в локальную базу SQLite с мгновенным полнотекстовым поиском (FTS5).

---

## 2. Технологический стек и архитектура

### Стек технологий
* **Ядро бизнес-логики (`radio-core`):** Rust (edition 2021), асинхронный рантайм `tokio`, HTTP-клиент `reqwest` (rustls), локальная БД `SQLite` (`sqlx`), парсинг и декодирование аудио `symphonia` + `rodio`, обработка ошибок `thiserror`, логирование `tracing`.
* **Оболочка приложения:** Tauri v2 (использует системный WebView: WebView2 на Windows, WebKitGTK на Linux, Android System WebView на Android).
* **Пользовательский интерфейс (`src/`):** TypeScript (strict), SolidJS (`solid-js`, `solid-js/store`), Tailwind CSS.
* **Сборка и CI/CD:** GitHub Actions (облачная сборка под Windows, Linux и Android без необходимости локальной установки Android SDK/NDK).

### Структура монорепозитория
```text
intergalactic-radio/
├── crates/
│   └── radio-core/                  # Изолированная бизнес-логика на Rust (без зависимостей от Tauri/UI)
│       ├── Cargo.toml
│       ├── src/
│       │   ├── lib.rs
│       │   ├── error.rs             # Типизированные ошибки (ProviderError, MatcherError, StorageError, PlayerError)
│       │   ├── models.rs            # Канонические модели данных и DTO
│       │   ├── crypto/              # Трейт SecretStore и реализация через OS Keyring / Android Keystore
│       │   ├── db/                  # Пул SQLite, репозитории и миграции
│       │   │   └── migrations/
│       │   │       ├── 001_init.sql
│       │   │       └── 002_fts5.sql
│       │   ├── providers/           # Единый трейт MusicProvider и 6 независимых адаптеров
│       │   │   ├── mod.rs
│       │   │   ├── spotify.rs
│       │   │   ├── apple.rs
│       │   │   ├── ytmusic.rs
│       │   │   ├── yandex.rs
│       │   │   ├── vk.rs
│       │   │   └── soundcloud.rs
│       │   ├── matcher/             # Алгоритмы дедупликации треков (ISRC + fuzzy) и сопоставления артистов
│       │   ├── sync/                # Фоновый воркер очереди sync_queue и дельта-индексирования
│       │   └── player/              # Единая очередь воспроизведения, предзагрузка и фоллбэк
│       └── tests/
│           └── fixtures/            # Локальные JSON-фикстуры для wiremock-тестов
├── src-tauri/                       # Системный слой Tauri v2 (IPC, трей, SMTC / MPRIS / Android MediaSession)
│   ├── Cargo.toml
│   ├── tauri.conf.json
│   └── src/
│       ├── main.rs
│       ├── lib.rs
│       ├── commands/                # #[tauri::command] обертки
│       └── os_media/                # Интеграция с медиаклавишами и системными уведомлениями
├── src/                             # Фронтенд на SolidJS + TypeScript + Tailwind CSS
│   ├── api/                         # Типизированные вызовы invoke() и подписки на события Tauri
│   ├── stores/                      # Глобальные сторы (playerStore, libraryStore, accountsStore)
│   ├── components/                  # UI-компоненты (TrackTable, PlayerBar, ProviderBadge, Sidebar)
│   └── pages/                       # Экраны (Library, Playlists, Artists, Search, Connections)
├── .github/
│   └── workflows/
│       └── build.yml                # CI/CD пайплайн сборки для Win, Linux, Android
├── AGENTS.md                        # Правила разработки и проверки для агентов
└── SPEC.md                          # Данная спецификация
```

---

## 3. Доменные модели и контракты IPC

Все структуры, передаваемые между Rust и TypeScript, сериализуются в `camelCase`.

### 3.1. Базовые типы данных
* **`ProviderId`:** `"spotify" | "apple" | "ytmusic" | "yandex" | "vk" | "soundcloud"`
* **`AccountStatus`:** `"active" | "expired" | "disabled"`
* **`StreamPayload`:**
  * `DirectUrl { url: String, format: String, bitrateKbps: u32, headers: HashMap<String, String> }` — для сервисов, отдающих прямой аудиопоток (Яндекс Музыка, VK, YouTube Music, SoundCloud).
  * `WebPlayback { provider: ProviderId, externalId: String, accessToken: String }` — для сервисов с аппаратным DRM в WebView (Spotify Web Playback SDK, Apple MusicKit JS).
* **`CanonicalTrack`:**
  * `id: String` (UUIDv4)
  * `isrc: Option<String>`
  * `title: String`
  * `artistNames: String`
  * `durationMs: u64`
  * `coverUrl: Option<String>`
  * `isLiked: bool`
  * `sources: Vec<TrackSourceInfo>` (список всех сервисов, где доступен трек, с флагом `isAvailable`)
* **`CanonicalArtist`:**
  * `id: String` (UUIDv4)
  * `name: String`
  * `avatarUrl: Option<String>`
  * `isLiked: bool`
  * `sources: Vec<ArtistSourceInfo>` (статус привязки и лайка `isLikedRemote` по каждому из 6 сервисов)
* **`AppError`:**
  * `code: String` (например: `AUTH_EXPIRED`, `STREAM_UNAVAILABLE`, `RATE_LIMITED`, `DB_ERROR`)
  * `message: String`
  * `provider: Option<ProviderId>`

### 3.2. Команды Tauri (`invoke`)
* **Аккаунты и провайдеры:**
  * `provider_list_accounts() -> Vec<AccountDto>`
  * `provider_connect(provider: ProviderId, credentials: AuthPayload) -> AccountDto`
  * `provider_disconnect(provider: ProviderId) -> ()`
  * `provider_sync_library(provider: Option<ProviderId>) -> ()`
* **Поиск и медиатека:**
  * `library_search(query: String, includeOnline: bool) -> SearchResultDto`
  * `library_get_liked_tracks(limit: u32, offset: u32) -> Vec<CanonicalTrack>`
  * `library_get_artists() -> Vec<CanonicalArtist>`
  * `track_toggle_like(trackId: String, liked: bool) -> CanonicalTrack`
* **Кросс-сервисный лайк артистов:**
  * `artist_toggle_like(artistId: String, liked: bool, syncAllProviders: bool) -> CanonicalArtist`
  * `artist_link_source(artistId: String, provider: ProviderId, externalId: String) -> CanonicalArtist`
* **Гибридные плейлисты:**
  * `playlist_list() -> Vec<PlaylistDto>`
  * `playlist_create(title: String, description: Option<String>) -> PlaylistDto`
  * `playlist_get_items(playlistId: String) -> Vec<PlaylistItemDto>`
  * `playlist_add_track(playlistId: String, track: TrackCandidateDto, preferredProvider: ProviderId) -> PlaylistItemDto`
  * `playlist_remove_item(playlistId: String, itemId: String) -> ()`
  * `playlist_reorder_item(playlistId: String, itemId: String, newPosition: u32) -> ()`
  * `playlist_export_json(playlistId: String) -> String`
  * `playlist_import_json(rawJson: String) -> PlaylistDto`
* **Плеер:**
  * `player_play_queue(trackIds: Vec<String>, startIndex: usize) -> PlayerStateDto`
  * `player_toggle_pause() -> PlayerStateDto`
  * `player_next() -> PlayerStateDto`
  * `player_previous() -> PlayerStateDto`
  * `player_seek(positionMs: u64) -> PlayerStateDto`
  * `player_set_volume(volume: f32) -> PlayerStateDto`

### 3.3. События бэкенда (`Tauri Events`)
* `player://state-changed` — обновление текущего трека, активного источника (`activeProvider`), позиции воспроизведения, статуса буферизации или срабатывания фоллбэка.
* `sync://queue-updated` — прогресс выполнения фоновой очереди кросс-сервисных лайков и синхронизации.
* `library://indexed` — уведомление о завершении фонового импорта медиатеки из подключенного сервиса.
* `auth://session-expired` — уведомление о необходимости обновить токен для конкретного `ProviderId`.

---

## 4. Спецификация модулей ядра (`radio-core`)

### 4.1. Адаптеры стриминговых сервисов (`providers/`)
Каждый адаптер реализует единый асинхронный трейт:

```rust
#[async_trait]
pub trait MusicProvider: Send + Sync {
    fn id(&self) -> ProviderId;
    async fn authenticate(&self, payload: AuthPayload) -> Result<AccountProfile, ProviderError>;
    async fn refresh_session(&self) -> Result<(), ProviderError>;
    async fn search_tracks(&self, query: &str, limit: u32) -> Result<Vec<ExternalTrack>, ProviderError>;
    async fn search_artists(&self, query: &str, limit: u32) -> Result<Vec<ExternalArtist>, ProviderError>;
    async fn get_stream(&self, external_id: &str) -> Result<StreamPayload, ProviderError>;
    async fn set_track_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError>;
    async fn set_artist_like(&self, external_id: &str, liked: bool) -> Result<(), ProviderError>;
    async fn fetch_user_library(&self) -> Result<UserLibrarySnapshot, ProviderError>;
}
```

#### Особенности реализации по сервисам
1. **Spotify:** Авторизация по OAuth 2.0 PKCE через локальный loopback-сервер (`127.0.0.1`) или кастомную URI-схему на Android. Метаданные, поиск, лайки и библиотека через Spotify Web API v1. Воспроизведение через встроенный Spotify Web Playback SDK в WebView (требуется активная подписка Spotify Premium).
2. **Apple Music:** Авторизация через Apple Developer JWT + MusicKit JS (`MusicUserToken`). Каталог, библиотека и лайки через Apple Music API v1. Воспроизведение через MusicKit JS внутри WebView с поддержкой Widevine DRM.
3. **YouTube Music:** Авторизация через OAuth 2.0 (TV/Limited Input device flow) или импорт сессионных заголовков. Работа через внутренний API Innertube (`youtubei/v1`). Извлечение прямых аудиопотоков (Opus 251 / AAC 140) с автоматическим разрешением подписи потока.
4. **Яндекс Музыка:** Авторизация по OAuth-токену Яндекс ID. Взаимодействие через REST API (`api.music.yandex.net`): получение лайков, плейлистов, «Моей волны» и прямых ссылок на аудиофайлы (MP3/AAC/FLAC) через эндпоинт `download-info`.
5. **VK Музыка:** Авторизация по OAuth-токену клиента с правами доступа к аудиосекции. Получение аудиозаписей пользователя, рекомендаций, поиска, артистов и прямых HLS/MP3 ссылок.
6. **SoundCloud:** Авторизация по OAuth 2.0 + динамически получаемый `client_id`. Работа через SoundCloud API v2: поиск, лайки, подписки на исполнителей и получение прогрессивных MP3 или HLS-потоков.

### 4.2. Движок сопоставления и дедупликации (`matcher/`)
Модуль решает две задачи: объединение одинаковых треков из разных сервисов в единую запись `tracks` и поиск соответствий артистов при кросс-сервисном лайке.

* **Нормализация строк:**
  * Приведение к нижнему регистру.
  * Удаление служебных суффиксов в скобках и после дефиса: `(feat. ...)`, `(ft. ...)`, `(Remastered ...)`, `(Radio Edit)`, `(Original Mix)`, `[Explicit]`.
  * Удаление спецсимволов и лишних пробелов.
* **Алгоритм матчинга треков (по приоритету):**
  1. **Точный ISRC:** Если у обоих треков присутствует валидный 12-символьный `ISRC` и они совпадают — гарантированное объединение в один `CanonicalTrack`.
  2. **Метаданные и длительность:** Если `ISRC` отсутствует хотя бы у одного источника, треки считаются идентичными при одновременном выполнении трех условий:
     * Расстояние Джаро — Винклера (Jaro-Winkler) для `normalized_title` не ниже `0.92`.
     * Совпадение основного исполнителя (нормализованное имя или транслитерация кириллица/латиница).
     * Разница в длительности `|duration_a - duration_b|` не превышает `3000` мс.
* **Алгоритм матчинга артистов для кросс-сервисного лайка:**
  1. Поиск по имени артиста и его транслитерированному варианту во всех активных провайдерах.
  2. Проверка кандидатов: точное совпадение `normalized_name` (или расстояние Джаро — Винклера не ниже `0.95`) **плюс** подтверждение по каталогу (совпадение хотя бы одного названия трека или альбома в дискографии кандидата с треками исходного артиста).
  3. Если уверенность ниже порога — задача помечается статусом `needs_manual_link`, чтобы пользователь мог выбрать артиста вручную в UI.

### 4.3. Фоновый воркер синхронизации (`sync/`)
* При вызове `artist_toggle_like(artistId, true, true)` в транзакции SQLite обновляется локальный флаг `artists.is_liked = 1`, отправляется немедленный лайк в исходный сервис, а для остальных подключенных аккаунтов создаются записи в таблице `sync_queue`.
* Фоновый воркер `tokio` читает задачи со статусом `pending` пачками с ограничением конкурентности (не более 2 параллельных запросов на один провайдер).
* При получении `HTTP 429 Too Many Requests` воркер считывает заголовок `Retry-After` (или применяет экспоненциальную задержку `2^retry_count` секунд, максимум 5 попыток) и откладывает задачу без блокировки остальных сервисов.

### 4.4. Унифицированный плеер и фоллбэк (`player/`)
* **Двойной конвейер воспроизведения:**
  * Прямые потоки (`StreamPayload::DirectUrl`) декодируются и воспроизводятся нативно в Rust (`symphonia` + `rodio`) с поддержкой буферизации в память и плавного кроссфейда (опционально от 0 до 5 секунд).
  * DRM-потоки (`StreamPayload::WebPlayback` для Spotify и Apple Music) управляются через скрытый контроллер WebView, синхронизированный с единым состоянием `PlayerState` в Rust.
* **Предзагрузка (Pre-buffering):** За 10 секунд до окончания текущего трека плеер заранее запрашивает URL/сессию для следующего трека в очереди, обеспечивая переход без пауз даже при смене стримингового сервиса.
* **Автоматический фоллбэк:** Если при запуске трека выбранный `preferred_provider` возвращает ошибку (региональный блок, удаление трека правообладателем, истечение подписки), плеер автоматически перебирает альтернативные записи из `track_sources` для данного `track_id` (по приоритету качества потока) и запускает первый доступный источник, уведомляя UI через событие `player://state-changed`.

---

## 5. Схема базы данных SQLite

### 5.1. Миграция `crates/radio-core/src/db/migrations/001_init.sql`
```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE accounts (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL UNIQUE, -- 'spotify', 'apple', 'ytmusic', 'yandex', 'vk', 'soundcloud'
    display_name TEXT,
    status TEXT NOT NULL DEFAULT 'active', -- 'active', 'expired', 'disabled'
    last_sync_at INTEGER
);

CREATE TABLE tracks (
    id TEXT PRIMARY KEY,
    isrc TEXT,
    title TEXT NOT NULL,
    normalized_title TEXT NOT NULL,
    artist_names TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    cover_url TEXT,
    is_liked INTEGER NOT NULL DEFAULT 0,
    added_at INTEGER NOT NULL
);

CREATE INDEX idx_tracks_isrc ON tracks(isrc);
CREATE INDEX idx_tracks_norm_title ON tracks(normalized_title);

CREATE TABLE track_sources (
    id TEXT PRIMARY KEY,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    external_id TEXT NOT NULL,
    stream_quality TEXT,
    is_available INTEGER NOT NULL DEFAULT 1,
    UNIQUE(provider, external_id)
);

CREATE INDEX idx_track_sources_track_id ON track_sources(track_id);

CREATE TABLE artists (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    normalized_name TEXT NOT NULL,
    avatar_url TEXT,
    is_liked INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_artists_norm_name ON artists(normalized_name);

CREATE TABLE artist_sources (
    id TEXT PRIMARY KEY,
    artist_id TEXT NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    external_id TEXT NOT NULL,
    is_liked_remote INTEGER NOT NULL DEFAULT 0,
    sync_status TEXT NOT NULL DEFAULT 'synced', -- 'synced', 'pending', 'not_found', 'needs_manual_link'
    UNIQUE(provider, external_id)
);

CREATE TABLE playlists (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT,
    cover_url TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE playlist_items (
    id TEXT PRIMARY KEY,
    playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    preferred_provider TEXT NOT NULL,
    position INTEGER NOT NULL,
    added_at INTEGER NOT NULL
);

CREATE INDEX idx_playlist_items_playlist_pos ON playlist_items(playlist_id, position);

CREATE TABLE sync_queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_type TEXT NOT NULL, -- 'like_artist', 'unlike_artist', 'like_track', 'unlike_track'
    entity_id TEXT NOT NULL,
    target_provider TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending', -- 'pending', 'processing', 'done', 'failed'
    retry_count INTEGER NOT NULL DEFAULT 0,
    next_retry_at INTEGER NOT NULL DEFAULT 0,
    error_message TEXT,
    created_at INTEGER NOT NULL
);

CREATE INDEX idx_sync_queue_status_retry ON sync_queue(status, next_retry_at);
```

### 5.2. Миграция полнотекстового поиска `crates/radio-core/src/db/migrations/002_fts5.sql`
```sql
CREATE VIRTUAL TABLE tracks_fts USING fts5(
    title,
    artist_names,
    content='tracks',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER tracks_ai AFTER INSERT ON tracks BEGIN
    INSERT INTO tracks_fts(rowid, title, artist_names)
    VALUES (new.rowid, new.title, new.artist_names);
END;

CREATE TRIGGER tracks_ad AFTER DELETE ON tracks BEGIN
    INSERT INTO tracks_fts(tracks_fts, rowid, title, artist_names)
    VALUES ('delete', old.rowid, old.title, old.artist_names);
END;

CREATE TRIGGER tracks_au AFTER UPDATE ON tracks BEGIN
    INSERT INTO tracks_fts(tracks_fts, rowid, title, artist_names)
    VALUES ('delete', old.rowid, old.title, old.artist_names);
    INSERT INTO tracks_fts(rowid, title, artist_names)
    VALUES (new.rowid, new.title, new.artist_names);
END;
```

---

## 6. Системная интеграция с ОС

* **Windows (`src-tauri/src/os_media/windows.rs`):** Интеграция с Windows System Media Transport Controls (SMTC) — передача метаданных (название, артист, обложка альбома), обработка аппаратных кнопок Play/Pause/Next/Previous и сворачивание приложения в системный трей без остановки звука.
* **Linux (`src-tauri/src/os_media/linux.rs`):** Реализация интерфейса D-Bus `org.mpris.MediaPlayer2` и `org.mpris.MediaPlayer2.Player` (MPRIS) для интеграции с виджетами GNOME/KDE и глобальными горячими клавишами.
* **Android (`src-tauri/gen/android/`):** Запуск Foreground Service с уведомлением `MediaStyle` и `MediaSessionCompat`, корректная обработка перехвата аудиофокуса (звонки, навигатор) и отключения Bluetooth-наушников (`ACTION_AUDIO_BECOMING_NOISY`).

---

## 7. Дизайн-система и UX-требования

### Визуальный стиль
* **Концепция:** Космический минимализм, темная тема по умолчанию.
* **Палитра:**
  * Фон окна: `#0D0F14`
  * Поверхности панелей и карточек: `#161922` (состояние наведения: `#1E222E`)
  * Разделители и рамки: `#262B38`
  * Основной акцент: `#6366F1` (Indigo)
  * Индикатор активного потока / прогресса: `#38BDF8` (Sky)
  * Текст основной: `#F1F5F9`, второстепенный: `#94A3B8`
* **Типографика:** `Inter` для интерфейса, `JetBrains Mono` для кодов сервисов, битрейта и таймингов.

### Адаптивная компоновка
* **Desktop (ширина экрана от 1024 px):**
  1. **Левая панель (240 px):** Навигация (Главная, Медиатека, Артисты, Подключения) и список гибридных плейлистов.
  2. **Центральная область:** Строка мгновенного поиска, таблица треков с виртуализацией скролла для списков на тысячи позиций.
  3. **Правая контекстная панель (опционально):** Очередь воспроизведения и статусы источников выбранного трека/артиста.
  4. **Нижняя панель плеера (80 px):** Обложка, метаданные, индикатор текущего сервиса-источника, управление воспроизведением, полоса перемотки и регулятор громкости.
* **Mobile (Android, ширина от 360 px):**
  1. **Основной экран:** Контент выбранной вкладки с крупными зонами нажатия (минимум 44x44 px).
  2. **Мини-плеер (60 px):** Закреплен над нижней навигацией, отображает текущий трек, бейдж сервиса и кнопку Play/Pause; свайп вверх раскрывает полноэкранный плеер с управлением источниками.
  3. **Нижняя навигация (56 px):** 4 вкладки — «Поиск», «Медиатека», «Плейлисты», «Сервисы».

### Бейджи сервисов
Напротив каждого трека и артиста отображаются компактные бейджи доступных платформ:
* `YM` — Яндекс Музыка
* `VK` — VK Музыка
* `YT` — YouTube Music
* `SP` — Spotify
* `SC` — SoundCloud
* `AM` — Apple Music

Бейдж активного в данный момент источника подсвечивается акцентным цветом (`#38BDF8`); недоступные источники приглушаются с возможностью ручного переключения источника для конкретного трека.

---

## 8. Поэтапный план реализации

Разработка ведется строго последовательно по 6 этапам с проверкой критериев готовности (`AGENTS.md`, раздел 5) после каждого этапа:

1. **Этап 1 — Инициализация каркаса и БД:** Создание workspace-структуры (`crates/radio-core`, `src-tauri`, `src`), настройка Tailwind CSS и палитры, реализация пула SQLite и прогон миграций `001_init.sql` и `002_fts5.sql`.
2. **Этап 2 — Безопасность, авторизация и провайдеры:** Реализация `SecretStore` (OS Keyring / Android Keystore), трейта `MusicProvider`, экранов подключения аккаунтов и базовых адаптеров для всех 6 сервисов.
3. **Этап 3 — Движок матчинга и агрегированный поиск:** Реализация нормализации метаданных, сравнения по ISRC и Jaro-Winkler, единого поиска (локальный FTS5 + параллельный онлайн-поиск с группировкой дубликатов).
4. **Этап 4 — Гибридные плейлисты и импорт медиатеки:** Реализация CRUD-операций для межсервисных плейлистов, экспорта/импорта JSON и фонового индексирования существующей библиотеки пользователя из подключенных аккаунтов.
5. **Этап 5 — Кросс-сервисный лайк артистов:** Реализация фонового воркера `sync_queue`, автоматического поиска артиста по остальным платформам при нажатии лайка и интерфейса ручной привязки источников.
6. **Этап 6 — Аудиоплеер, фоллбэк и интеграция с ОС:** Реализация единой очереди воспроизведения (`symphonia` + `rodio` и WebView DRM-мост), предзагрузки за 10 секунд, автоматического переключения на резервный источник и интеграции с SMTC, MPRIS и Android Foreground Service.

---

## 9. Планируемые расширения (Этапы 7–8)

### 9.1. Локальная библиотека, кэширование и офлайн-скачивание
* **Единая модель гибридного плейлиста:** любой плейлист объединяет треки из произвольной комбинации источников без разделения на «онлайн» и «офлайн». Целевой сценарий: плейлист из 10 треков может одновременно содержать, например, 2 трека из VK (`vk`), 2 из YouTube Music (`ytmusic`), 2 из Яндекс Музыки (`yandex`), 3 локальных аудиофайла устройства (`local`) и 1 трек с собственного сервера/внешнего URL (`subsonic` / `custom`).
* **Раздел «Локальные файлы» (`provider = "local"`):**
  * Выбор пользовательских директорий на Desktop и разрешённых папок аудио на Android.
  * Фоновый сканер аудиофайлов (`MP3`, `FLAC`, `OGG`, `OPUS`, `M4A`, `WAV`) с извлечением тегов (`title`, `artist`, `album`, `duration`, `ISRC`, встроенной обложки) и записью в `tracks` + `tracks_fts` с типом источника `local`.
  * Дедупликация локальных файлов с онлайн-треками через `matcher`, чтобы у одного `CanonicalTrack` могли быть одновременно и облачные источники, и локальный файл (`StreamPayload::LocalFile { path }`).
* **Кэширование и скачивание для офлайна:**
  * Управляемый LRU-кэш проигранных `DirectUrl`-потоков с задаваемым лимитом размера на диске (мгновенный повтор и экономия трафика).
  * Явное действие «Скачать трек / плейлист офлайн» для не-DRM источников (`DirectUrl`): загрузка аудиофайла в офлайн-хранилище приложения с привязкой к `track_sources` (`local_cache`) и приоритетным выбором локальной копии при отсутствии сети.

### 9.2. Кастомный стриминг-сервис по ссылке (Navidrome / OpenSubsonic)
* Возможность добавить собственный self-hosted сервер по URL (например, **Navidrome**, Airsonic, Gonic, Ampache по протоколу **Subsonic / OpenSubsonic API**).
* Хранение URL сервера и учётных данных / соли токена исключительно в `SecretStore`.
* Интеграция как полноценный провайдер (`ProviderId::Subsonic` / пользовательский слот) с поиском (`search3`), библиотекой (`getStarred2`), лайками (`star`/`unstar`) и прямой выдачей аудиопотока (`stream`) для участия в гибридных плейлистах и фоллбэке.

### 9.3. Синхронизированные тексты песен (Synced Lyrics)
* Автоматический поиск и отображение текстов песен для текущего трека:
  * Чтение встроенных LRC/SYLT-тегов из локальных аудиофайлов и `.lrc`-файлов.
  * Асинхронный запрос к открытым источникам (например, `LRCLIB` по названию, артисту и длительности) и нативным эндпоинтам текстов подключённых сервисов с локальным кэшированием текста.
* Караоке-подсветка активной строки в реальном времени по `positionMs` из `player://state-changed` и перемотка трека по клику на любую строку текста.

### 9.4. Развитие адаптивного UI
* Доработка адаптивности для экранов от `360px` (Android) до ультрашироких мониторов (Desktop):
  * Полноэкранный мобильный плеер (раскрытие из мини-плеера с вкладками «Очередь», «Источники», «Текст песни»).
  * Гибкая настройка боковых панелей на Desktop/планшетах, виртуальный скроллинг больших таблиц треков и горячие клавиши управления плеером.

### Последующие этапы реализации
7. **Этап 7 — Локальная библиотека, кэш/скачивание и Navidrome (OpenSubsonic):** Сканер локальных файлов, `local`/`subsonic` источники в `CanonicalTrack` и гибридных плейлистах, LRU-кэш и офлайн-скачивание.
8. **Этап 8 — Синхронизированные тексты песен и полировка адаптивного UI:** Поддержка `.lrc` / `LRCLIB` с синхронизацией по таймкодам, мобильный полноэкранный плеер и расширенная адаптивность.
