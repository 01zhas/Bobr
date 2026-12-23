# Чтение результата через JDBC Worker (BOBR-98)

Один миллион строк из локального PostgreSQL 16, шесть колонок (`int`, два `text`, `timestamp`, `numeric`, `boolean`), страницы по 1000 строк, JDK 25, pgjdbc 42.7.7, 4 ядра в облачном контейнере, 2026-12-22.

```sql
create table t as select g::int id, 'name '||g name, md5(g::text) hash, timestamp '2026-01-01'+g*interval '1 second' ts,
    (g*1.5)::numeric(12,2) amount, g%2=0 flag from generate_series(1,1000000) g;
```

| | Время чтения | PSS после чтения |
| --- | --- | --- |
| Rust-клиент (`bobr_data::Table`) и Worker с `-Xmx256m` | 5,35–5,43 с | клиент 100 МиБ + Worker 194–198 МиБ |
| Одна JVM с `-Xmx1g`, строки как `Object[]` (`InProcess.java`) | 1,91–2,02 с | 427–433 МиБ |

Старт Worker и подключение 0,22–0,27 с против 0,18–0,22 с подключения в уже запущенной JVM. Это чтение одной таблицы, а не всё приложение: `InProcess` не DBeaver. Память клиента и Worker сложена после чтения, пиковый RSS каждого почти равен конечному.

Что уже сделано для скорости: без блокировки в буфере Java (6,8 → 5,6 с) и следующая страница просится до разбора текущей (5,6 → 5,4 с). Остальное по профилю JFR в основном кодирование значений и кадров в Worker.

## После BOBR-199

То же чтение на той же машине (другой день), по 3–5 запусков:

| | Время чтения | PSS Worker после чтения | PSS клиента |
| --- | --- | --- | --- |
| До (`G1`, следующая страница просится после разбора текущей) | 4,88–5,22 с | 196–198 МиБ | 100 МиБ |
| `-XX:+UseSerialGC` | 4,64–4,81 с | 125 МиБ | 100 МиБ |
| `-XX:+UseSerialGC` и две страницы в пути | 3,26–3,60 с | 123–127 МиБ | 100 МиБ |
| Одна JVM (`InProcess.java`) | 1,80–1,97 с | 424–427 МиБ всего | |

Ориентир «не медленнее на 25 %» не достигнут: чтение всё ещё в 1,8 раза дольше, чем внутри одной JVM, при вдвое меньшей памяти. Две страницы в пути действуют там, где результат читают до конца (экспорт, копирование, `bobr-cli`, «Загрузить всё»); одна страница по запросу пользователя читается как раньше. `-XX:TieredStopAtLevel=1` экономит ещё около 12 МиБ, но читает в 1,5 раза дольше, поэтому не взят.

```sh
C=../dbeaver-common/modules/org.jkiss.utils/src/main/java/org/jkiss/code
javac -d /tmp/worker $C/NotNull.java $C/Nullable.java jdbc-worker/protocol/src/org/jkiss/bobr/jdbc/protocol/*.java jdbc-worker/src/org/jkiss/bobr/jdbc/worker/*.java
javac -d /tmp/in-process experiments/jdbc-worker/InProcess.java
export BOBR_JDBC_PG_URL=jdbc:postgresql://127.0.0.1:5432/postgres BOBR_JDBC_PG_USER=<user> BOBR_JDBC_SQL='select * from t order by id'
BOBR_JDBC_WORKER_CLASSES=/tmp/worker BOBR_JDBC_PG_JAR=<pgjdbc.jar> cargo run --release --manifest-path rust/Cargo.toml -p bobr-jdbc --example transfer
java -Xmx1g -cp /tmp/in-process:<pgjdbc.jar> InProcess
```
