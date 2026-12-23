# Канал между новым клиентом и процессом JDBC, версия 1

Клиент на Rust ([bobr-jdbc](../../rust/crates/bobr-jdbc)) запускает Java-процесс и говорит с ним по его stdin и stdout (решения 15 и 21 в `docs/bobr/migration.md`). Сетевого порта нет. Здесь Java-сторона формата и общий корпус. Worker с JDBC лежит в [`../src`](../src/org/jkiss/bobr/jdbc/worker), прежний Java-клиент этот код не вызывает.

## Кадр

Длина `u32` big-endian и один массив MessagePack `[номер, поле, ...]`. Кадр не длиннее 16 МиБ. Обрыв внутри кадра, большая длина, лишние байты и поля, незнакомый номер или тип закрывают канал. Первым пишет клиент: `hello`. Worker отвечает тем же; при другой версии канал не открывается. Capabilities это список строк, в версии 1 он пуст.

| Номер | Сообщение | Поля после номера |
| --- | --- | --- |
| 0 | hello, обе стороны | version, [capability] |
| 1 | connect | request, класс драйвера, [путь к JAR], url, [[ключ, значение]], autoCommit |
| 2 | execute | request, session, sql, max_rows, max_bytes, whole (значения целиком, до 2 МиБ каждое) |
| 3 | fetch | request запроса execute, max_rows, max_bytes |
| 4 | cancel | request |
| 5 | close | request запроса execute |
| 6, 7, 8 | commit, rollback, disconnect | request, session |
| 9 | metadata | request, session, что (0 схемы, 1 таблицы и представления, 2 колонки), каталог, схема, таблица (каждое имя или nil), max_rows, max_bytes |
| 10 | driver-info | request, класс драйвера, [путь к JAR], url |
| 11 | autocommit | request, session, включить ли; включение фиксирует открытую транзакцию |
| 12 | ping | request, session; `Connection.isValid`, транзакцию не начинает |
| 20 | connected | request, session |
| 21 | columns | request, [[имя, java.sql.Types, тип СУБД, precision, scale]] |
| 22 | page | request, номер с 1, есть ли ещё, [[ячейка]] |
| 23 | done | request, число изменённых строк или nil |
| 24 | cancelled | request, выполнился ли запрос до конца |
| 25 | failed | request, kind, outcome, SQLState или nil, код драйвера, текст, позиция или nil |
| 26 | warnings | request, [текст]; до следующего ответа того же запроса |

`request` выбирает клиент, `session` выдаёт Worker. kind: 0 connect_failed, 1 query_failed, 2 connection_lost, 3 limit_exceeded, 4 protocol_error. outcome: 0 not_sent, 1 not_applied, 2 unknown, 3 applied.

Каждый запрос получает ровно один конечный ответ: `connected`, `done`, `cancelled`, `failed` или `page` без продолжения. На `execute` Worker шлёт `columns` и одну `page`, дальше по одной `page` на каждый `fetch`; без просьбы он ничего не шлёт, поэтому медленный получатель держит не больше одной порции. `close` отвечает `done` с тем же request. `cancel` своего ответа не имеет: заканчивается отменяемый запрос. `metadata` и `driver-info` отвечают как запрос: `columns` и страницы (у `driver-info` одна, с колонками name, value, required, description). Следующую `fetch` клиент может отправить сразу после получения страницы, не дожидаясь её разбора.

## Ячейка

Каждая ячейка это bin с двоичной формой `bobr_data::Value`: байт тега и тело big-endian, таблица тегов в [README bobr-data](../../rust/crates/bobr-data/README.md). Так значение приходит в том виде, в котором `bobr_data::Table` его хранит, и у JVM одна форма значений, а не две. Java пишет её в `Values`; там же `Struct`, `Opaque` и `Lob`. Строку с одиночным суррогатом UTF-16 `Values` не принимает: Worker шлёт её как `Opaque`.

LOB несёт номер и начало. Сообщения для чтения кусками (`bobr_data::LobSource`) и освобождения номеров в версии 1 ещё нет: их добавит тот, кто подключит чтение LOB.

## Обрыв

Клиент после обрыва ничего не пишет и ничего не повторяет. Для запросов без конечного ответа он сообщает: `execute`, `commit` и `autocommit` — `unknown`, `connect`, `rollback` и `disconnect` — `not_applied`. Зависший, но живой Worker канал не замечает: таймаут (`Request::next_timeout`) и остановка процесса (`Supervisor::kill`) на вызывающем.

## Процесс

`bobr_jdbc::supervisor` запускает Worker при первом `connect` или `driver-info` и больше не трогает его запросы: после гибели процесса все ждущие запросы кончаются с `Gone`, старые `Session` недействительны и не переносятся в новый процесс, ничего не отправляется повторно. Закрытый stdin означает, что клиента нет: Worker отменяет запросы, откатывает открытые транзакции, закрывает соединения и выходит, через 5 секунд принудительно. Так же он завершается, если клиент убит. stdout занят каналом: печать драйверов и самой JVM идёт в stderr, клиент держит последние 64 КиБ в памяти и никуда не пишет.

Драйвер грузится только из локальных файлов отдельным загрузчиком классов на каждый набор JAR, так что две версии одного драйвера не мешают друг другу. Worker ничего не скачивает: откуда брать JAR и лицензии, решает клиент. Каждое соединение работает в своём потоке. PostgreSQL отдаёт результат порциями только при `autoCommit = false`; иначе драйвер сначала читает всё.

URL, свойства, SQL, строки и текст ошибки не попадают в `Debug` на стороне Rust (`Hidden`).

## Проверка

```sh
jdbc-worker/protocol/test.sh    # формат на двух языках; нужны JDK 25, Cargo и ../dbeaver-common (или DBEAVER_COMMON)
jdbc-worker/test.sh             # Worker с SQLite; с BOBR_JDBC_PG_URL и BOBR_JDBC_PG_USER также с PostgreSQL
```

`corpus.tsv` записывает Java, Rust читает его и пишет те же байты. После изменения формата перезаписать: скомпилировать, как в `test.sh`, и запустить `org.jkiss.bobr.jdbc.protocol.CorpusTest corpus.tsv write`.
