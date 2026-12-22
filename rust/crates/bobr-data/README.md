# bobr-data: значения из базы

Один типизированный контракт для таблицы, передачи данных и экспорта. `Value` хранит то, что вернул драйвер. Текст для человека и для SQL строится из него по запросу и никогда не заменяет само значение.

Пока крейт никто не вызывает: прежний клиент работает на Java, новый подключит его в BOBR-81 и BOBR-82.

## Что гарантировано

- `encode` и `decode` не теряют ничего: масштаб `1.10`, 38 и больше значащих цифр, `-0.0`, биты `NaN`, наносекунды, смещение от UTC и имя зоны, байты `00` и `FF`, NULL внутри массива и структуры.
- NULL, пустая строка, пустой массив и пустые байты это разные значения.
- Тип, которого здесь нет, становится `Opaque`: провайдер, имя типа и текст драйвера, если он есть. Он показывается, но не редактируется. `is_editable` запрещает правку и всего значения, внутри которого он лежит. Пустой строкой или дробным числом он не становится.
- Неизвестный тег, обрыв данных, дата вне календаря, вложенность глубже 64 уровней дают ошибку. Память под заявленную длину заранее не выделяется.

## Формы текста

| Функция | Для чего | Источник в Java |
| --- | --- | --- |
| `Value::text` | значение без настроек | `toString` класса |
| `Value::number_text` | редактор и SQL | `DBValueFormatting.convertNumberToNativeString` |
| `NumberStyle::format` | числа в таблице, может округлять | `NumberDataFormatter` |
| `Pattern::format`, `Pattern::parse`, `Pattern::for_sql_timestamp` | даты по шаблону; шаблон с кавычками даёт литерал SQL | `DateTimeDataFormatter`, `ExtendedDateFormat`, `getNativeValueFormat` |
| `BinaryFormat::text`, `Value::parse_hex` | байты | `BinaryFormatter*` |
| `array_text`, `list_text` | вложенные значения для человека | `JDBCCollection`, `getDefaultValueDisplayString` |
| `Value::parse_number` | ввод числа | первый шаг `convertStringToNumber` |

## Кодирование

Тег (1 байт) и тело, порядок байтов big-endian, как у `DataOutputStream`. Длина это `int`, строка это длина и UTF-8. Теги не перенумеровывать.

| Тег | Значение | Тело |
| --- | --- | --- |
| 0 | `Null` | нет |
| 1 | `Bool` | 0 или 1 |
| 2 | `Int` | `long` |
| 3 | `Decimal` | масштаб `int`, `BigInteger.toByteArray` |
| 4, 5 | `Float`, `Double` | биты IEEE 754 |
| 6, 7 | `Text`, `Bytes` | длина и данные |
| 8 | `Uuid` | 16 байт |
| 9 | `Date` | год `int`, месяц, день |
| 10 | `Time` | секунда суток `int`, наносекунды `int` |
| 11 | `TimeTz` | `Time`, смещение в секундах `int` |
| 12 | `Timestamp` | `Date`, `Time` |
| 13 | `TimestampTz` | `Date`, `Time`, смещение, имя зоны или пустая строка |
| 14 | `Array` | число элементов, элементы |
| 15 | `Struct` | имя типа, число полей, пары «имя, значение» |
| 16 | `Opaque` | провайдер, имя типа, 0 или 1, текст |

Что должна сделать сторона JVM:

- `java.sql.Timestamp` и `java.util.Date` это момент времени: поля `toLocalDateTime()` и смещение зоны JVM, тег 13. Тип столбца, с зоной или без, передаётся отдельно. `java.sql.Date` и `java.sql.Time` идут как `toLocalDate()` и `toLocalTime()`.
- Строка с одиночным суррогатом UTF-16 в UTF-8 не выражается. Её нужно передать как `Opaque`, а не заменять символы молча.

## Особые значения провайдеров

По коду обработчиков в `plugins/`, на живых базах не проверялось. «Как передать» это правило для будущей стороны JVM.

| Провайдер | Что приходит | Поведение DBeaver | Как передать |
| --- | --- | --- | --- |
| `mysql` | `DATE` и `DATETIME` из нулей | `DBDZeroDateValue`, `DBDZeroTimestampValue`, текст `0000-00-00` | `Opaque` с этим текстом: в календаре такой даты нет |
| `mysql` | `BIT(n)`, n > 1 | строка из 0 и 1, в таблице `b'101'` | `Text`; приставка `b'…'` не перенесена |
| `mysql` | `DOUBLE`, `FLOAT`, `REAL` | читаются через `getDouble` | `Double` |
| `mysql` (MariaDB) | `TIME` | строка, потому что бывает больше 24 часов | `Text` |
| `postgresql` | `timestamp` и `date` со значением `infinity` | строка `infinity` или `-infinity` | `Opaque` с этим текстом |
| `postgresql` | `time` `24:00:00` | `DBDEndOfDayValue`, со смещением `DBDOffsetEndOfDayValue` | `Opaque` с текстом `24:00:00` |
| `postgresql` | `money`, `interval`, `bit`, типы без обработчика | строка драйвера | `Text` |
| `oracle` | `TIMESTAMP WITH TIME ZONE` | `timestampValue(connection)`: имя зоны теряется уже в DBeaver | `TimestampTz` без имени зоны |
| `oracle` | литерал `TIMESTAMP '…'` | приставка и 6 или 9 цифр дробной части | шаблон `'TIMESTAMP '''yyyy-MM-dd HH:mm:ss.SSSSSS''` |
| `sqlserver` | `datetimeoffset` | `OffsetDateTime` | `TimestampTz` |
| `db2` | `DECFLOAT` со значением `NaN` или `Infinity` | `getBigDecimal` падает с кодом -4231, значение берётся через `getDouble` | `Double` только для этих двух значений, иначе `Decimal` |
| `db2` | `DOUBLE`, `FLOAT`, `REAL` | читаются через `getDouble` | `Double` |
| `sqlite` | текст `inf`, `nan` в столбце `REAL` | `Double` | `Double` |
| `clickhouse` | большие целые и `Decimal` | `getBigDecimal` | `Decimal` |
| `hana` | `REAL_VECTOR`, `HALF_VECTOR` | массив, условия только `IS NULL` и `IS NOT NULL` | `Array` |

## Расхождения с Java

Повторено намеренно, хотя выглядит как ошибка DBeaver:

- `number_text(false)` округляет дробные числа меньше 0,001 до 16 знаков, `Float` до 8. Число `1e-20` превращается в `0` (BOBR-158).
- NULL внутри массива выглядит как пустая строка, кавычки внутри элементов не экранируются (BOBR-159).
- Крупные `double` и `float` без экспоненты печатаются не кратчайшей записью: `1.0E23` это `99999999999999990000000`. Правила `DecimalFormat` подобраны по его выводу, включая переполнение `long` на числах от 2^84 до 2^85. Двоичное число при чтении то же.
- `java.sql.Timestamp` без настроенной зоны DBeaver печатает своим `ExtendedDateFormat`, остальные даты через `DateTimeFormatter`. Поэтому год больше 9999 у `Timestamp` без плюса, `12024-01-01`, а у остальных с плюсом. Ещё `Timestamp` теряет место дробной части, если поле длиннее, чем в шаблоне: `H:mm:ss.SSS` даёт `10:00:00123.` (BOBR-161). Класс Java в значении не хранится, поэтому для таких столбцов вызывающий код берёт `Pattern::for_sql_timestamp`.
- День от 29 до 31, которого нет в месяце, при разборе даты и времени становится последним днём месяца: `2023-02-31` читается как `2023-02-28`.
- Число с нулём сразу после последнего видимого знака не округляется вверх ни в одном режиме, даже в `UP`: так делает `DecimalFormat`.

Отличается:

- Литерал SQL для `TIMESTAMP` по умолчанию: в Java от 3 до 9 цифр дробной части, без лишних нулей в конце (BOBR-160). `Pattern` печатает ровно столько цифр, сколько букв `S`.
- **Байты внутри структуры** показаны как HEX. Java показывает адрес массива в памяти, `[B@1b2c3d`, повторить его нельзя.

Не перенесено, функция возвращает ошибку и не угадывает:

- Второй шаг разбора в Java. Для чисел это формат локали, который читает `12abc` как 12. Для дат это `SimpleDateFormat`, который отбрасывает конец строки. Нестандартные цифры Юникода и шестнадцатеричная запись дробных чисел.
- Поля шаблона с названиями месяцев и дней, 12-часовое время, `n`, `f`, необязательные части в `[]`.
- Разделители и символы локали: их задаёт вызывающий код в `NumberStyle`. Собственный шаблон экспоненты.
- LOB, XML, геометрия, JSON: у них отдельные задачи.

## Выбор библиотек

- Десятичные числа: `num-bigint` (MIT или Apache-2.0) и масштаб. `rust_decimal` хранит 96 бит, это меньше 38 цифр. Запись и округление Java пришлось бы писать поверх любой библиотеки.
- Часовые пояса: `jiff` (MIT или Unlicense) со встроенной базой зон, поэтому результат не зависит от системы. Диапазон лет у него до 9999, а в PostgreSQL до 294276, поэтому даты хранятся в своих типах, а правила зон для далёких лет берутся со сдвигом на 400 лет.

## Сверка с Java

`tests/fixtures/values.tsv` записан классами DBeaver и содержит значения в этом кодировании, поэтому заодно проверяет сторону JVM. Записать заново, из корня Bobr после `mvn package`:

```sh
fixtures=rust/crates/bobr-data/tests/fixtures
cp=$(ls -d plugins/org.jkiss.dbeaver.model/target/classes plugins/org.jkiss.dbeaver.model.*/target/classes \
    ../dbeaver-common/modules/*/target/classes \
    ~/.m2/repository/p2/osgi/bundle/{org.eclipse.core.*,org.eclipse.equinox.*,org.eclipse.osgi}/*/*.jar | tr '\n' ':')
javac -cp "$cp" -d /tmp/values $fixtures/RecordValues.java
record="java -Duser.language=en -Duser.country=US -Duser.timezone=America/New_York -cp /tmp/values:$cp RecordValues"
$record 200 1 > $fixtures/values.tsv
$record 60000 7 > /tmp/values-long.tsv    # длинная сверка, в Git не хранится
(cd rust && BOBR_VALUE_CASES=/tmp/values-long.tsv cargo test --release --locked -p bobr-data)
```
