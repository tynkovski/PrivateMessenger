# Deployment

> Быстрый локальный запуск — в [README](../README.md). Здесь — продакшен:
> Docker, PostgreSQL, TURN, TLS/reverse proxy и systemd.

## CLI

```sh
messenger serve                 # запустить сервер (с миграциями)
messenger migrate               # применить миграции и выйти
messenger gen-certs --dir data/certs --hosts localhost,192.168.1.10
messenger gc                    # удалить осиротевшие файлы и старые строки
```

## Docker: PostgreSQL

```sh
# в .env
DATABASE_URL=postgres://messenger:change-me@postgres:5432/messenger
PG_PASSWORD=change-me
```

```sh
docker compose --profile postgres up -d --build
```

## Docker: TURN

```sh
# в .env
TURN_URLS=turn:example.org:3478?transport=udp,turn:example.org:3478?transport=tcp
TURN_SECRET=shared-secret
```

```sh
docker compose --profile turn up -d
```

Сервер отдаёт `/v1/calls/turn-credentials`; если `TURN_SECRET`/`TURN_URLS`
пустые — отвечает `503`, а capability-документ сообщает `turn.enabled=false`.

## TLS

Два варианта:

1. **TLS на reverse proxy** (рекомендуется). Держи `TLS=false`, привяжи сервер
   к loopback (или приватной сети) и поставь nginx/Caddy впереди.
2. **Встроенный TLS**: `TLS=true`. При первом запуске сервер сгенерирует
   самоподписанный сертификат в `CERT_DIR` (SAN: `localhost`, `127.0.0.1`,
   `::1`, плюс `HOST`/`HOSTNAME`, если это DNS-имена). Для продакшена положи туда
   свои `cert.pem`/`key.pem` или запусти `messenger gen-certs`.

### Reverse proxy (nginx / Caddy)

Запускай бэкенд так:

```sh
HOST=127.0.0.1
PORT=30300
TLS=false
TRUSTED_PROXIES=127.0.0.1/32   # адрес/CIDR прокси
```

`TRUSTED_PROXIES` определяет доверие к `X-Forwarded-For`: сервер читает его
только от этих пиров и идёт по цепочке справа налево, поэтому клиент не может
подделать свой IP. Если оставить пустым — все запросы выглядят как прокси, и
per-IP лимиты схлопываются в один бакет (сервер предупреждает об этом при
старте).

Что должен уметь прокси:

- **WebSocket** — проксировать `/v1/ws` с `Upgrade` / `Connection: upgrade` и
  таймаутом чтения больше `WS_IDLE_TIMEOUT_SECONDS` (по умолчанию 120s; клиенты
  шлют `ping` каждые 30s).
- **Загрузки** — разрешать тела до `MAX_REQUEST_BYTES` (по умолчанию ~50 MiB =
  `MAX_UPLOAD_BYTES` + 1 MiB). Для nginx: `client_max_body_size`; стриминговые
  аплоады предпочитают `proxy_request_buffering off`.
- **Заголовки** — пробрасывать `Host`, `X-Forwarded-For`, `X-Forwarded-Proto`
  и `X-Real-IP`.

Готовые примеры: [`deploy/nginx.conf.example`](../deploy/nginx.conf.example) и
[`deploy/Caddyfile.example`](../deploy/Caddyfile.example).

В Docker Compose порт уже привязан к `127.0.0.1`. Если прокси запущен на хосте,
контейнер видит подключения от docker-gateway (например, `172.17.0.1`) — добавь
эту подсеть в `TRUSTED_PROXIES` (или запусти сервер с `network_mode: host`).
Если прокси — отдельный compose-сервис, задай `HOST=0.0.0.0` и доверяй адресу
прокси или подсети compose (сузь до реальной сети, например `172.18.0.0/16`).

## systemd

```sh
install -m 0755 target/release/messenger /usr/local/bin/messenger
install -d /etc/messenger
install -m 0600 .env.example /etc/messenger/env   # затем отредактируй
# DATABASE_URL=sqlite:///var/lib/messenger/messenger.db
# UPLOAD_DIR=/var/lib/messenger/uploads
# CERT_DIR=/var/lib/messenger/certs
install -m 0644 deploy/messenger.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now messenger
```

`StateDirectory=messenger` создаёт `/var/lib/messenger` для динамического
пользователя.
