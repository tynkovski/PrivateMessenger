# PrivateMessenger

Сервер приватного мессенджера на Rust. Клиент шифрует сообщения end-to-end,
сервер хранит и пересылает только шифртекст и не может прочитать переписку.

- REST + WebSocket
- SQLite (по умолчанию) или PostgreSQL
- Клиент — отдельный проект на настоящем Signal (`messenger-client`, libsignal)

## Быстрый старт

Нужно: Rust 1.88+ и C-тулчейн (`build-essential`, `cmake`, `clang`).

### 1. Настрой `.env`

Если файла ещё нет — скопируй пример:

```sh
cp .env.example .env
```

Открой `.env` и задай как минимум:

```sh
SECRET_KEY=<длинная случайная строка, например: openssl rand -base64 48>
DATABASE_URL=sqlite://data/messenger.db
UPLOAD_DIR=data/uploads
CERT_DIR=data/certs
```

> В `.env.example` пути абсолютные (`/data/...`) — они для Docker. Для
> локального запуска используй пути `data/...`, как выше.
>
> Если `.env` уже существует — **не перезаписывай его**, просто убедись, что
> `SECRET_KEY` задан.

### 2. Запусти

```sh
cargo run -p messenger-server -- serve
```

Сервер сам создаст `data/`, применит схему БД и будет слушать
`http://127.0.0.1:30300`.

> Если `.env` уже настроен — достаточно просто выполнить эту команду.
> Первая сборка может занять несколько минут. Остановить сервер — `Ctrl-C`.

### 3. Проверь

В другом терминале:

```sh
curl -s http://127.0.0.1:30300/health
```

### Если не хочешь `.env`

```sh
export SECRET_KEY="$(openssl rand -base64 48)"
export DATABASE_URL="sqlite://data/messenger.db"
cargo run -p messenger-server -- serve
```

### Первый пользователь

```sh
curl -s -X POST http://127.0.0.1:30300/v1/auth/register \
  -H 'content-type: application/json' \
  -d '{"username":"alice","password":"correct horse battery"}'
```

В ответ придут токены. Дальше — заголовок `Authorization: Bearer <access_token>`.

## Docker

```sh
cp .env.example .env
# задай SECRET_KEY и DEFAULT_ADMIN_PASSWORD
docker compose up -d --build
curl http://127.0.0.1:30300/health
```

Данные — в `./data` (`messenger.db`, `uploads/`, `certs/`). Порт по умолчанию
проброшен только на `127.0.0.1`.

PostgreSQL и TURN включаются профилями Compose, см.
[docs/deployment.md](docs/deployment.md).

## Настройки

Все параметры — в `.env` (полный пример: `.env.example`). Обязателен только
`SECRET_KEY` (не короче 32 байт).

| Переменная | По умолчанию | Назначение |
|---|---|---|
| `SECRET_KEY` | — (обязательна) | подпись токенов и ключей |
| `DATABASE_URL` | `sqlite://data/messenger.db` | SQLite или PostgreSQL |
| `HOST` / `PORT` | `0.0.0.0` / `30300` | адрес и порт |
| `TLS` | `false` | встроенный TLS |
| `UPLOAD_DIR` / `CERT_DIR` | `data/uploads` / `data/certs` | файлы и сертификаты |

## Что умеет

- аккаунты, логин, refresh-токены, блокировки;
- личные чаты, группы, каналы и Discord-подобные guild-серверы;
- сообщения: ответы, редактирование, пины, реакции, комментарии, статусы
  доставки и прочтения (`sent`/`delivered`/`read`);
- файлы и аватары;
- realtime: WebSocket, typing, звонки (signalling) и TURN;
- push-уведомления Android через FCM или self-hosted ntfy (data-only, без раскрытия содержимого);
- E2EE: device keys, prekey-бандлы (X3DH/PQXDH), sender keys, sealed sender;
- модерация: админы, mutes, kicks/bans.

Подробности про каналы и guild'ы — [docs/features.md](docs/features.md).
Push (FCM/ntfy) и гайд по Android — [docs/push.md](docs/push.md).
Пока не сделано: HTTP/3, gRPC, APNs.

## Продакшен

- **TLS**: поставь nginx/Caddy впереди (`TLS=false`) и задай `TRUSTED_PROXIES`.
  Готовые примеры: [`deploy/nginx.conf.example`](deploy/nginx.conf.example) и
  [`deploy/Caddyfile.example`](deploy/Caddyfile.example).
- **systemd**: `deploy/messenger.service`.
- Docker, PostgreSQL, TURN, reverse proxy и systemd подробно —
  [docs/deployment.md](docs/deployment.md).

## API

Полное описание эндпоинтов, WebSocket-кадров и E2EE-флоу —
[docs/api.md](docs/api.md).

Ошибки всегда в виде:

```json
{"error":{"code":"not_found","message":"chat not found"}}
```

## Тесты

```sh
cargo test --workspace      # unit + API-тесты на SQLite
bash scripts/smoke.sh       # живой бинарь: HTTP, uploads, E2EE, WS, TLS
```

E2E с настоящим libsignal-клиентом (`A↔B`) — в отдельном репозитории
`messenger-client`.

## Безопасность

Это MVP, не прошедший аудит. Сервер не читает сообщения (шифрование на
клиенте), TLS по умолчанию выключен. Полный статус и известные ограничения —
[docs/security.md](docs/security.md).

## Лицензия

AGPL-3.0-or-later. См. [LICENSE](LICENSE) и [NOTICE](NOTICE).
