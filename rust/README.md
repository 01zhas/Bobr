# Ядро Bobr на Rust

Библиотеки нового клиента. Собираются без JVM. Сборка Maven их не вызывает, Cargo ей не нужен.

- `crates/bobr-core`: доменное ядро. Без FFI, JNI, SWT и `unsafe` (запрещён в `Cargo.toml`). Фоновые задания нового клиента: `jobs` и `events`, ограниченные очереди, отмена и одно финальное состояние. История запросов: `query_log`.
- `crates/bobr-ffi`: библиотека `libbobr_ffi.so` для прежнего Java-клиента. Одна на все переходные функции, правила C ABI описаны в начале `src/lib.rs`. Сейчас в ней HEX, [режимы и проверка](../experiments/hex-rust/README.md), и сборка блоков CSV. Мост временный: точки вызова, отключение и удаление описаны в [BRIDGE.md](crates/bobr-ffi/BRIDGE.md).
- `crates/bobr-catalog`: каталог метаданных нового клиента. Ключ это подключение, контекст прав и путь; одновременные чтения одного ключа объединяются, кеш ограничен по памяти, `invalidate` сбрасывает по пути. Загрузку выполняет вызывающий код в любом потоке. Модуль `compare` сравнивает две схемы и пишет скрипт миграции PostgreSQL (BOBR-89): [что сравнивается](crates/bobr-catalog/src/compare/README.md). Модуль `search` ищет объекты по прочитанным спискам имён, [замер](../experiments/object-search/README.md). Прежний Java-клиент его не вызывает.
- `crates/bobr-credentials`: пароли подключений в хранилище ОС (без Secret Service на KDE это KWallet) и поиск мастер-пароля DBeaver. Настройки и профили без секретов лежат в `bobr_core::profiles`. Прежний Java-клиент его не вызывает. Проверка с настоящим хранилищем, вручную: `cargo run -p bobr-credentials --example store_check`.
- `crates/bobr-network`: SSH-сессии и туннели (jump-серверы, общая сессия, SFTP) с проверкой ключа сервера, настройки туннеля из свойств DBeaver, SOCKS5 и настройки TLS для драйвера (BOBR-100, 189). Прежний Java-клиент его не вызывает.
- `crates/bobr-data`: [значения из базы](crates/bobr-data/README.md), их кодирование без потерь, форматы текста и страницы результата с журналом правок. Прежний Java-клиент его не вызывает.
- `crates/bobr-extensions`: [API расширений](../docs/bobr/extensions.md) вместо реестра OSGi: статическая регистрация, разрешения и жизненный цикл. Прежний Java-клиент его не вызывает.
- `crates/bobr-sql`: [разбиение SQL-скрипта](crates/bobr-sql/README.md) на операторы и запрос под курсором, исполнение скрипта с переменными, параметрами и защитой DML (`script`), дерево, диагностика, контекст курсора и автодополнение, форматирование, там же сверка с Java. Прежний Java-клиент его не вызывает.
- `crates/bobr-workspace`: [workspace нового клиента](crates/bobr-workspace/README.md): чтение прежнего workspace без записи в него, своя копия, скрипты и восстановление буферов. Прежний Java-клиент его не вызывает.
- `crates/bobr-transfer`: [конвейер переноса данных](crates/bobr-transfer/README.md): порции строк, форматы, разбиение, ZIP и безопасная запись файла. Прежний Java-клиент его не вызывает.
- `crates/bobr-jdbc`: [канал до процесса JDBC](../jdbc-worker/protocol/README.md) нового клиента. Там же запуск и контроль Java Worker (`supervisor`). Модуль `execution` ведёт один запрос: страницы, отмена, commit и rollback, подтверждение опасных операторов; прежний Java-клиент его не вызывает. Проверки с Java: `jdbc-worker/protocol/test.sh` и `jdbc-worker/test.sh`.
- `crates/bobr-providers`: [драйверы и общий провайдер БД](crates/bobr-providers/README.md): адрес и свойства соединения, схемы, таблицы и колонки через Worker; для PostgreSQL ещё функции, типы, последовательности, план запроса, форма подключения, роли, права и DDL.
- Другие адаптеры (UI) добавляются отдельными crate в `crates/` и зависят от ядра, а не наоборот.
- Интерфейс, [crates/bobr-ui](crates/bobr-ui/README.md), собирается отдельным workspace: команды ядра его не затрагивают.

## Проверка

Версию Rust закрепляет [rust-toolchain.toml](../rust-toolchain.toml), зависимости закрепляет `Cargo.lock`. Команды запускаются из `rust/`:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked --all-targets
cargo deny --locked check licenses bans sources    # cargo install cargo-deny --version 0.22.3 --locked
```

Сквозной вызов: пример читает текст ошибки драйвера и печатает отчёт для лога.

```sh
echo 'No suitable driver for jdbc:postgresql://db.example.com/app?password=s3cret' |
    cargo run --release --locked --example failure_report
# database: Cannot connect
# caused by: No suitable driver for [REDACTED]
```

## Проверка в CI

[bobr-rust.yml](../.github/workflows/bobr-rust.yml) запускает два независимых задания при push в `devel` и в pull request:

- **Java without Rust.** Rust удалён с машины. Обычная сборка Maven и все тесты Java, затем проверка, что в продукте нет `libbobr_ffi`.
- **Java with Rust.** Команды `cargo` из раздела выше, кроме `cargo deny`. Затем `BinaryFormatterHexTest`, `DataExporterCSVTest` и `CSVExportFailureTest` через Java-адаптеры в режиме `rust`: без библиотеки они обязаны упасть с ошибкой о ней, с библиотекой обязаны пройти. Потом `check-modes.sh`: повреждённые библиотеки и переход на Java в режиме `auto`.

| Платформа | Java without Rust | Java with Rust |
| --- | --- | --- |
| Linux x86_64 (Ubuntu 24.04, JDK 25) | да | да |
| Linux aarch64, Windows, macOS | не проверяется | не проверяется |

Версию Maven задаёт `mvnw` из `dbeaver-common`: с Maven 3.10 из образа Ubuntu сборка падает на `net.ssh.sshj`.

Прежняя проверка [push-pr-devel.yml](../.github/workflows/push-pr-devel.yml) (`PR Check`) следит только за стилем Java. Её сборка искала каталог `./dbeaver`, а форк скачивается в `Bobr`, и повторяла задание «Java without Rust», поэтому убрана.

## Правила

- **Лицензии.** Зависимости только под лицензиями из [deny.toml](deny.toml) и только с crates.io.
- **Ошибки.** Публичные функции возвращают `bobr_core::Error`: стабильный код, сообщение и причины. В лог идёт `report()`.
- **Секреты.** `Error` пропускает сообщение и все причины через `redact`. Исходный объект причины не хранится, поэтому его текст не попадёт в лог через `Debug` или `source()`. Любой другой текст, который пришёл от драйвера или пользователя, перед записью в лог тоже пропускайте через `redact`.
- **Чего `redact` не находит:** имя сервера без `host=`, пароль без ключа (`password=`, `token=` и других) и остаток значения после пробела без кавычек. Такие значения в текст ошибки не помещайте.

## Сверка с Java

`redact` повторяет шесть правил `DiagnosticInfoSanitizer.java`: адреса подключений, URI с логином, заголовок авторизации, `IDENTIFIED BY`, пары «ключ и секрет», `host=`. Правила для путей, доменов и IP-адресов не перенесены: они нужны архиву диагностики.

Эталон `tests/fixtures/redact.tsv` записан Java-кодом. Записать заново после изменения Java-класса, из корня Bobr, `NotNull.java` лежит в `dbeaver-common`:

```sh
fixtures=rust/crates/bobr-core/tests/fixtures
javac -d /tmp/redact ../dbeaver-common/modules/org.jkiss.utils/src/main/java/org/jkiss/code/NotNull.java \
    plugins/org.jkiss.dbeaver.ui.app.standalone/src/org/jkiss/dbeaver/ui/app/standalone/actions/DiagnosticInfoSanitizer.java \
    $fixtures/RecordRedact.java
record="java -cp /tmp/redact org.jkiss.dbeaver.ui.app.standalone.actions.RecordRedact"
$record 200 1 > $fixtures/redact.tsv
$record 300000 2 > /tmp/redact-long.tsv    # длинная сверка, в Git не хранится
(cd rust && BOBR_REDACT_CASES=/tmp/redact-long.tsv cargo test --release --locked --test redact)
```

`csv` повторяет `sanitizeFormula`, `writeCellValue` и разделители из `DataExporterCSV.java`. Эталон `tests/fixtures/csv.tsv` записан вызовом этих методов. Записать заново после изменения экспортёра, из корня Bobr после сборки Maven:

```sh
fixtures=rust/crates/bobr-core/tests/fixtures
plugins=product/community/target/products/org.jkiss.dbeaver.core.product/linux/gtk/x86_64/dbeaver/plugins
javac -cp "$plugins/*" -d /tmp/csv $fixtures/RecordCsv.java
record="java -cp /tmp/csv:$plugins/* org.jkiss.dbeaver.tools.transfer.stream.exporter.RecordCsv"
$record 400 1 > $fixtures/csv.tsv
$record 300000 2 > /tmp/csv-long.tsv    # длинная сверка, в Git не хранится
(cd rust && BOBR_CSV_CASES=/tmp/csv-long.tsv cargo test --release --locked --test csv)
```

`local_order` повторяет локальную сортировку `ResultSetModel` по целым столбцам. Эталон `tests/fixtures/local_order.tsv` записан самой моделью, `fixtures` и `plugins` те же:

```sh
javac -cp "$plugins/*" -d /tmp/local-order $fixtures/RecordLocalOrder.java
record="java -cp /tmp/local-order:$plugins/* org.jkiss.dbeaver.ui.controls.resultset.RecordLocalOrder"
$record 400 1 > $fixtures/local_order.tsv
$record 100000 2 > /tmp/local-order-long.tsv    # длинная сверка, в Git не хранится
(cd rust && BOBR_LOCAL_ORDER_CASES=/tmp/local-order-long.tsv cargo test --release --locked --test local_order)
```

`quick_filter` повторяет быстрый фильтр `ResultSetModel` в поиске текста с учётом и без учёта регистра. Эталон `tests/fixtures/quick_filter.tsv` записан вызовом `rowMatchesQuickFilter`. Записать заново после изменения фильтра, `fixtures` и `plugins` те же:

```sh
javac -cp "$plugins/*" -d /tmp/quick-filter $fixtures/RecordQuickFilter.java
record="java -cp /tmp/quick-filter:$plugins/* org.jkiss.dbeaver.ui.controls.resultset.RecordQuickFilter"
$record 400 1 > $fixtures/quick_filter.tsv
$record 400 1 ignore-case > $fixtures/quick_filter_ignore_case.tsv
$record case-pairs > $fixtures/quick_filter_case_pairs.tsv
$record fold-table > rust/crates/bobr-core/src/quick_filter/fold_table.rs    # зависит от версии Java
$record 300000 2 > /tmp/quick-filter-long.tsv    # длинные сверки, в Git не хранятся
$record 300000 2 ignore-case > /tmp/quick-filter-case-long.tsv
(cd rust && BOBR_QUICK_FILTER_CASES=/tmp/quick-filter-long.tsv BOBR_QUICK_FILTER_CASE_CASES=/tmp/quick-filter-case-long.tsv \
    cargo test --release --locked --test quick_filter)
```

К продукту этот модуль не подключён. Сравнение с Java по времени и памяти: [experiments/quick-filter](../experiments/quick-filter/README.md).
