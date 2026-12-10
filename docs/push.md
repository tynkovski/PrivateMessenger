# Push-уведомления (FCM / ntfy)

Сервер умеет отправлять push-уведомления Android-устройствам через один из
бэкендов:

| `PUSH_PROVIDER` | Транспорт |
|---|---|
| `none` (по умолчанию) | push выключен |
| `fcm` | Firebase Cloud Messaging HTTP v1 |
| `ntfy` | self-hosted/публичный ntfy, включая UnifiedPush-эндпоинты |

Push включается только явно: если `PUSH_PROVIDER` не задан (или пустой), это
`none`. Старый `PUSH_ENABLED` игнорируется — используй `PUSH_PROVIDER=fcm`.

## Приватность

Сервер хранит только шифртекст и не знает содержимого сообщений. FCM (без
fallback) и ntfy UnifiedPush-endpoint передают **data-only** событие: в нём нет
текста, имени отправителя или названия чата. Android-клиент подключается к
WebSocket (или дочитывает сообщения через REST), расшифровывает сообщение и
сам показывает локальное уведомление.

В режиме ntfy-топика уходит только generic-текст «New message» / «New
comment»: его показывает приложение ntfy, без id чата и содержимого.

Опционально для FCM можно включить системную заглушку
(`PUSH_FALLBACK_NOTIFICATION=true`): FCM покажет «PrivateMessenger / New
message», пока приложение не обработает данные. Это удобно на старте, но при
включённом fallback клиент должен не создавать второе уведомление.

## Настройка сервера

### FCM

Нужен Firebase-проект и JSON-ключ service account
(Firebase Console → Project settings → Service accounts → Generate new
private key).

```sh
PUSH_PROVIDER=fcm
FCM_PROJECT_ID=my-firebase-project
FCM_SERVICE_ACCOUNT_FILE=/etc/messenger/fcm-service-account.json
# или целиком JSON одной строкой:
# FCM_SERVICE_ACCOUNT_JSON={"type":"service_account",...}

# необязательно
FCM_ENDPOINT=https://fcm.googleapis.com
PUSH_FALLBACK_NOTIFICATION=false
PUSH_ANDROID_CHANNEL_ID=messages
PUSH_TTL_SECONDS=3600
PUSH_MAX_RECIPIENTS=500
PUSH_MAX_CONCURRENCY=8
RATE_LIMIT_PUSH_TOKEN_PER_MIN=60
```

Файл ключа должен читаться пользователем, под которым запущен сервер, и не
должен быть доступен другим:

```sh
install -m 0600 fcm-service-account.json /etc/messenger/fcm-service-account.json
```

### ntfy

Подходит, если Google/Firebase не используются. Сервер публикует события в
ntfy по HTTP; можно поднять ntfy рядом с сервером.

```sh
PUSH_PROVIDER=ntfy
NTFY_URL=https://ntfy.example.com
# если на ntfy включена авторизация на публикацию:
NTFY_TOKEN=tk_xxxxxxxxxxxxxxxx

# необязательно
NTFY_PRIORITY=3            # 1..5
NTFY_TAGS=speech_balloon   # через запятую
PUSH_MAX_RECIPIENTS=500
PUSH_MAX_CONCURRENCY=8
RATE_LIMIT_PUSH_TOKEN_PER_MIN=60
```

`NTFY_URL` — базовый URL вашего ntfy. Для токена-топика сервер публикует на
`NTFY_URL/<topic>`. Для UnifiedPush-эндпоинта (`https://ntfy.example.com/up/...`)
сервер POST-ит JSON прямо на него. Эндпоинты разрешены только на тот же
scheme/host/port, что и `NTFY_URL` (защита от SSRF).

Если конфигурация выбранного провайдера неверна, сервер пишет ошибку в лог и
запускается без push (остальные функции работают).

`/.well-known/messenger` сообщает клиентам, включён ли push:

```json
"push": {"enabled": true, "provider": "ntfy",
         "endpoint": "https://ntfy.example.com", "data_only": true}
```

## API регистрации токена

Токен привязывается к устройству из access-токена; одно устройство хранит один
токен, повторная регистрация заменяет старый.

```http
PUT /v1/me/push-token
Authorization: Bearer <access_token>
Content-Type: application/json

// FCM
{"provider": "fcm", "token": "<fcm-registration-token>"}

// ntfy: топик
{"provider": "ntfy", "token": "my-random-topic"}

// ntfy: UnifiedPush endpoint
{"provider": "ntfy", "token": "https://ntfy.example.com/up/..."}
```

`204 No Content`. `provider` можно не указывать — тогда используется активный
бэкенд. Принимается только провайдер, включённый в `PUSH_PROVIDER`; при
`PUSH_PROVIDER=none` эндпоинт отвечает `503`. Пустой/слишком длинный токен или
чужой ntfy-эндпоинт дают `400`.

```http
DELETE /v1/me/push-token
Authorization: Bearer <access_token>
```

`204 No Content`. Также токены автоматически удаляются:

- при выходе из аккаунта и отзыве сессии, если у устройства не осталось
  активных сессий;
- при удалении устройства (`DELETE /v1/me/devices/{device_id}`);
- при удалении аккаунта;
- когда провайдер отвечает, что токен/топик больше не существует.

## Что приходит в push

Для FCM и для ntfy в режиме UnifiedPush-эндпоинта приходит JSON; все значения
`data` — строки. В режиме ntfy-топика приходит только короткий текст «New
message» / «New comment» с заголовком `PrivateMessenger`, без id чата.

Новое сообщение:

```json
{
  "type": "message.new",
  "chat_id": "42",
  "message_id": "1001",
  "sender_id": "7",
  "created_at": "1730000000000"
}
```

Комментарий в канале (плюс `comment_on` и, если это ответ, `reply_to` — первый
адресат — и полный список `reply_to_ids`):

```json
{
  "type": "comment.new",
  "chat_id": "42",
  "message_id": "1002",
  "sender_id": "7",
  "comment_on": "900",
  "reply_to": "1000",
  "reply_to_ids": ["1000", "900"],
  "created_at": "1730000000000"
}
```

Sealed sender: сервер не знает ни чат, ни отправителя.

```json
{"type": "sealed.new", "created_at": "1730000000000"}
```

Кому уходит push:

- обычное сообщение — всем получателям, для которых в этом запросе появился
  новый envelope, кроме устройства-отправителя;
- комментарий — автору поста и автору комментария, на который отвечают;
- sealed-сообщение — только устройствам, получившим новый envelope;
- устройства с активным WebSocket пропускаются (они уже получили кадр);
- отправитель и его собственные другие устройства уведомление не получают.

## Android-клиент (FCM)

### 1. Firebase и разрешение

Добавь `google-services.json`, плагин `com.google.gms.google-services` и
зависимость `com.google.firebase:firebase-messaging`. На Android 13+ запроси
разрешение `POST_NOTIFICATIONS` (например, при первом входе или открытии
настроек).

### 2. Получение и регистрация токена

```kotlin
FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
    if (!task.isSuccessful) return@addOnCompleteListener
    val token = task.result
    // PUT /v1/me/push-token {"provider":"fcm","token":token}
}
```

Регистрируй токен после входа и после `onNewToken`:

```kotlin
class PushService : FirebaseMessagingService() {
    override fun onNewToken(token: String) {
        // повторный PUT /v1/me/push-token (нужен действующий access token)
    }

    override fun onMessageReceived(message: RemoteMessage) {
        val data = message.data
        when (data["type"]) {
            "message.new", "comment.new", "sealed.new" -> {
                // 1. Разбудить синхронизацию: подключиться к WS или
                //    запросить новые сообщения через REST.
                // 2. Расшифровать на устройстве.
                // 3. Показать локальное уведомление.
            }
        }
    }
}
```

Если приложение убито, FCM с `priority: high` всё равно доставляет data-only
сообщение (с учётом Doze/ограничений производителя). После получения данных
покажи уведомление через `NotificationManagerCompat`, иначе пользователь
ничего не увидит.

### 3. Канал уведомлений и переход в чат

```kotlin
val channel = NotificationChannel(
    "messages",
    "Messages",
    NotificationManager.IMPORTANCE_HIGH,
)
context.getSystemService(NotificationManager::class.java)
    .createNotificationChannel(channel)

val intent = Intent(context, MainActivity::class.java).apply {
    putExtra("chat_id", data["chat_id"]?.toLongOrNull())
    putExtra("message_id", data["message_id"]?.toLongOrNull())
    flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
}
```

Если включён `PUSH_FALLBACK_NOTIFICATION`, системное уведомление создаёт FCM;
клиент должен не дублировать его, а обновить/открыть чат при переходе. Чтобы
использовать свой канал, задай `PUSH_ANDROID_CHANNEL_ID` на сервере.

### 4. Выход

Перед `POST /v1/auth/logout` вызови `DELETE /v1/me/push-token` (сервер также
чистит токены самостоятельно), и не показывай уведомления без действующей
сессии.

## Android-клиент (ntfy / UnifiedPush)

### Вариант A: ntfy-топик

1. Пользователь ставит приложение ntfy (F-Droid/APK) и подписывается на тему
   вида `messenger-<user>-<random>`.
2. Приложение мессенджера отправляет на сервер:
   `{"provider":"ntfy","token":"messenger-<user>-<random>"}`.
3. Сервер публикует короткий текст «New message» / «New comment» с заголовком
   `PrivateMessenger`; ntfy показывает системное уведомление.

Плюс: работает без Google и без foreground service. Минус: уведомление
показывает ntfy, а не мессенджер; по тапу открывается ntfy, и уже оттуда —
приложение (либо настройте в ntfy переход по ссылке/интенту).

### Вариант B: UnifiedPush-дистрибьютор

1. В приложении подключается UnifiedPush-клиент; дистрибьютором может быть
   ntfy.
2. Дистрибьютор выдаёт endpoint вида `https://ntfy.example.com/up/...`.
3. Приложение регистрирует его: `{"provider":"ntfy","token":"<endpoint>"}`.
4. Сервер POST-ит JSON `{"type":"message.new",...}` на endpoint. Дистрибьютор
   доставляет данные приложению, а уведомление строит сам мессенджер после
   расшифровки.

Это предпочтительный путь, если хочется rich-уведомлений и перехода сразу в
чат. Никакого Google Play Services не требуется.

## Ограничения

- FCM требует Google Play Services. ntfy/UnifiedPush не требует, но нужен
  дистрибьютор (например, ntfy) либо foreground service с WebSocket.
- iOS можно добавить через FCM (APNs-ключ в Firebase), но серверная часть для
  APNs ещё не реализована.
- Нет пользовательских настроек «mute chat»: приложение может фильтровать
  уведомления локально.
- FCM/ntfy видят метаданные доставки (когда и на какой токен/топик отправлен
  push), но не содержимое сообщений.
