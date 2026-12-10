# Консольный клиент мессенджера на Rust — план

Цель: консольный клиент (`cli`) к существующему серверу `messenger`, который
можно **запускать и тестировать локально**: регистрация/логин, личные чаты 1:1,
приём по WebSocket, история, ack и настоящий E2EE (`libsignal`). MVP — именно
CLI. GUI (GNOME) в этот план не входит; при желании он делается позже тонким
фронтом поверх того же `client-core` (см. §13).

Сервер — «opaque relay»: приватных ключей не хранит и ничего не расшифровывает.
Два важных следствия, которые определяют всю клиентскую логику:

1. Сервер **не хранит общий ciphertext** сообщения — только per-device конверты
   (`envelopes`). Отправка обязана содержать непустой массив `envelopes`.
2. История сообщений (`GET /messages`) и `pending` отдают только то, для чего
   есть конверт **вашего устройства**. Поэтому свои отправленные сообщения
   удобно хранить локально (оптимистично), а не ждать их из серверной истории.

> Самодостаточность: точные DTO ответов, формат ошибок и WS-кадры — в
> **Приложение A**. **Референсный клиент C1 реализован на настоящем `libsignal`**
> (крейт `libsignal-protocol-syft`, код Signal Messenger: PQXDH + Double
> Ratchet) — см. **Приложение B**. Для сборки нужен только `protoc`.

## 0. Границы MVP

Входит:

- профили — несколько независимых клиентов на одной машине (для теста A↔B);
- регистрация / логин / refresh; одно устройство на профиль;
- личные чаты 1:1, текст;
- отправка per-device конвертов, приём по WebSocket, `pending` + `ack`;
- локальная SQLite на профиль (история + store'ы libsignal), safety numbers;
- E2EE через `libsignal` — этап C1. **До него** есть режим C0 без шифрования,
  чтобы клиент запускался и общался сразу.

Не входит в MVP: группы и sender keys, вложения, звонки, push, мультиустройство,
sealed sender, GUI.

> C0 **не безопасен**: он шлёт base64 плейнтекста с `content_type="text"` и нужен
> только для проверки маршрутизации/транспорта. Не выдавать за E2EE.

## 1. Ключевые решения

| Вопрос | Решение |
|---|---|
| Интерфейс | CLI на `clap`: сабкоманды + интерактивный режим `chat <id>` и `listen` |
| Профили | глобальный флаг `--profile NAME`; у каждого профиля свой каталог данных |
| Транспорт | `reqwest` (REST) + `tokio-tungstenite` (WS), только rustls |
| Крипто | E2EE: **настоящий `libsignal`** (`libsignal-protocol-syft`, crates.io) — PQXDH + Double Ratchet |
| Формат | `ciphertext` — base64 сырого libsignal-сообщения (PreKey/Signal); `content_type="signal.v1"` |
| Отправка | массив `envelopes` на каждое устройство получателя (см. §7.4) |
| Устройства | одно на профиль; `device_id` = стабильный UUID, `device_name` = `cli` |
| Хранилище | SQLite, один файл на профиль (история + libsignal store'ы) |
| Секреты | каталог `0700`, БД/ключи `0600`; Keyring/SQLCipher — позже |
| Токены | single-flight refresh (сервер отзывает сессию при races/reuse) |
| Разделение | `client-core` (lib, без UI) + тонкий `cli` |
| GUI | позже, поверх `client-core`; вне этого плана |

Почему не своя криптография: X3DH/Double Ratchet легко реализовать «почти
правильно» и потерять forward secrecy. Берём оригинальный Signal Protocol:
`libsignal` (vendored Signal Messenger, PQXDH + Double Ratchet).

## 2. Архитектура

```mermaid
flowchart TD
    cli["cli (clap + REPL)"] --> core["client-core<br/>api · ws · crypto · store · session"]
    core --> server["messenger server"]
    core --> db[("SQLite (per profile)")]
    gui["gui (later, optional)"] -.-> core
```

`client-core` не зависит от UI: сеть, крипта и хранилище живут здесь, `cli`
только парсит команды и печатает результат.

## 3. Структура проекта

```
messenger-client/                 # отдельный репозиторий (cargo workspace)
  Cargo.toml
  crates/
    client-core/                  # UI-агностичное ядро
      src/
        config.rs                 # server_url, device, пути, токены
        api.rs                    # типизированный REST + single-flight refresh
        ws.rs                     # ticket, connect, keepalive, reconnect, разбор кадров
        crypto/
          mod.rs                  # encrypt/decrypt, safety numbers (C1; C0 — заглушка)
          stores.rs               # trait'ы хранилищ libsignal
        store/
          mod.rs                  # схема, миграции, CRUD
        session.rs                # send/receive/history поверх api+ws+crypto+store
    cli/
      src/main.rs
      src/cli.rs                  # clap-структуры, глобальные флаги
      src/commands/*.rs           # auth, keys, chats, send, listen, history, verify
      src/repl.rs                 # интерактивный ввод (tokio stdin; rustyline — опц.)
  data/                           # локальные БД по профилям (не в git)
```

## 4. Зависимости

Ядро. `libsignal` спрятан за feature, чтобы C0 собирался без protoc/cmake:

```toml
# crates/client-core/Cargo.toml
[package]
name = "messenger-client-core"
version = "0.1.0"
edition = "2024"

[features]
default = []
e2ee = ["dep:libsignal-protocol"]

[dependencies]
tokio = { version = "1", features = ["full"] }
reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }
tokio-tungstenite = { version = "0.24", features = ["rustls-tls-native-roots"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
anyhow = "1"
thiserror = "2"
uuid = { version = "1", features = ["v4"] }
base64 = "0.22"
sqlx = { version = "0.8", default-features = false, features = ["runtime-tokio-rustls", "sqlite", "macros"] }
tracing = "0.1"
futures-util = "0.3"
rand = "0.8"
libsignal-protocol = { git = "https://github.com/signalapp/libsignal", rev = "<PIN>", optional = true }
```

CLI-фронт (только оболочка: парсинг, ввод/вывод, логи):

```toml
# crates/cli/Cargo.toml
[dependencies]
messenger-client-core = { path = "../client-core", features = ["e2ee"] } # без e2ee — для C0
clap = { version = "4", features = ["derive", "env"] }
tokio = { version = "1", features = ["rt-multi-thread", "macros", "io-std", "io-util", "signal"] }
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
anyhow = "1"
rpassword = "7"          # ввод пароля без эха
directories = "5"        # XDG-пути (XDG_DATA_HOME)
# необязательно:
# rustyline = "14"       # редактирование строки и история для REPL
# owo-colors = "4"       # цветной вывод
```

Сборка `libsignal` (только при `--features e2ee`) требует:

```sh
sudo apt install protobuf-compiler cmake clang libclang-dev
```

Ревизию пинить — API нестабилен. Лицензия `libsignal` — AGPL-3.0, как у сервера.

> **Референсный клиент (C1) реализован** в **отдельном репозитории**
> `messenger-client` (workspace: `client-core` + `cli`). E2EE — на
> **`libsignal`** (`libsignal-protocol-syft`, PQXDH + Double Ratchet); stores —
> JSON-файлы `signal_*.json` (`0600`). HTTP — `hyper`/`hyper-util` (пока только
> `http://`), история — JSONL. Сборка крипты требует `protoc` (см. §4).
> Сквозной тест (два профиля, реальное шифрование, ratchet, оба направления):
> `SERVER_DIR=<сервер> bash scripts/smoke.sh` в репозитории клиента.

## 5. Локальная схема SQLite

Один файл на профиль: `${XDG_DATA_HOME:-~/.local/share}/messenger-client/<profile>/state.db`.

```sql
CREATE TABLE config (            -- server_url, device_id, device_name, user_id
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
    record BLOB NOT NULL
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
    address TEXT PRIMARY KEY,      -- "chat:{chat_id}:user:{peer_id}:device:{device_id}"
    record  BLOB NOT NULL
);
CREATE TABLE sender_keys (
    address TEXT PRIMARY KEY,
    record  BLOB NOT NULL
);
CREATE TABLE chats (
    id           INTEGER PRIMARY KEY,
    peer_user_id INTEGER NOT NULL,
    peer_device  TEXT,
    title        TEXT NOT NULL DEFAULT ''
);
CREATE TABLE messages (
    id         INTEGER PRIMARY KEY, -- server message id (0 для неотправленных)
    chat_id    INTEGER NOT NULL,
    sender_id  INTEGER NOT NULL,
    client_id  TEXT,
    plaintext  TEXT,
    created_at INTEGER NOT NULL,
    status     TEXT NOT NULL         -- local | pending | received | acked
);
CREATE TABLE contacts (
    user_id       INTEGER PRIMARY KEY,
    identity_key  BLOB NOT NULL,
    safety_number TEXT
);
```

Traits libsignal (`IdentityKeyStore`, `PreKeyStore`, `SignedPreKeyStore`,
`KyberPreKeyStore`, `SessionStore`, `SenderKeyStore`) реализуются поверх этих
таблиц. Для 1:1 `SenderKeyStore` можно оставить заглушкой.

## 6. CLI: команды и UX

Глобальные флаги (до сабкоманды): `--profile <name>` (по умолчанию `default`),
`--server <url>` (переопределяет сохранённый), `--data-dir <path>`,
`-v/--verbose`. Логи — в **stderr**, чтобы не мешать выводу сообщений в stdout.

| Команда | Назначение |
|---|---|
| `init --server <url>` | создать профиль, сохранить `server_url`, сгенерировать `device_id` |
| `register <user> [--password <pw>]` | регистрация (пароль спрашивается, если не задан) |
| `login <user> [--password <pw>]` | логин |
| `logout` | отозвать текущую сессию |
| `me` | `GET /v1/users/me` |
| `keys publish` | сгенерировать/догрузить ключи (`PUT /v1/e2ee/keys`) |
| `keys status` | `GET /v1/e2ee/prekeys/count` |
| `new <username>` | найти пользователя и создать direct-чат (`POST /v1/chats`) |
| `chats` | список чатов |
| `history <chat_id> [--limit N]` | локальная расшифрованная история (с бэкфиллом при C1) |
| `send <chat_id> <text...>` | одно сообщение |
| `chat <chat_id>` | интерактивный режим: отправка + приём в одном окне |
| `listen [--chat <id>]` | приём в foreground (все чаты или один) |
| `verify <username>` | safety number собеседника |
| `pending` | диагностика: разобрать и показать `/v1/e2ee/pending` |

Пример интерактивного режима `chat <id>` (REPL):

```
> привет
[me] привет
[bob] здорово
> /verify
safety number: 12345 67890 ...
> /quit
```

Слэш-команды минимум: `/quit`, `/history`, `/verify`, `/clear`. Для C0 REPL
читает строки из `tokio::io::stdin`; приём идёт отдельной WS-задачей и печатает в
stdout. `rustyline` (история/редактирование) — опциональное улучшение, но он
блокирующий, его надо уводить в `spawn_blocking`/отдельный поток и общаться
через канал.

## 7. Потоки

### 7.1 Первый запуск

```sh
cargo run -p cli -- init --server http://127.0.0.1:30300
cargo run -p cli -- register alice
```

1. Сохранить `server_url`, сгенерировать и сохранить стабильный `device_id`
   (UUID) — он передаётся в `device_id` при register/login и позже используется
   для `envelopes`/`bundle`.
2. `POST /v1/auth/register` (или `/login`) с `device_id`/`device_name` →
   `access_token`, `refresh_token`, `expires_in`, `user`.
3. Сохранить токены и `user.id`.

### 7.2 Публикация ключей

`PUT /v1/e2ee/keys` (тело `KeyUploadRequest`):

```json
{
  "identity_key": "<base64>",
  "registration_id": 12345,
  "signed_prekey_id": 1,
  "signed_prekey": "<base64>",
  "signed_prekey_signature": "<base64>",
  "one_time_prekeys": [{ "id": 1, "public_key": "<base64>" }]
}
```

Ограничения формы (сервер валидирует): identity key 32/33 байта, prekey 32,
подпись 64. Догружайте one-time prekeys по мере расхода — следите за
`GET /v1/e2ee/prekeys/count`.

### 7.3 Найти собеседника и создать чат

1. `GET /v1/users/search?q=bob` → `bob_id` (скрытые по privacy пользователи не
   находятся).
2. `POST /v1/chats` `{"kind":"direct","member_ids":[bob_id]}` → `chat_id`.
3. **Только после этого** доступны ключи собеседника (`/devices`, `/bundle`),
   иначе `403` — эндпоинты требуют общий чат.

### 7.4 Отправка (per-device конверты)

Ключевой момент: сервер не хранит общий ciphertext, поэтому шлём `envelopes`
на каждое устройство получателя.

1. `GET /v1/e2ee/devices/{bob_id}` → список устройств с `device_id` и ключами.
2. На каждое устройство: `GET /v1/e2ee/bundle/{bob_id}?device_id=<peer_device>`
   → bundle (identity/signed prekey) + возможно один one-time prekey.
3. Зашифровать под каждое устройство (референс: Olm/`vodozemac`; альтернатива: `libsignal`),
   получить `ciphertext` на устройство.
4. `POST /v1/chats/{chat_id}/messages`:

```json
{
  "messages": [
    {
      "client_id": "<uuid>",
      "content_type": "signal.v1",
      "envelopes": [
        { "recipient_user_id": 2, "device_id": "bob-device", "ciphertext": "<base64>" }
      ]
    }
  ]
}
```

Ограничения (сервер): `envelopes` непустой; `content_type` — `1..=32` символов
из `[a-zA-Z0-9._-]`; `client_id` — `1..=128`; `sender_key_id`, если задан, **не
пустой** (для 1:1 лучше не задавать вовсе). `client_id` — ключ идемпотентности:
повтор POST с тем же `client_id` не плодит сообщения (удобно при ретраях).

> Своё устройство в `envelopes` можно не включать: локально вы всё равно
> сохраняете plaintext при отправке (оптимистично), а `GET /messages` отдаёт
> только конверты **вашего** устройства. Self-sync конверт нужен лишь для
> серверной истории/мультиустройства — это отдельный шаг, не для MVP.

Ответ — `{ "messages": [MessageDto...] }`, где `MessageDto.ciphertext` — конверт
именно вашего устройства.

### 7.5 Приём

1. `POST /v1/ws/ticket` → одноразовый тикет; подключиться к
   `GET /v1/ws?ticket=...` (или передать `Authorization`).
2. При старте `listen`/`chat`: `GET /v1/e2ee/pending?limit=...` — добрать
   пропущенное, расшифровать, сохранить, `POST /v1/messages/{id}/ack`.
3. Живые кадры: `{"type":"message.new","message":{...}}` (и `comment.new` — в
   MVP каналы не нужны). `message.ciphertext` адресован вашему устройству.
4. После расшифровки и сохранения — `POST /v1/messages/{id}/ack`.
5. Держите `{"type":"ping"}` чаще `WS_IDLE_TIMEOUT_SECONDS` (120 с); иначе сервер
   закроет сокет. При разрыве — reconnect с backoff и добор через `/pending`.

Ограничения WS (сервер): одно соединение на пользователя в идеале (лимит
`WS_MAX_CONNECTIONS_PER_USER`), входящая очередь ограничена (медленный читатель
отключается), есть лимит частоты кадров (`RATE_LIMIT_WS_FRAMES_PER_MIN`).
Неизвестный `type` во входящем кадре → сервер отвечает
`{"type":"error","code","message"}`.

### 7.6 Safety number

В референсе `verify` печатает SHA-256 фингерпринт опубликованного identity key
(сравнение — вне сервера); Signal-style safety number (`libsignal Fingerprint`) —
при переходе на libsignal. Identity key собеседника доступен
только после общего чата (см. 7.3).

### 7.7 Токены (важно)

Сервер детектирует **повторное использование** refresh-токена: предъявление
уже ротированного токена отзывает всю сессию (все запросы → `401`). Поэтому:

- refresh только **single-flight** (одна задача на процесс, остальные ждут);
- новый `refresh_token` сохранять на диск **до** использования;
- никогда не повторять запрос со старым refresh-токеном;
- `401` на `/v1/auth/refresh` = сессия мертва → `login` заново.

Access token обновляется на `401` автоматически (кроме самого `/refresh`).

## 8. Что нужно от сервера

Уже есть (актуальные пути):

| Назначение | Метод / путь |
|---|---|
| health / capabilities | `GET /health`, `GET /.well-known/messenger` |
| auth | `POST /v1/auth/{register,login,refresh,logout}` |
| профиль | `GET /v1/users/me` |
| поиск | `GET /v1/users/search?q=&limit=` |
| чаты | `GET/POST /v1/chats` |
| сообщения | `GET/POST /v1/chats/{id}/messages` |
| ack | `POST /v1/messages/{id}/ack` |
| ключи | `PUT /v1/e2ee/keys` |
| устройства | `GET /v1/e2ee/devices/{user_id}` |
| bundle | `GET /v1/e2ee/bundle/{user_id}?device_id=` |
| prekeys | `GET /v1/e2ee/prekeys/count` |
| pending | `GET /v1/e2ee/pending?limit=` |
| realtime | `POST /v1/ws/ticket`, `GET /v1/ws?ticket=` |

Ограничения, которые влияют на клиент:

- `/devices` и `/bundle` — только себе или пользователю с общим чатом (`403`
  иначе) → создавайте чат раньше запроса ключей;
- E2EE-эндпоинты под rate-limit (`RATE_LIMIT_E2EE_PER_MIN`,
  `RATE_LIMIT_BUNDLE_PER_HOUR` = 30/час на пару) → обрабатывайте `429` с backoff
  и не «выкачивайте» bundle в цикле;
- auth ограничен по IP **и** по аккаунту
  (`RATE_LIMIT_AUTH_PER_5MIN`, `RATE_LIMIT_AUTH_ACCOUNT_PER_5MIN`) → не спамьте
  register/login в тестах;
- `messages` теперь per-device: общий ciphertext не хранится, `sender_key_id`
  пустой строкой недопустим.

Пробелы для «полного Signal», которые в MVP не закрываем:

| Пробел | MVP | Позже |
|---|---|---|
| мультиустройство | одно устройство | фан-аут конвертов на все устройства + self-sync |
| PQXDH / Kyber prekey | классический X3DH | поля bundle + миграция |
| история с сервера для отправителя | локальная история | self-sync конверт |
| push | только `listen` | FCM/APNs без контента |
| sealed sender | обычный chat-API | клиентский seal + проверка cert-цепочки |

## 9. Этапы

| Этап | Содержание | Приёмка | Дни |
|---|---|---|---|
| C0 | workspace, профили, config, auth, `api.rs`, `keys publish` (диагностич.), `new`, `chats`, `send` (base64), `listen`/`chat`, `pending`+`ack`, история локально | два профиля обмениваются текстом через локальный сервер; шифрования нет | 3–5 |
| C1 | E2EE на **`libsignal`** (PQXDH + Double Ratchet): stores, ключи (EC + Kyber), bundle, encrypt/decrypt 1:1, `verify` (safety number) — **реализовано** | A→B и B→A реально зашифрованы; на сервере только шифртекст | 7–10 |
| C2 | single-flight refresh, keepalive `ping`, reconnect, дедуп, бэкфилл истории, safety numbers, self-sync (опц.) | перезапуск не теряет сессию/сообщения | 3–5 |
| C3 | вложения, группы/sender keys, мультиустройство, sealed sender | — | отдельно |
| GUI | GNOME (GTK4/libadwaita) поверх `client-core` | — | вне этого плана |

C0 — каркас, **не безопасен**. Режим C0 включается флагом/фичей; по умолчанию
сборка с `e2ee` не должна отправлять plaintext.

## 10. Тесты

| Уровень | Что |
|---|---|
| Unit | store round-trip, сериализация ключей, парсинг ответов |
| Crypto | два in-memory хранилища: A шифрует → B расшифровывает (C1) |
| Integration | сервер на temp SQLite + два профиля: чат, сообщение, ack |
| Reconnect | оборвать WS, отправить, получить через `/pending` |
| Keepalive | без `ping` дольше idle-timeout сервер рвёт WS; клиент переподключается |
| Refresh | два параллельных запроса → single-flight, сессия НЕ отзывается |
| Contract | DTO сверять с `docs/api.md` сервера |
| Smoke | bash-скрипт: поднять сервер, два профиля, `send`/`listen`/`history` |

## 11. Риски

1. Нестабильный API `libsignal` — пин ревизии, изоляция в `crypto/`, спайк в
   первый день C1; держать `e2ee` как feature, чтобы C0 собирался без него.
2. Сервер не хранит общий ciphertext — легко забыть `envelopes` и получить
   `400`; отправка строго per-device.
3. История отправителя: `GET /messages` не вернёт своё сообщение без конверта
   для своего устройства → MVP хранит отправленное локально; self-sync — позже.
4. Общий чат обязателен до `/devices`/`/bundle` (`403` иначе) — порядок шагов
   в UX (`new` раньше `send`).
5. Reuse-детекция refresh: параллельный refresh отзовёт сессию →
   single-flight обязателен (7.7).
6. WS: idle-timeout и лимиты соединений/очереди → keepalive `ping`, один
   listener, корректный reconnect.
7. Локальные ключи: в MVP хотя бы `0600`; SQLCipher/keyring — позже.
8. Метаданные: обычный chat-API раскрывает серверу отправителя/время/размер.
9. `libsignal` лицензия AGPL и сборка (protoc/cmake/clang) — учесть в CI/докере.
10. C0 шлёт плейнтекст — не смешивать с боевым режимом, явно маркировать.

## 12. Как запустить и протестировать

Поднять сервер (локально, TLS выключен, порт 30300):

```sh
export SECRET_KEY="$(openssl rand -base64 48)"
export DATABASE_URL="sqlite://data/messenger.db"
cargo run -p messenger-server -- serve
```

Создать клиентский workspace:

```sh
cargo new --lib crates/client-core
cargo new --bin crates/cli
# корневой Cargo.toml: [workspace] members = ["crates/*"], resolver = "2"
```

Переиспользование DTO сервера:

- **A (быстро):** скопировать `crates/api` (и при необходимости `crates/domain`)
  сервера в клиент, поправить `version.workspace = true` → обычная версия,
  подключить как path-зависимости.
- **B (минимум файлов):** описать только нужные DTO; риск рассинхронизации.
- **C:** git submodule на репозиторий сервера.

Для одиночного проекта проще A.

Тест «два клиента» на одной машине — два профиля:

```sh
# терминал 1
cargo run -p cli -- --profile alice init --server http://127.0.0.1:30300
cargo run -p cli -- --profile alice register alice
cargo run -p cli -- --profile alice keys publish
cargo run -p cli -- --profile alice listen

# терминал 2
cargo run -p cli -- --profile bob init --server http://127.0.0.1:30300
cargo run -p cli -- --profile bob register bob
cargo run -p cli -- --profile bob keys publish
cargo run -p cli -- --profile bob listen

# терминал 3 (от лица alice): создать чат с bob и писать
cargo run -p cli -- --profile alice new bob
cargo run -p cli -- --profile alice chats      # узнать chat_id
cargo run -p cli -- --profile alice chat <chat_id>
```

Порядок важен: **оба** должны сделать `keys publish`, затем создаётся чат, и
только потом можно получить ключи собеседника и отправить сообщение.

Сброс состояния профиля: удалить `${XDG_DATA_HOME:-~/.local/share}/messenger-client/<profile>/`.

## 13. Чеклист MVP (CLI)

- [ ] workspace: `client-core` + `cli`
- [ ] `init` / `register` / `login` / `logout` / `me`
- [ ] профили и изоляция данных (`--profile`, `--data-dir`)
- [ ] `keys publish` + `keys status` (генерация и загрузка prekeys)
- [ ] поиск пользователя и создание direct-чата (`new`)
- [ ] получение устройств и bundle собеседника (после чата)
- [ ] `send` с per-device `envelopes`, `client_id` для идемпотентности
- [ ] `listen`/`chat`: тикет, WS, `ping`, reconnect, `pending` + `ack`
- [ ] локальная история (дешифровка + хранение)
- [ ] single-flight refresh (без срабатывания reuse-детекции)
- [x] (C1) X3DH/PQXDH-сессия и реальное шифрование/дешифрование (`libsignal`)
- [x] (C1) safety number (`verify`)
- [ ] integration-тест «два профиля, два сообщения»

### Позже (вне MVP)

- [ ] self-sync конверт и серверная история для отправителя
- [ ] мультиустройство (фан-аут на все устройства)
- [ ] группы и sender keys, вложения, звонки
- [ ] sealed sender (клиентский seal + проверка sender-certificate)
- [ ] GUI (GNOME, GTK4 + libadwaita) поверх `client-core`

## Приложение A. Точный wire-протокол (для C0 и каркаса)

> Всё ниже — то, что нужно реализовать, не открывая сервер. Базовый URL —
> `server_url` из профиля. Все тела — JSON, время — Unix-миллисекунды (`i64`).

### A.1 Аутентификация и ошибки

- Заголовок защищённых запросов: `Authorization: Bearer <access_token>`.
- Публичные (без токена): `POST /v1/auth/register`, `POST /v1/auth/login`,
  `POST /v1/auth/refresh`, `GET /health`, `GET /.well-known/messenger`,
  `GET /v1/ws?ticket=...`.
- Ошибка (любой не-2xx): `{"error":{"code":"...","message":"..."}}`.
  `code` ∈ `bad_request | unauthorized | forbidden | not_found | conflict |
  payload_too_large | too_many_requests | unavailable | internal_error`.
- `401` → обновить access через refresh (single-flight) и повторить **один** раз;
  `401` от самого `/refresh` = сессия мертва → `login`.
- `429` → backoff (экспоненциальный с jitter).

### A.2 Auth DTO

- `POST /v1/auth/register` `{ "username", "password", "device_id"?, "device_name"?, "display_name"? }` → `200 AuthResponse`.
- `POST /v1/auth/login` `{ "username", "password", "device_id"?, "device_name"? }` → `AuthResponse`.
- `POST /v1/auth/refresh` `{ "refresh_token": "..." }` → `AuthResponse`.
- `POST /v1/auth/logout` (auth) → `204`.

```json
{
  "access_token": "...", "refresh_token": "...", "token_type": "Bearer",
  "expires_in": 3600, "device_id": "cli-device",
  "user": {
    "id": 1, "username": "alice", "display_name": "alice",
    "bio": null, "avatar_id": null, "online": true, "last_seen": null,
    "created_at": 0, "blocked": false, "is_admin": false, "suspended_until": null,
    "privacy": {"avatar": true, "bio": true, "presence": true,
                "last_seen": true, "read_receipts": true, "search": true},
    "device_id": "cli-device"
  }
}
```

`GET /v1/users/me` (auth) → тот же объект, что `user` выше.

### A.3 Пользователи и чаты

- `GET /v1/users/search?q=bob&limit=20` (auth) → `[UserDto]`:
  `{id, username, display_name, bio?, avatar_id?, online?, last_seen?, created_at, blocked}`.
- `GET /v1/chats?limit=&before_ts=&before_id=` (auth) → `[ChatDto]`.
- `POST /v1/chats` (auth) `{ "kind": "direct", "member_ids": [2] }` → `201 ChatDetailDto`.

`ChatDetailDto` — это **flatten** `ChatDto` + `members`, т.е. `chat_id = body.id`
(без вложенности `chat`):

```json
{
  "id": 7, "kind": "direct", "title": "", "avatar_id": null, "owner_id": 1,
  "username": null, "comments_enabled": false, "created_at": 0, "updated_at": 0,
  "role": "owner", "member_count": 2, "last_message": null,
  "members": [ {"user_id": 1, "username": "alice", "display_name": "alice",
                "avatar_id": null, "role": "owner", "joined_at": 0,
                "online": true, "muted": false, "muted_until": null} ]
}
```

`kind`/`role` — строки в нижнем регистре: `direct|group|channel`,
`member|moderator|admin|owner`.

### A.4 Сообщения

- `GET /v1/chats/{id}/messages?limit=50&before=&after=` (auth, member) → `MessagesResponse`.
- `POST /v1/chats/{id}/messages` (auth, member):

```json
{ "messages": [ { "client_id": "<uuid>", "content_type": "text",
  "envelopes": [ {"recipient_user_id": 2, "device_id": "bob-device", "ciphertext": "<base64>"} ] } ] }
```

- `POST /v1/messages/{id}/ack` (auth) → `204`.
- `MessagesResponse`: `{ "messages": [MessageDto], "has_more": true|false }`.

```json
{
  "id": 42, "chat_id": 7, "sender_id": 1, "sender_device_id": null,
  "client_id": "<uuid>",
  "ciphertext": "<base64>", "content_type": "text", "sender_key_id": null,
  "reply_to": null, "reply_to_ids": [], "status": null, "comment_on": null, "comment_count": 0,
  "attachments": [], "reactions": [],
  "created_at": 1730000000000, "edited_at": null, "deleted_at": null,
  "pinned_at": null, "pinned_by": null
}
```

`reactions` — `[{"emoji":"❤","users":[1,2]}]`; `attachments` — `[FileDto]` (в MVP
можно игнорировать). `ciphertext` в ответе — конверт **вашего** устройства.

### A.5 E2EE / ключи

- `PUT /v1/e2ee/keys` (auth) — тело как в §7.2 → `204`.
- `GET /v1/e2ee/devices/{user_id}` (auth; self или общий чат) → `[DeviceKeysDto]`:
  `{user_id, device_id, registration_id, identity_key, signed_prekey_id, signed_prekey, signed_prekey_signature}`.
- `GET /v1/e2ee/bundle/{user_id}?device_id=<d>` (auth; self или общий чат) →
  `BundleResponse` (те же поля + `one_time_prekey: {"id","public_key"} | null`).
  Каждый успешный вызов расходует один one-time prekey получателя.
- `GET /v1/e2ee/prekeys/count` (auth) → `{"device_id":"...","count":123}`.
- `GET /v1/e2ee/pending?limit=100` (auth) → `MessagesResponse` (недоставленное вашему устройству).

### A.6 WebSocket

- `POST /v1/ws/ticket` (auth) → `{"ticket":"...","expires_in":60}` (одноразовый).
- `GET /v1/ws?ticket=<ticket>` — upgrade. `?token=` в URL **не принимается**;
  вместо тикета можно передать `Authorization: Bearer`.
- Исходящие кадры: `{"type":"ping"}` (чаще idle-timeout, по умолчанию 120 с);
  опционально `{"type":"subscribe","chat_ids":[1,2]}` и
  `{"type":"typing","chat_id":7}`.
- Входящие кадры (нужные в MVP):
  - `{"type":"message.new","message": MessageDto}`
  - `{"type":"message.edited","message": MessageDto}`
  - `{"type":"message.deleted","chat_id":7,"message_id":42}`
  - `{"type":"pong","t":1730000000000}`
  - `{"type":"error","code":"...","message":"..."}`
  - `{"type":"typing","chat_id":7,"user_id":2}`
  - `{"type":"presence.updated","user_id":2,"online":true}` (только при
    входе/выходе; доставляется общим знакомым и уважает `privacy.presence`)
  - `{"type":"subscribed","chat_ids":[1,2]}`

Остальные `type` (`guild.*`, `voice.*`, `sealed.*`, `reaction.*`, `chat.*`) можно
логировать и игнорировать. Ограничения: одно соединение на пользователя в идеале,
лимит частоты кадров, ограниченная очередь (медленный читатель отключается).

### A.7 Режим C0 (без E2EE) — точный контракт

- Включается сборкой без feature `e2ee` **или** явным флагом `--insecure`.
- Отправка: `ciphertext = base64_standard(utf8(text))`, `content_type = "text"`.
- Приём: `base64_decode(ciphertext)` → utf8 → печать; иначе `[unsupported]`.
- Envelopes: по одному на каждое устройство получателя (в C0 контент одинаковый).
- Если бинарь собран с `e2ee`, безопасный режим по умолчанию: слать только
  `signal.v1`; `--insecure` — только с явным подтверждением.
- C0 не даёт секретности: сервер и сеть видят плейнтекст.

## Приложение B. C1 на `libsignal` (реализовано) — детали

> C1 **уже реализован** на настоящем `libsignal`; этот раздел фиксирует, как
> это устроено (пригодится при переносе на GUI/другую платформу).

Крейт — `libsignal-protocol-syft` (Cargo: `libsignal-protocol-syft =
"0.85.3-beta.5"`; модуль `libsignal_protocol_syft`). Это vendored-код Signal
Messenger, поэтому **PQXDH (Kyber1024) обязателен** в `PreKeyBundle`.

- Сборка требует только `protoc` (prost генерирует protobuf в build.rs);
  `cmake`/`clang` не нужны. Укажите `PROTOC=/path/to/protoc`.
- Сигнатуры, которые реально используются: `process_prekey_bundle`,
  `message_encrypt`, `message_decrypt`; trait-хранилища `IdentityKeyStore`,
  `PreKeyStore`, `SignedPreKeyStore`, `KyberPreKeyStore`, `SessionStore`.
- Схема адреса: `(peer_user_id, DeviceId::new(1))` — сессии Signal живут на
  пару `(identity, device)`, **не** на чат; несколько чатов с одним пиром делят
  сессию.
- Генерация: identity keypair, `registration_id` (`u32`), signed prekey
  (Curve25519) + подпись над 33-байтным `serialize()`, Kyber-1024 prekey +
  подпись, N one-time prekeys → `PUT /v1/e2ee/keys`.
- На сервер публичные ключи уходят в сыром виде: prekey — 32 байта
  (`public_key_bytes()`), identity — 33 байта; Kyber — ~1569 байт.
- Установка сессии: `bundle` → `PreKeyBundle::new(...)` →
  `process_prekey_bundle` → encrypt. Приём `PreKeySignalMessage` создаёт сессию
  автоматически.
- Safety number: `Fingerprint::new(1, 5200, ...)` по обоим identity keys,
  печать 60 цифр (`display_string`).
- Хранилища — JSON-файлы `signal_*.json`; для 1:1 `SenderKeyStore` не нужен.

**Как отдавать нейросети:** рабочий референс лежит в отдельном репозитории
`messenger-client` (`client-core/src/{store.rs,crypto.rs,client.rs}`) — это
источник истины по API `libsignal`. Приложение A закрывает контракт сервера;
`docs/api.md` — точные поля.
