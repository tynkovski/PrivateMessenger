# План исправлений PrivateMessenger

Документ-хендофф: перечень найденных слабых мест, приоритеты, конкретные
задачи и критерии готовности. Предполагается выполнять по батчам (см.
«Порядок работ») в отдельных сессиях/PR, чтобы правки не конфликтовали.

> Ссылки на строки актуальны на момент составления плана и могут «уехать»
> после правок. Ориентируйтесь на имена функций/файлов.

## Контекст и проверка

Rust-workspace: `axum` + `sqlx` (SQLite/PostgreSQL), REST + WebSocket,
opaque-server E2EE (сервер не расшифровывает), JWT-сессии, загрузки файлов.

Команды проверки (зависимости уже собраны, сеть не требуется):

```sh
cargo test --workspace --offline
cargo clippy --workspace --all-targets --offline -- -D warnings
# PostgreSQL (если есть инстанс):
TEST_DATABASE_URL=postgres://messenger:messenger@localhost:5432/messenger \
  cargo test -p messenger-store --test postgres
# end-to-end (собирает бинарь):
cargo build -p messenger-server --offline && scripts/smoke.sh
```

Важно: `crates/store/tests/postgres.rs` без `TEST_DATABASE_URL` **молча
пропускается**, но выглядит как пройденный. Не считайте это проверкой PG.

Правила при правках:

- Публичный API менять только вместе с `docs/api.md` и `README.md`.
- Не ломать существующие тесты; новые поведения покрывать тестами.
- CI гоняет `cargo fmt --check`, `clippy -D warnings`, `cargo test` и
  `rustsec/audit-check` (`.github/workflows/ci.yml`).
- Секреты/пути: не хардкодить `SECRET_KEY`, не менять схему URL БД.

## Сводка задач

| ID | Приоритет | Кратко | Основные файлы |
|---|---|---|---|
| P0-1 | 🔴 | Privilege escalation в `bootstrap_admin` | `crates/features/src/lib.rs`, `crates/store/src/users.rs` |
| P0-2 | 🔴 | DoS по памяти/ресурсам через WebSocket | `crates/features/src/ws.rs`, `crates/realtime/src/lib.rs` |
| P0-3 | 🔴 | Истощение диска и «сироты» загрузок, нет GC | `crates/features/src/files/*`, `crates/store/src/*` |
| P0-4 | 🔴 | Обход блокировки при создании группы | `crates/features/src/chats.rs` |
| P0-5 | 🔴 | Утечка privacy-флагов в участниках чата | `crates/features/src/convert.rs`, `crates/store/src/*` |
| P1-1 | 🟠 | SQLite: одно соединение на всё | `crates/store/src/lib.rs` |
| P1-2 | 🟠 | E2EE-эндпоинты не привязаны к устройству сессии | `crates/features/src/e2ee.rs` |
| P1-3 | 🟠 | Флуд WS-фреймами / тяжёлый `subscribe` | `crates/features/src/ws.rs` |
| P1-4 | 🟠 | `refresh`: нет детекта повторного использования | `crates/features/src/auth/handlers.rs`, `crates/store/src/sessions.rs` |
| P1-5 | 🟠 | Нет лимита участников группы | `crates/features/src/chats.rs` |
| P1-6 | 🟠 | Bulk-send без транзакции | `crates/features/src/messages.rs`, `crates/store/src/messages.rs` |
| P1-7 | 🟠 | Нет FK / мусор от soft-delete | `migrations/*`, `crates/store/src/*` |
| P1-8 | 🟠 | `TRUSTED_PROXIES`: глобальный локдаун/спуфинг | `crates/features/src/ratelimit.rs`, `settings.rs` |
| P1-9 | 🟠 | Хрупкая подстановка `?` → `$n` | `crates/store/src/lib.rs` |
| P2-1 | 🟡 | Неверный `has_more` | `messages.rs`, `e2ee.rs` |
| P2-2 | 🟡 | `SECRET_KEY` без проверки длины | `crates/features/src/settings.rs` |
| P2-3 | 🟡 | Висячие ссылки на удалённые аватары | `avatars.rs`, `chats.rs`, `store/files.rs` |
| P2-4 | 🟡 | `list_users` отдаёт `updated_at` как `last_seen` | `crates/features/src/moderation.rs` |
| P2-5 | 🟡 | Пустой `sender_key_id` допустим | `crates/domain/src/envelope.rs` |
| P2-6 | 🟡 | Нет HTTP-таймаутов/лимита конкурентности | `crates/features/src/router.rs` |
| P2-7 | 🟡 | Метаданные загрузок без лимита длины | `files/upload.rs`, `store/files.rs` |
| P2-8 | 🟡 | Порядок graceful shutdown | `crates/server/src/serve.rs` |
| P2-9 | 🟡 | Docker healthcheck при `TLS=true` | `Dockerfile`, `docker-compose.yml` |
| P2-10 | 🟡 | Документация расходится с кодом | `README.md`, `docs/api.md` |
| P2-11 | 🟡 | Гигиена репозитория | `.gitignore`, корневой `main.rs` |

---

## P0 — Критично

### P0-1. Privilege escalation через `bootstrap_admin`

**Проблема.** `crates/features/src/lib.rs` (`bootstrap_admin`, ~L32-59):
если пользователь с логином `DEFAULT_ADMIN_USERNAME` уже существует, сервер
повышает его до админа, **не проверяя `DEFAULT_ADMIN_PASSWORD`**. Логин может
освободиться после `soft_delete_user` (переименование в `deleted_<id>`,
`crates/store/src/users.rs`, ~L146-163), после чего атакующий регистрирует тот
же логин и получает админа при рестарте. Та же природа у `ADMIN_USERNAMES`
(кто первым зарегистрировал имя — тот админ).

**Что сделать.**

- Создавать bootstrap-админа **только если пользователь не существует**.
- Если пользователь существует и не админ — по умолчанию **не повышать**,
  только логировать предупреждение. Явное повышение — за отдельным флагом
  (`BOOTSTRAP_FORCE_PROMOTE=true`, по умолчанию `false`).
- Не освобождать логин при soft-delete: tombstone-имя должно быть
  невалидным для регистрации (например, `deleted:<id>` — `:` запрещён
  `normalize_username`).
- Добавить в `Settings` флаг `bootstrap_force_promote`.
- Обновить `README.md`/`docs/api.md` и `.env.example`.

**Критерии готовности.**

- Повторный старт не меняет `is_admin` существующих пользователей.
- Логин удалённого пользователя нельзя зарегистрировать заново.
- Тесты: «bootstrap не повышает существующего пользователя», «логин
  удалённого недоступен для регистрации», «bootstrap создаёт админа при
  отсутствии».

### P0-2. DoS по памяти/ресурсам через WebSocket

**Проблема.** `crates/features/src/ws.rs`, ~L111: `mpsc::unbounded_channel`.
Writer ждёт `sink.send`, а hub продолжает класть фреймы в неограниченную
очередь → медленный/не читающий клиент копит память. Дополнительно нет
лимита соединений (`crates/realtime/src/lib.rs`, `Hub::register`), нет
idle timeout, а `/v1/ws` с `Authorization` не проходит per-user rate limit
(лимит только у `issue_ticket`). `subscribe` не фильтрует доставку.

**Что сделать.**

- Заменить на `mpsc::channel(N)` (например, `N = 256`) и `try_send`:
  при переполнении — закрыть соединение (или дропать фреймы для
  некритичных событий; для `Close` — приоритет).
- Добавить в `Hub` лимиты: `max_connections_per_user`,
  `max_connections_total`; при превышении — отказ/закрытие старых.
- Добавить idle timeout: `tokio::time::timeout` вокруг `stream.next()` или
  серверный ping с ожиданием pong (например, 90-120 с).
- Rate limit на upgrade независимо от способа аутентификации (ticket или
  header).
- Решить судьбу `subscribe`: либо реализовать фильтрацию доставки по
  чатам на уровне соединения, либо убрать из документации как
  «advisory» и явно ограничить частоту кадров.

**Критерии готовности.**

- Под нагрузкой «клиент не читает» память не растёт бесконечно.
- Есть верхняя граница соединений и срабатывает idle timeout.
- Тест на `Hub`: переполнение канала не блокирует и приводит к закрытию.

### P0-3. Истощение диска и «сироты» загрузок, нет GC

**Проблема.** `crates/features/src/files/upload.rs`: файл пишется на диск
**до** проверки членства (проверка после `rename`); при ошибке остаётся
файл-сирота. Нет per-user rate limit/квоты для `/v1/files` (в отличие от
аватаров). Метаданные `original_name`/`content_type` берутся от клиента без
ограничения длины. Нет сборки мусора: удаление чата/сообщения/пользователя
не удаляет вложения/файлы/реакции/ack (см. `delete_chat_with_members`,
`soft_delete_message`, `soft_delete_user`).

**Что сделать.**

- Сначала валидировать `chat_id` и членство, **потом** писать файл.
- Удалять `tmp`-файл на всех путях ошибки (сейчас есть не везде; добавить
  guard/RAII или явный cleanup при ошибке `insert_file`).
- Добавить per-user rate limit (`RATE_LIMIT_UPLOAD_PER_HOUR`) и, желательно,
  квоту (`MAX_STORAGE_BYTES_PER_USER`). Добавить проверку суммарного размера
  файлов пользователя.
- Ограничить `original_name` (например, 255 символов, вырезать control
  chars) и `content_type` (длина/набор символов, как у сообщений).
- Добавить функцию/команду GC: удалять `files` без ссылок из
  `message_attachments`/`users.avatar_id`/`chats.avatar_id` и соответствующие
  файлы на диске; запускать по требованию (CLI `gc`) или периодически.
- Определиться с политикой при удалении чата/пользователя (soft vs hard) и
  задокументировать.

**Критерии готовности.**

- Неуспешная авторизация не оставляет файл на диске.
- Есть лимит/квота на загрузки.
- Есть способ собрать и удалить осиротевшие файлы.

### P0-4. Обход блокировки при создании группы

**Проблема.** `crates/features/src/chats.rs`, групповая ветка `create`
(~L129-141) проверяет только существование участников; `is_blocked_either`
не вызывается (в direct-ветке и `add_member` — вызывается). Заблокированный
пользователь может быть добавлен в группу в обход блокировки, что
противоречит `docs/api.md`.

**Что сделать.**

- В групповой ветке проверять `is_blocked_either(auth.user.id, id)` для
  каждого участника (минимум создатель↔участник; при желании — попарно).
- Отразить поведение в `docs/api.md` («blocking prevents creating/adding»).

**Критерии готовности.** Тест: пользователь с блокировкой не попадает в
группу, созданную другим участником блокировки; API возвращает 403.

### P0-5. Утечка privacy-флагов в участниках чата

**Проблема.** `crates/features/src/convert.rs` (`member_dto`, ~L133-143)
отдаёт `online` и `avatar_id` без учёта `privacy.presence`/`privacy.avatar`.
`MemberRow` (`crates/store/src/models.rs`, ~L158-173) не содержит privacy-полей.
Используется в `chats::members`, `detail_for`, событии `chat.member_added`.

**Что сделать.**

- Расширить `MemberRow` privacy-колонками (JOIN `users` в
  `Store::members`) или прокидывать флаги в `member_dto`.
- Скрывать `online` при `presence=false` и `avatar_id` при `avatar=false`
  (для чужих; свои данные видны всегда).
- Аналогично проверить событие `chat.member_added`.

**Критерии готовности.** Тест: при `presence=false`/`avatar=false` поля
`online`/`avatar_id` не раскрываются в `GET /v1/chats/{id}` и `/members`.

---

## P1 — Важно

### P1-1. SQLite: одно соединение на всё

**Проблема.** `crates/store/src/lib.rs` (~L63-84): для SQLite
`max_connections = 1`. Все запросы сериализуются; под нагрузкой — таймауты
`acquire_timeout`. `PRAGMA busy_timeout/foreign_keys` применяются только к
одному соединению и теряются при пересоздании.

**Что сделать.**

- Поднять `max_connections` для SQLite (например, `db_max_connections`) с
  WAL; writer сериализуется SQLite, но чтения идут параллельно.
- Применять PRAGMA через `AnyPoolOptions::after_connect` (на каждое
  соединение), а не одноразово.
- Рассмотреть кэш/оптимизацию `Auth`-экстрактора (2 запроса на запрос),
  например, короткий TTL-кэш сессии с инвалидацией при ревокации.

**Критерии готовности.** Нагрузочный smoke/бенч не упирается в 15s
таймаут; PRAGMA применяются на новых соединениях.

### P1-2. E2EE-эндпоинты не привязаны к устройству сессии

**Проблема.** `crates/features/src/e2ee.rs`: `get_sender_keys` и
`put_sender_keys` принимают `device_id` из query/body и проверяют лишь
владение устройством, не сверяя с `auth.device_pk`/`auth.device_external_id`.
Скомпрометированная сессия одного устройства может читать/писать sender keys
другого устройства. `devices`/`bundle` не проверяют общий чат и не отсекают
удалённых; `put_keys`/`put_sender_keys` без rate limit; `put_sender_keys`
делает до 2000 запросов на запрос.

**Что сделать.**

- Сверять `device_id` с устройством сессии (или требовать, чтобы
  `auth.device_external_id` совпадал). Для sender keys — привязать к
  `auth.device_pk`.
- Добавить rate limit на `put_keys`/`put_sender_keys`/`get_sender_keys`.
- Для `bundle`/`devices`: решить политику доступа (общий чат / флаг
  конфигурации), отсекать удалённых пользователей.
- Уменьшить N+1: батч-запросы для проверки участников/устройств.
- Обновить `docs/api.md`.

**Критерии готовности.** Тест: сессия устройства A получает 403/404 при
попытке использовать `device_id` устройства B (и для sender keys, и для
pending, где уже привязано к сессии).

### P1-3. Флуд WS-фреймами / тяжёлый `subscribe`

**Проблема.** `crates/features/src/ws.rs` (`handle_frame`): rate limit есть
только для `call.*`. `subscribe` на каждый кадр делает до 200
последовательных `member()`; `typing` — `member_ids` + broadcast.

**Что сделать.**

- Ввести общий per-user rate limit на входящие кадры.
- Ограничить/упростить `subscribe` (батч-проверка через один SQL;
  кэширование членства).
- Возможно, ограничить размер `chat_ids` и частоту `typing`.

**Критерии готовности.** Тест: флуд кадров возвращает `error`/закрывает
соединение, БД не нагружается линейно.

### P1-4. `refresh`: нет детекта повторного использования

**Проблема.** `crates/features/src/auth/handlers.rs` (`refresh`, ~L190-234),
`crates/store/src/sessions.rs` (`rotate_session`, ~L115-129): токен
ротируется, но повторное использование старого токена не отзывает всю
сессию/цепочку.

**Что сделать (выбрать вариант).**

- Хранить предыдущий хеш + метку ротации; при предъявлении старого токена —
  отзывать сессию и логировать инцидент (reuse detection).
- Либо отдельная таблица `refresh_tokens` с семейством и признаком
  «использован», где повторное использование отзывает семейство.

**Критерии готовности.** Тест: использование ротированного токена повторно
инвалидирует сессию и возвращает 401.

### P1-5. Нет лимита участников группы

**Проблема.** `crates/features/src/chats.rs` (`add_member`, `create`):
размер группы не ограничен; `detail_for` возвращает всех участников.

**Что сделать.** Ввести `MAX_GROUP_MEMBERS` (конфиг/константа), проверять в
`create`/`add_member`, отразить в capability-документе и документации.

**Критерии готовности.** Тест: превышение лимита → 400/409; ответ
предсказуем.

### P1-6. Bulk-send без транзакции

**Проблема.** `crates/features/src/messages.rs` (`send`, ~L136-208):
вставки в цикле без транзакции; ошибка в середине оставляет часть сообщений
без broadcast.

**Что сделать.**

- Обернуть батч в `pool.begin()`; при ошибке — rollback.
- Для этого добавить store-метод, принимающий `Executor`/транзакцию, вместо
  неявного `&self.pool` в `insert_message`/`add_attachment`/`bind_file_to_chat`.
- Broadcast выполнять только после успешного commit.

**Критерии готовности.** Тест: сбой на N-м сообщении не оставляет
частичных вставок.

### P1-7. Нет FK / мусор от soft-delete

**Проблема.** В миграциях нет `FOREIGN KEY`; `PRAGMA foreign_keys=ON`
бесполезен. Soft-delete оставляет строки в `chat_members`, `devices`,
`device_keys`, `messages`, `reactions`, `message_acks`, `files`. Следствия:
`member_count`/broadcast включают удалённых, история копится.

**Что сделать (поэтапно).**

- Минимально: в `soft_delete_user` удалять `devices`/`device_keys`/сессии,
  решить политику `chat_members` (удалять или помечать); исключать удалённых
  из `member_count` и broadcast.
- Следующим шагом: миграция `0002` с FK и `ON DELETE` (для SQLite может
  потребоваться пересборка таблиц), плюс GC (см. P0-3).

**Критерии готовности.** `member_count` совпадает со списком видимых
участников; нет возможности сослаться на несуществующую сущность через API.

### P1-8. `TRUSTED_PROXIES`: локдаун/спуфинг

**Проблема.** `crates/features/src/ratelimit.rs` (`resolve_ip`) и
`auth/handlers.rs` (`check_auth_rate`): за прокси без `TRUSTED_PROXIES` все
запросы получают IP прокси → общий auth-бакет (20/5 мин) = глобальный
локдаун; слишком широкий CIDR — спуфинг.

**Что сделать.**

- На старте: если `HOST` не loopback и `trusted_proxies` пуст — явное
  предупреждение (уже есть про TLS) и/или требование `TRUSTED_PROXIES`.
- Валидировать CIDR (уже есть) и логировать итоговую конфигурацию.
- Рассмотреть отдельный лимит на «unknown» + ограничение размера бакета.

**Критерии готовности.** Документация и предупреждение в логе;
поведение предсказуемо в обоих режимах.

### P1-9. Хрупкая подстановка `?` → `$n`

**Проблема.** `crates/store/src/lib.rs` (`rewrite_placeholders`): заменяет
**все** `?`, включая литералы и операторы Postgres JSONB (`?|`, `?&`).

**Что сделать.** Заменить на токенизатор, учитывающий `'...'`/`$$...$$`
(и/или экранирование), либо писать PG-запросы нативно `$n`, либо
генерировать запросы через query-builder. Добавить unit-тесты на литералы с
`?` и JSONB-операторы.

**Критерии готовности.** Тесты покрывают литерал с `?` и `?|`; поведение
корректно на обоих бэкендах.

---

## P2 — Желательно

- **P2-1. `has_more`.** `messages.rs` (`list`): `rows.len() == limit` даёт
  `true` при ровно предельном числе. Брать `limit + 1`, отрезать лишнее.
  `e2ee.rs` (`pending`) и `pins` всегда отдают `has_more: false` — считать
  корректно.
- **P2-2. `SECRET_KEY`.** `settings.rs`: требовать минимальную длину
  (например, ≥ 32 байт) при старте, иначе ошибка.
- **P2-3. Висячие аватары.** `avatars.rs` (`delete_avatar`) + `chats.rs`
  (`update`): при удалении файла очищать `users.avatar_id`/`chats.avatar_id`
  или запрещать удаление используемого файла.
- **P2-4. `list_users`.** `moderation.rs`: передаёт `updated_at` как
  `last_seen`; использовать `store.last_seen(id)` (либо не отдавать
  `last_seen` админу).
- **P2-5. `sender_key_id`.** `domain/envelope.rs`
  (`validate_sender_key_id`) разрешает пустую строку — запретить пустое
  значение (если требуется семантика «нет ключа» — использовать `None`).
- **P2-6. HTTP-таймауты.** `router.rs`: добавить
  `tower_http::timeout::TimeoutLayer` (например, 30-60 с на запрос) и,
  опционально, `ConcurrencyLimitLayer`/`LoadShedLayer`.
- **P2-7. Метаданные загрузок.** `files/upload.rs` + `store/files.rs`:
  ограничить длину/набор символов `original_name` и `content_type`.
- **P2-8. Graceful shutdown.** `server/src/serve.rs`: `close_all` вызывается
  после возврата `serve`; WS-задачи detached и не ожидаются, а
  `store.close()` идёт сразу следом. Сделать доставку `Close` best-effort с
  ожиданием задач (или `JoinSet`), либо закрывать hub в ветке завершения
  сигнала. Убедиться, что `store` не закрывается под работающими сокетами.
- **P2-9. Docker healthcheck.** `Dockerfile`: healthcheck всегда по HTTP,
  при `TLS=true` он ломается. Сделать healthcheck зависимым от `TLS`
  (например, через entrypoint-скрипт) или документировать.
- **P2-10. Документация.** `README.md` утверждает, что нет `cargo-audit`,
  но `.github/workflows/ci.yml` его запускает; обновить раздел Security
  status и все изменения из этого плана (`subscribe`, блокировки, лимиты,
  device-binding).
- **P2-11. Гигиена репозитория.**
  - `.gitignore` игнорирует `/scripts`, из-за чего `scripts/smoke.sh` не
    попадёт в коммит — убрать правило (или явно добавить `!scripts/`).
  - Корневой `main.rs` (`fn main(){ println!("Hello, world!"); }`) вне
    workspace — удалить.
  - `git status` показывает, что почти весь проект не отслеживается.
    Добавить файлы в git и сделать осмысленный первый коммит.

---

## Порядок работ (батчи)

Правки сгруппированы так, чтобы минимизировать конфликты в файлах.

**Батч A — Auth/bootstrap и гигиена (P0-1, P2-11).**
`features/src/lib.rs`, `settings.rs`, `store/src/users.rs`, `.gitignore`,
удаление корневого `main.rs`, добавление файлов в git.

**Батч B — Realtime (P0-2, P1-3, P2-8).**
`features/src/ws.rs`, `realtime/src/lib.rs`, `server/src/serve.rs`.

**Батч C — Файлы/хранилище (P0-3, P2-3, P2-7).**
`features/src/files/*`, `store/src/files.rs`, `store/src/messages.rs`,
`store/src/chats.rs`, `server/src/cli.rs` (команда GC), `settings.rs`.

**Батч D — Чаты/приватность (P0-4, P0-5, P1-5).**
`features/src/chats.rs`, `convert.rs`, `events.rs`, `store/src/chats.rs`,
`store/src/models.rs` (+ миграции при необходимости), `docs/api.md`.

**Батч E — Store/SQL (P1-1, P1-9, P2-1).**
`store/src/lib.rs`, `store/src/messages.rs`, `features/src/messages.rs`,
`features/src/e2ee.rs` (только `has_more`).

**Батч F — E2EE (P1-2).**
`features/src/e2ee.rs`, `store/src/e2ee.rs`, `docs/api.md`.

**Батч G — Сессии и лимиты (P1-4, P1-8, P2-2, P2-6).**
`features/src/auth/*`, `store/src/sessions.rs`, `ratelimit.rs`,
`settings.rs`, `router.rs`, миграции (при выборе варианта с таблицей).

**Батч H — Транзакции и миграции (P1-6, P1-7, P2-4, P2-5, P2-9, P2-10).**
`features/src/messages.rs`, `store/src/*`, `migrations/*`,
`moderation.rs`, `envelope.rs`, `Dockerfile`, `README.md`, `docs/api.md`.

После каждого батча: `cargo fmt`, `clippy -D warnings`, `cargo test`,
при изменениях схемы — проверка обеих миграций и smoke.

## Что НЕ входит в план (уже задокументированные ограничения)

Не переделывать, если нет отдельного запроса:

- E2EE не реализован на сервере (opaque relay) — это by design.
- Последовательные ID и перечислимость ресурсов (`README.md`).
- In-memory/per-instance rate limits (для мультиинстанса нужен Redis —
  отдельная задача).
- Identity-key pinning / safety numbers — на клиенте.
- Push (FCM/APNs), HTTP/3, gRPC, sealed sender, password change/2FA.
- Сервер видит метаданные (sender/chat/время/размер/IP) — by design.

## Чеклист перед закрытием

- [ ] Все P0 закрыты и покрыты тестами.
- [ ] `cargo test --workspace --offline` зелёный.
- [ ] `cargo clippy --workspace --all-targets --offline -- -D warnings` чистый.
- [ ] PostgreSQL-тест реально запущен с `TEST_DATABASE_URL` (не skip).
- [ ] `scripts/smoke.sh` проходит (и скрипт отслеживается git).
- [ ] `docs/api.md` и `README.md` обновлены под изменённое поведение.
- [ ] Нет новых `unwrap`/`panic` в production-коде.
- [ ] Проверены миграции на чистой БД SQLite и PostgreSQL.
