# Клиент мессенджера на Rust — минимальный план

Цель: клиент к существующему серверу `messenger` с настоящим E2EE для личных
чатов. Сначала — лёгкий **CLI** (эталон протокола и тестируемости), затем —
**десктопное приложение GNOME (GTK4 + libadwaita)**. Не «Signal целиком», а
минимальный рабочий клиент, на котором проверяется весь путь. Оба фронта
используют общий UI-агностичный `client-core` (см. §2, §3, §12).

## 0. Границы MVP

Входит:

- регистрация / логин / refresh токенов;
- одно устройство на пользователя;
- личные чаты (1:1), текст;
- E2EE через `libsignal` (X3DH + Double Ratchet);
- приём через WebSocket, история, ack, safety numbers;
- локальная SQLite-база.

Не входит в **MVP** (следующие этапы): группы и sender keys, вложения, звонки,
push, мультиустройство, sealed sender, исчезающие сообщения.

GUI в MVP не входит, но архитектура закладывается сразу: ядро (сеть, крипта,
хранилище) выносится в отдельный крейт без зависимостей от CLI/GTK, чтобы
десктоп-клиент (GNOME/Adwaita, §12) и CLI работали поверх одного кода.

## 1. Ключевые решения

| Вопрос | Решение |
|---|---|
| Интерфейс (MVP) | CLI (`clap`), команда `listen` работает в foreground; GUI — §12 |
| Транспорт | `reqwest` (REST) + `tokio-tungstenite` (WS), только rustls |
| Крипто | официальный `libsignal-protocol` (git, pinned rev) |
| Формат | `content_type = "signal.v1"`, `ciphertext` = base64 конверта |
| Сессии | один namespace на чат: `chat:{chat_id}:user:{peer}` |
| Устройства | одно на пользователя; в libsignal `device_id = 1` |
| Хранилище | SQLite: и история, и store-таблицы libsignal |
| Конфиг | `~/.local/share/messenger-client/` (XDG), права `0600` |
| Разделение | `client-core` (lib, без UI) + тонкие фронты `cli` и `gui` |
| GUI (после MVP) | `gtk4` + `libadwaita` + `relm4`, поставка через Flatpak |
| Секреты на десктопе | Secret Service (`oo7`/keyring), не файл `0600` |

Почему `libsignal`, а не своя криптография: X3DH/Double Ratchet легко
реализовать «почти правильно» и потерять forward secrecy. Используем протокол,
а не изобретаем его.

## 2. Архитектура

```mermaid
graph TD
    core["client-core (lib)<br/>api · ws · crypto · store · session"]
    cli["cli (clap)"] --> core
    gui["gui (GTK4 + libadwaita + relm4)"] --> core
    core --> server["messenger server"]
    core --- sqlite[("SQLite")]
    core --- secrets[("Secret Service")]
```

Ядро не зависит от UI: и `cli`, и `gui` подключают один `client-core`.

## 3. Структура проекта

```
messenger-client/            # cargo workspace
  Cargo.toml
  README.md
  crates/
    client-core/             # UI-агностичное ядро (без clap/gtk)
      src/
        config.rs            # server_url, data dir, токены
        api.rs               # типизированный REST + single-flight refresh
        ws.rs                # подключение, keepalive, реконнект, разбор кадров
        crypto/
          mod.rs             # encrypt/decrypt, safety numbers
          stores.rs          # trait'ы хранилищ libsignal
        store/
          mod.rs             # схема, миграции, CRUD
        session.rs           # send/receive/history поверх api+ws+crypto
    cli/                     # MVP-фронт
      src/main.rs            # clap
      src/commands/*.rs      # auth/chats/messages/listen/verify
    gui/                     # этап после MVP (GNOME)
      src/main.rs            # AdwApplication
      src/window.rs          # AdwApplicationWindow + NavigationSplitView
      src/bridge.rs          # мост tokio <-> GLib MainContext
  data/…                     # локальная БД/ключи (не в git)
```

## 4. Зависимости

```toml
# crates/client-core/Cargo.toml
[package]
name = "messenger-client-core"
version = "0.1.0"
edition = "2024"

[dependencies]
tokio = { version = "1", features = ["full"] }
reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }
tokio-tungstenite = { version = "0.24", features = ["rustls-tls-native-roots"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
anyhow = "1"
uuid = { version = "1", features = ["v4"] }
base64 = "0.22"
sqlx = { version = "0.8", default-features = false, features = ["runtime-tokio-rustls", "sqlite", "macros"] }
tracing = "0.1"
futures-util = "0.3"
rand = "0.8"
libsignal-protocol = { git = "https://github.com/signalapp/libsignal", rev = "<PIN>" }
```

CLI-крейт (clap и инициализация логов — только во фронте, не в ядре):

```toml
# crates/cli/Cargo.toml
[dependencies]
messenger-client-core = { path = "../client-core" }
clap = { version = "4", features = ["derive"] }
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
```

Сборка `libsignal` требует `protoc`, `cmake`, `clang`:

```sh
sudo apt install protobuf-compiler cmake clang libclang-dev
```

Ревизию пинить: API нестабилен. Лицензия — AGPL-3.0, как и у сервера.

GUI-крейт (только этап после MVP; в `client-core` GTK-зависимостей нет):

```toml
# crates/gui/Cargo.toml
[dependencies]
messenger-client-core = { path = "../client-core" }
gtk4 = { version = "0.9", features = ["v4_14"] }
libadwaita = { version = "0.7", features = ["v1_5"] }
relm4 = "0.9"
glib = "0.20"
gio = "0.20"
oo7 = "0.4"                 # Secret Service (GNOME Keyring)
tokio = { version = "1", features = ["rt-multi-thread", "sync", "time"] }
```

> Версии gtk-rs/libadwaita/relm4 идут своим релиз-поездом и привязаны к версиям
> GTK/libadwaita — сверяйте актуальные на crates.io.

## 5. Локальная схема SQLite

```sql
CREATE TABLE config (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE tokens (
    kind       TEXT PRIMARY KEY,   -- access | refresh
    value      TEXT NOT NULL,
    expires_at INTEGER
);
CREATE TABLE identity (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    identity_key    BLOB NOT NULL,
    registration_id INTEGER NOT NULL
);
CREATE TABLE prekeys (
    key_id INTEGER PRIMARY KEY,
    record BLOB NOT NULL           -- serialized libsignal record
);
CREATE TABLE signed_prekeys (
    key_id INTEGER PRIMARY KEY,
    record BLOB NOT NULL
);
CREATE TABLE kyber_prekeys (
    key_id INTEGER PRIMARY KEY,
    record BLOB NOT NULL
);
CREATE TABLE sessions (
    address TEXT PRIMARY KEY,      -- "chat:7:user:2"
    record  BLOB NOT NULL
);
CREATE TABLE sender_keys (
    address TEXT PRIMARY KEY,
    record  BLOB NOT NULL
);
CREATE TABLE chats (
    id           INTEGER PRIMARY KEY,
    peer_user_id INTEGER NOT NULL,
    title        TEXT NOT NULL DEFAULT ''
);
CREATE TABLE messages (
    id         INTEGER PRIMARY KEY, -- server message id
    chat_id    INTEGER NOT NULL,
    sender_id  INTEGER NOT NULL,
    plaintext  TEXT,
    created_at INTEGER NOT NULL,
    status     TEXT NOT NULL         -- pending | received | acked
);
CREATE TABLE contacts (
    user_id       INTEGER PRIMARY KEY,
    identity_key  BLOB NOT NULL,
    safety_number TEXT
);
```

Traits libsignal (`IdentityKeyStore`, `PreKeyStore`, `SignedPreKeyStore`,
`KyberPreKeyStore`, `SessionStore`, `SenderKeyStore`) реализуются поверх этих
таблиц. Для 1:1 sender keys можно оставить заглушками.

## 6. Потоки

### 6.1 Первый запуск

```sh
messenger-client init --server http://127.0.0.1:30300
messenger-client register alice
```

1. Сохранить `server_url` и сгенерировать `device_id` (UUID).
2. `POST /v1/auth/register` → access/refresh, сохранить.
3. Сгенерировать identity key, registration_id, signed prekey, 100 one-time prekeys.
4. `PUT /v1/e2ee/keys`.

### 6.2 Отправка

1. `GET /v1/users/search?q=bob` → `bob_id`.
2. `POST /v1/chats` `{"kind":"direct","member_ids":[bob_id]}` → `chat_id`.
3. `GET /v1/e2ee/devices/{bob_id}` → `device_id`, registration_id, signed prekey.
4. `GET /v1/e2ee/bundle/{bob_id}?device_id=...` → bundle + one-time prekey.
5. Создать сессию под адресом `chat:{chat_id}:user:{bob_id}`.
6. Зашифровать: `SignalMessage`/`PreKeySignalMessage` → base64.
7. `POST /v1/chats/{chat_id}/messages` с `content_type: "signal.v1"`.

> Важно: сервер отдаёт `/v1/e2ee/devices/{id}` и `/v1/e2ee/bundle/{id}` только
> для себя или для пользователя, с которым у вас уже есть **общий чат**.
> Поэтому шаг 2 (создание чата) должен идти раньше шагов 3–4; иначе будет `403`.
>
> `sender_key_id` для 1:1 можно не отправлять (или `null`), но **пустая строка
> недопустима** — сервер ответит `400`.
> E2EE-эндпоинты под rate-limit (`RATE_LIMIT_E2EE_PER_MIN`,
> `RATE_LIMIT_BUNDLE_PER_HOUR`) — обрабатывайте `429` с backoff.

### 6.3 Приём

1. `POST /v1/ws/ticket` → одноразовый тикет; подключиться к
   `GET /v1/ws?ticket=...` (или передать `Authorization` header). Кадры
   `message.new`.
2. Проверить `content_type == "signal.v1"`, иначе отклонить.
3. base64 → decrypt по адресу `chat:{chat_id}:user:{sender_id}`.
4. Сохранить plaintext, затем `POST /v1/messages/{id}/ack`.
5. При старте — `GET /v1/e2ee/pending?limit=...` для пропущенного.

Сервер накладывает ограничения на соединение (см. `docs/api.md`):

- держите **одно** соединение на пользователя (`WS_MAX_CONNECTIONS_PER_USER`);
- шлите `{"type":"ping"}` чаще, чем `WS_IDLE_TIMEOUT_SECONDS` (120 с), иначе
  сервер закроет сокет; при разрыве — reconnect с backoff и добор через
  `/v1/e2ee/pending`;
- исходящая очередь ограничена: медленный читатель отключается, а не копит
  память;
- входящие кадры ограничены по частоте (`RATE_LIMIT_WS_FRAMES_PER_MIN`).

### 6.4 Safety number

Считать из identity keys (libsignal `Fingerprint`), печатать 60 цифр.
Серверу не доверяем: сравнение происходит вне сервера. Identity key
собеседника доступен через `/devices`/`/bundle` только после появления общего
чата (см. 6.2).

### 6.5 Обновление токенов (важно)

Сервер детектирует **повторное использование** refresh-токена: если предъявить
токен, который уже был ротирован, вся сессия отзывается и все запросы
начинают отвечать `401`. Поэтому:

- обновляйте токен **single-flight** (одна задача на процесс; остальные ждут);
- сразу сохраняйте новый `refresh_token` на диск **до** его использования;
- никогда не повторяйте запрос со старым refresh-токеном;
- `401` на `/v1/auth/refresh` = сессия мертва → `login` заново.

Access token обновляется на `401` автоматически (кроме самого
`/v1/auth/refresh`).

## 7. Что нужно от сервера

Уже есть: auth, chats, messages, `PUT /v1/e2ee/keys`, `/devices`, `/bundle`,
`/pending`, `/ack`, WS, загрузка/скачивание файлов (вложения — вне MVP).

Уточнения по доступу (сервер ужесточён):

- `/devices` и `/bundle` — только себе или пользователю с общим чатом;
- E2EE-эндпоинты под rate-limit (`429`);
- `sender_key_id`, если задан, не может быть пустым.

Пробелы для полноценного Signal-подобного клиента:

| Пробел | MVP | Позже |
|---|---|---|
| `sender_device_id` в сообщении | один device на user | добавить поле, заполнять из сессии |
| Kyber prekey / PQXDH | классический X3DH | миграция + поля bundle |
| Один ciphertext на сообщение | сервер поддерживает per-device `envelopes` (см. `docs/api.md#messages`) | клиент фан-аутит по `/v1/e2ee/devices` |
| Счётчик one-time prekeys | клиент считает сам | endpoint «мало prekeys» |
| Push | нет, только `listen` | FCM/APNs без контента |

## 8. Этапы

| Этап | Содержание | Приёмка | Дни |
|---|---|---|---|
| C0 | каркас, config, auth, `api.rs`, CLI, `ws listen`, **без шифрования** | два клиента обмениваются текстом через локальный сервер | 3–5 |
| C1 | libsignal: stores, ключи, bundle, X3DH, encrypt/decrypt 1:1 | A→B и B→A реально зашифрованы; на сервере только base64 | 7–10 |
| C2 | single-flight refresh на 401, keepalive `ping`, реконнект, pending+ack, дедуп, safety numbers, история | перезапуск не теряет сессию и сообщения | 3–5 |
| C3 | вложения, группы, мультиустройство | — | отдельно |
| D0 (post-MVP) | GUI GNOME (relm4 + libadwaita): окно, список чатов, лента, send/receive через `core` | два клиента общаются из GUI; собирается Flatpak | 10–20 |

C0 — только каркас, **не безопасен**; не выдавать за E2EE.

## 9. Тесты

| Уровень | Что |
|---|---|
| Unit | store round-trip, сериализация ключей |
| Crypto | два in-memory хранилища: A шифрует → B расшифровывает |
| Integration | сервер на temp SQLite + два клиента: чат, сообщение, ack |
| Reconnect | оборвать WS, отправить, получить через `/pending` |
| Keepalive | без `ping` дольше idle-timeout сервер рвёт WS; клиент переподключается |
| Refresh | два параллельных запроса → single-flight, сессия НЕ отзывается |
| Contract | DTO сверять с `docs/api.md` сервера |
| GUI smoke | headless (Xvfb): окно поднимается, core-операции вызываются |

## 10. Риски

1. Нестабильный API `libsignal` — пин ревизии, изоляция в `crypto/`, спайк в первый день C1.
2. PQXDH: сервер не хранит Kyber prekey; проверить, нужен ли он для X3DH.
3. Мультиустройство: сервер уже поддерживает per-device конверты
   (`envelopes` в `POST /v1/chats/{id}/messages`, отдельные очереди `/pending`
   и ack на устройство). Клиенту нужно: держать сессию/ключи на каждое
   устройство, забирать `/v1/e2ee/devices/{id}` и шифровать отдельный конверт
   на каждое устройство получателя (и на свои другие устройства для sync).
   Пока фан-аут не реализован, можно стартовать с одного устройства.
4. Локальные ключи: в MVP хотя бы `0600`; SQLCipher/keyring — следующий шаг.
5. Метаданные: на обычном chat-API сервер видит отправителя, время, размер;
   для sealed sender серверная часть реализована (`docs/api.md#sealed-sender`),
   но клиент должен сам: запечатать конверт на identity key устройства-получателя,
   проверять цепочку sender-certificate по пинну `root_public_key` и раздавать
   `unidentified access key` (производный от profile key) по зашифрованному каналу.
6. Клиент может случайно отправить plaintext — сервер это не проверит; проверять на клиенте `signal.v1`.
7. Reuse-детекция refresh: неаккуратный **параллельный** refresh отзовёт всю
   сессию — single-flight обязателен (6.5).
8. WS: idle-timeout и лимиты соединений/очереди — нужен keepalive `ping`, один
   listener и корректный reconnect, иначе пропуски и «тихие» отключения.
9. Общий чат обязателен до `/devices`/`/bundle`: нельзя получить ключи
   собеседника до создания чата (учесть в UX/порядке шагов).
10. Async-мост GTK↔tokio: главный цикл GTK ≠ tokio; отдельный runtime +
    `glib::spawn_future_local`/`async-channel` (или `relm4::Command`), без
    блокировки main loop.
11. Секреты на десктопе: файл `0600` недостаточен — Secret Service (`oo7`),
    разблокировка/локировка сеанса.
12. Упаковка GUI: Flatpak (`org.gnome.Sdk` + rust-stable extension) нужен для
    предсказуемых версий GTK4/libadwaita; без него сборки «плывут».

## 11. Как начать новый проект

```sh
cargo new --lib crates/client-core
cargo new --bin crates/cli
cargo new --bin crates/gui      # этап после MVP
# корневой Cargo.toml: [workspace] members = ["crates/*"], resolver = "2"
```

Варианты переиспользования DTO сервера:

- **A (быстро):** скопировать `crates/api` и `crates/domain` сервера в
  `messenger-client/crates/`, заменить `version.workspace = true` на обычную
  версию и подключить как path-зависимости.
- **B (минимум файлов):** описать только используемые DTO в клиенте; риск
  рассинхронизации с сервером.
- **C:** git submodule на репозиторий сервера.

Для одиночного проекта проще A.

Команды MVP:

```sh
cargo run -p cli -- init --server http://127.0.0.1:30300
cargo run -p cli -- register alice
cargo run -p cli -- login alice
cargo run -p cli -- new bob
cargo run -p cli -- chats
cargo run -p cli -- send 1 "привет"
cargo run -p cli -- listen
cargo run -p cli -- history 1
cargo run -p cli -- verify bob
```

## 12. Десктоп-клиент GNOME (GTK4 + libadwaita)

MVP — это CLI; десктопное приложение — следующий этап **поверх того же
`client-core`**. UI не должен дёргать сеть/крипту напрямую: он вызывает API
ядра и рисует состояние. Так CLI остаётся эталоном протокола и интеграционных
тестов, а GUI — тонким фронтом.

### 12.1 Стек

| Вариант | Adwaita-вид | Сложность | Когда брать |
|---|---|---|---|
| `gtk4` + `libadwaita` (gtk-rs) | 100% | средне-высокая | нужен полный контроль |
| **`relm4`** + libadwaita | 100% | **средняя** | рекомендуемый вариант |
| Tauri + веб под Adwaita | похоже, не нативно | ниже (если знаешь web) | нативный вид не нужен |
| `iced` / `slint` / `egui` | своя стилистика | средне | Adwaita не обязателен |

Рекомендация: **gtk4 + libadwaita + relm4**. Живой референс, что путь пройден
для мессенджера: **Fractal** (GNOME-клиент Matrix) — Rust + GTK4 + libadwaita.

### 12.2 Async-мост (главная сложность)

Главный цикл GTK — не tokio. Держите `tokio::runtime` отдельно и перекладывайте
результаты в UI-поток:

- `relm4::Command` и/или `async-channel` для «core → UI»;
- `glib::spawn_future_local` для UI-задач;
- ядро не блокирует main loop: запросы уходят в runtime, ответы приходят
  сообщениями.

### 12.3 Секреты

- токены и ключи — в **Secret Service** (GNOME Keyring) через `oo7`, не в файле;
- локальная БД — каталог `0700`, опционально SQLCipher;
- блокировка при suspend/локировке сеанса — позже.

### 12.4 UI (минимальный набор)

- `AdwApplicationWindow` + `AdwNavigationSplitView`: слева список чатов,
  справа лента;
- `ListView` + `gio::ListStore` для виртуализированной истории;
- `AdwToastOverlay` для ошибок и подтверждений;
- `gio::Notification` на `message.new`, когда окно не в фокусе;
- тёмная тема и символические иконки — «из коробки».

### 12.5 Упаковка и dev-цикл

- Flatpak (`org.gnome.Sdk` + `org.freedesktop.Sdk.Extension.rust-stable`) —
  фиксирует версии GTK4/libadwaita и упрощает поставку;
- удобнее всего собирать в **GNOME Builder** (тот же SDK);
- для CI — headless-прогон под Xvfb (окно поднимается, core-операции дергаются).

### 12.6 Оценка трудозатрат (один опытный разработчик)

- окно + список чатов + лента + отправка/приём (без E2EE): ~2–3 недели;
- + E2EE и keyring: +2–4 недели (самый риск);
- + полировка HIG, уведомления, вложения, Flatpak: +2–4 недели.

### 12.7 Что переиспользуется

`client-core` целиком: `api`, `ws`, `crypto`, `store`, `session`. GUI добавляет
только `bridge` (async) и виджеты. Никакой логики протокола в UI.

## 13. Чеклист MVP

- [ ] `init` / `register` / `login` / `me`
- [ ] генерация и загрузка prekeys
- [ ] direct-чат, получение `chat_id`
- [ ] получение bundle собеседника
- [ ] X3DH-сессия и шифрование сообщения
- [ ] приём по WS и расшифровка
- [ ] `pending` + `ack` при старте
- [ ] keepalive `ping` и reconnect WS
- [ ] single-flight refresh (без срабатывания reuse-детекции)
- [ ] история с расшифровкой
- [ ] safety number
- [ ] авто-refresh токена и реконнект WS
- [ ] integration-тест «два клиента, два сообщения»

### GUI (после MVP)

- [ ] workspace: `client-core` + `cli`
- [ ] `gui`-крейт на `relm4` + libadwaita
- [ ] async-мост tokio ↔ GLib (без блокировки main loop)
- [ ] Secret Service для токенов/ключей (`oo7`)
- [ ] список чатов + лента + отправка/приём через core
- [ ] уведомления на `message.new`
- [ ] Flatpak-манифест и сборка
