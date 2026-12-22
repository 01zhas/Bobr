# bobr-sql: разбиение SQL-скрипта

Границы операторов, запрос под курсором, параметры и смещения для нового клиента (BOBR-78). Переносит `SQLScriptParser`, правила `SQLRuleManager` и разбиение документа `SQLPartitionScanner`. К прежнему Java-клиенту не подключён: там по-прежнему разбирает Java.

```rust
let splitter = Splitter::new(Dialect::PostgreSql, Options::default());
let script = Script::new(text);
for statement in splitter.statements(&script) { /* можно остановиться на любом */ }
let current = splitter.statement_at(&script, cursor); // курсор в единицах UTF-16
```

- `offset` и `length` считаются в единицах UTF-16, `Script::byte_offset` и `line_column` переводят их в байты и строки редактора.
- `Element::complete == false`: кавычка, комментарий или блок не закрыты до конца текста. `Selection::runnable` не отдаёт такой текст и текст из старой версии документа.

## Что не перенесено

- Диалекты кроме `basic`, `postgresql`, `mysql`, `sqlserver`, `sqlite`. Oracle и другим нужны «предикаты пропуска» Java. `Dialect::from_id` возвращает `None`: угадывать границы нельзя.
- Умный режим разделителя (`SMART`, не по умолчанию): ему нужна грамматика ANTLR.
- Чтение скрипта из файла кусками: текст целиком лежит в памяти, операторы выдаются по одному.
- Настройки, отличные от значений по умолчанию, кроме тех, что есть в `Options`: префикс команд, знак анонимного параметра, строки `$tag$` PostgreSQL.
- Диалект SQLite записан без настроек, которые Java берёт из метаданных драйвера.
- Команды клиента берутся из списка, записанного в тестовой платформе: `set`, `unset`, `echo`, `export`.

## Сверка с Java

Эталоны записывает `SQLScriptCorpusRecorder` из настоящих классов Java: случайные скрипты из SQL-фрагментов, режимы запуска скрипта и запроса под курсором. Он же пишет `data/profile.tsv`: слова диалектов и таблицы символов Java. Тест без переменной `BOBR_SQL_RECORD` пропускается.

```sh
BOBR_SQL_RECORD=/tmp/sqlref BOBR_SQL_CASES=3000 BOBR_SQL_SEED=4242 \
    ../dbeaver-common/mvnw verify -f product/aggregate/pom.xml -T1C -Pproduct-dbeaver-ce,product-dbeaver-eclipse-ce \
    -Dtest=SQLScriptCorpusRecorder -DfailIfNoTests=false -Dsurefire.failIfNoSpecifiedTests=false
cp /tmp/sqlref/profile.tsv rust/crates/bobr-sql/data/
(cd rust && BOBR_SQL_CASES=/tmp/sqlref/cases.tsv cargo test --release --locked -p bobr-sql --test java_parity)
```

`tests/fixtures/java.tsv` (2667 случаев) это каждая девятая строка записи с `seed=1` и 600 скриптами на диалект. На 2026-12-22 расхождений нет на 24 000 случаев этой записи и на 240 000 случаев двух записей по 3000 скриптов (`seed=7` и `4242`). Первая из них помогла найти одну ошибку переноса, вторая не использовалась при правках.

## Замеры

Базовый диалект, оператор с параметром и комментарием, повторённый N раз, медиана после прогрева, Linux x86_64, 4 ядра. Java: тот же тестовый класс (метод `benchmark`) в JVM тестовой платформы. Rust: `cargo run --release -p bobr-sql --example bench`, время включает перевод текста в UTF-16.

| N | Весь скрипт, Java / Rust | Курсор в конце, Java / Rust | Выделено Java на весь скрипт |
|---:|---:|---:|---:|
| 100 | 2,5 / 1,1 мс | 1,5 / 0,8 мс | 1,8 МиБ |
| 1000 | 30 / 11 мс | 18 / 8 мс | 17 МиБ |
| 10000 | 308 / 113 мс | 179 / 85 мс | 172 МиБ |

Пик памяти всего процесса стенда Rust: 13 МиБ. С Java это число не сравнимо: там в процессе вся тестовая платформа. На всё приложение перенос пока не влияет, потому что к продукту не подключён.

Откат: удалить каталог крейта и два тестовых файла Java; продукт их не использует.
