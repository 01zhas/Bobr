# Загрузка Rust-библиотеки в собранном Bobr

Проверено 22.12.2026 на коде `71916e7a` (BOBR-56). Вопрос: загружает ли библиотеку сам продукт, что видит пользователь без неё и как вернуться на Java без пересборки.

**Итог:** на Linux x86_64 продукт загружает библиотеку, `auto` без неё даёт тот же результат на Java, `rust` показывает явную ошибку. Отключение: одна строка в `dbeaver.ini` и перезапуск.

## Условия

- Продукт собран `mvn verify` на Maven 3.9.16 без Cargo в `PATH`. В `PATH` запущенного продукта Cargo тоже нет.
- Ubuntu 24.04, x86_64, OpenJDK 25.0.5.1, 64 бита, локаль `C.UTF-8`, экран Xvfb.
- Копии продукта лежат в `/tmp/nl/Проверка Bobr/<случай>/bobr`, библиотека рядом, в каталоге `библиотека Rust`. То есть в обоих путях есть пробел и кириллица. Рабочие каталоги в путях без пробела: сценарий передаёт `user.home` через `JAVA_TOOL_OPTIONS`, а пробел там делит строку.
- Свойства записаны в `dbeaver.ini`, как их задаст пользователь. Доступ к нативному коду уже разрешён там строкой `--enable-native-access=ALL-UNNAMED`, `MANIFEST.MF` и launcher не менялись.
- Библиотека с другой версией ABI это та же `bobr-ffi`, собранная с `ABI_VERSION = 2`.

## Результаты

Каждый случай прошёл [сквозной сценарий SQLite](../smoke-sqlite.md) с двумя запусками Bobr. Загрузка подтверждена файлом `libbobr_ffi.so` в `/proc/<pid>/maps` процесса, а не настройкой.

| ОС и архитектура | Режим | Библиотека | Ожидание | Факт |
|---|---|---|---|---|
| Linux x86_64 | не задан (`java`) | нет | Java, библиотеку не ищет | сценарий прошёл, в процессе и продукте её нет, в логе о ней ни слова |
| Linux x86_64 | `rust` | OSGi-фрагмент в `plugins/` | Rust | сценарий прошёл, библиотека в процессе при обоих запусках |
| Linux x86_64 | `rust` | в `bobr.native.dir` | Rust | первый запуск в двух случаях ниже: файлы верны, библиотека в процессе |
| Linux x86_64 | `auto` | файла нет | Java и причина в логе | сценарий прошёл, в логе `Library … does not exist` |
| Linux x86_64 | `auto` | ABI 2 | Java и причина в логе | сценарий прошёл, в логе `ABI version 2 instead of 1` |
| Linux x86_64 | `rust` | файл удалён между запусками | явная ошибка | ошибка, см. ниже |
| Linux x86_64 | `rust` | заменена на ABI 2 между запусками | явная ошибка | ошибка, см. ниже |
| Linux aarch64, Windows, macOS | любой | любая | `auto` даёт Java, `rust` даёт ошибку: библиотеки для них нет | **не проверено** |

Запись в логе при `auto` одна на запуск. Повреждённый файл, отсутствие символа, неверный ответ библиотеки и запрет нативного доступа проверяет [check-modes.sh](../../../experiments/hex-rust/scripts/check-modes.sh), но без интерфейса.

### Что видно в режиме `rust` без рабочей библиотеки

- Bobr запускается, подключается и выполняет запрос. Числа, NULL и пустые значения показаны как обычно.
- В ячейках с бинарными данными вместо HEX стоит `java.lang.IllegalStateException: Rust hex encoder is not available`.
- Экспорт CSV останавливается окном `Error while exporting table row` с причиной: `Library … does not exist` или `ABI version 2 instead of 1`. Файл не создаётся.
- Скрытой замены на Java нет. **В лог эта ошибка не попадает**, причину видно только в окне экспорта.

## Поставка и CSV (BOBR-70)

Штатная поставка Bobr библиотеку не содержит: сборка без Cargo работает как раньше, режим `java`. Чтобы получить Rust в собранном продукте Linux x86_64, выполните из корня Bobr после сборки:

```sh
(cd rust && cargo build --release --locked -p bobr-ffi)
jar=$(experiments/hex-rust/scripts/fragment.sh /tmp/bobr-fragment)
product=product/community/target/products/org.jkiss.dbeaver.core.product/linux/gtk/x86_64/dbeaver
cp "$jar" "$product/plugins/"
echo "org.jkiss.dbeaver.model.bobr.hex.linux.x86_64,0.1.0,plugins/$(basename "$jar"),4,false" \
    >> "$product/configuration/org.eclipse.equinox.simpleconfigurator/bundles.info"
echo -Dbobr.csv.mode=rust >> "$product/dbeaver.ini"
```

Во фрагменте одна библиотека для HEX и CSV, `bobr.native.dir` не нужен. Каждый экспорт CSV в режимах `rust` и `auto` пишет в журнал задачи, кто собирает строки: `CSV rows are encoded by Rust` или `CSV rows are encoded by Java: …`. Данных строк там нет. В режиме `java` записи нет.

Проверено на devel после `e4bfcb8f` с этой правкой: сценарий SQLite с фрагментом и режимом `rust` прошёл, все 6 экспортов записали `encoded by Rust`; `csv-parity.sh` прошёл, файлы java, rust и auto совпали побайтно.

Сделать `rust` или `auto` значением по умолчанию и положить библиотеку в штатную поставку можно только с решением Olzhas о приёмке перехода.

## Отключить Rust

1. Закройте Bobr.
2. Удалите из `dbeaver.ini` строку `-Dbobr.hex.mode=…` или замените её на `-Dbobr.hex.mode=java`. Библиотеку и `bobr.native.dir` можно оставить: в режиме `java` их никто не читает.
3. Запустите Bobr с тем же рабочим пространством.

Проверено после обоих сбоев удалением строки: то же подключение открылось, таблица и CSV побайтно совпали с результатом Rust до сбоя, библиотеки в процессе нет.

## Повторить

Нужны пакеты и JDK из [описания сценария](../smoke-sqlite.md). Из корня Bobr, после сборки продукта и `cargo build --release` в `rust/`:

```sh
export LC_ALL=C.UTF-8 JAVA_HOME=/usr/lib/jvm/java-25-openjdk-amd64
dir="/tmp/Проверка Bobr"
mkdir -p "$dir/библиотека Rust"
cp -r product/community/target/products/org.jkiss.dbeaver.core.product/linux/gtk/x86_64/dbeaver "$dir/bobr"
cp rust/target/release/libbobr_ffi.so "$dir/библиотека Rust/"
printf '%s\n' "-Dbobr.native.dir=$dir/библиотека Rust" -Dbobr.hex.mode=rust >> "$dir/bobr/dbeaver.ini"
docs/bobr/fixtures/smoke-sqlite.sh "$dir/bobr" /tmp/bobr-native-1 /tmp/bobr-smoke-drivers
```

- **Загрузка:** пока сценарий идёт, `grep libbobr_ffi /proc/*/maps`.
- **`auto`:** замените режим в `dbeaver.ini`, удалите библиотеку и запустите сценарий с новым рабочим каталогом. Ожидаются `PASSED` и причина в `bobr.log`.
- **`rust` без библиотеки:** откройте продукт вручную с `-data <рабочий каталог>/workspace` и выполните `SELECT id, bin FROM smoke`. Сценарий здесь закончится `FAILED`, это ожидаемо.
- **Другая версия ABI:** соберите `bobr-ffi` из копии `rust/` с другим `ABI_VERSION`.
- **Фрагмент:** [fragment.sh](../../../experiments/hex-rust/scripts/fragment.sh).

Повторяйте протокол после изменения ABI, способа загрузки, `dbeaver.ini` или версии JDK и при появлении библиотеки для новой платформы.
