# HEX на Rust: замеры и проверки

Эксперимент закрыт, его код перешёл в продукт (BOBR-152). Здесь остались история решения и скрипты проверки. Замеры: [RESULTS.md](RESULTS.md), критерии первого решения: [PROTOCOL.md](PROTOCOL.md).

| Что | Где |
|---|---|
| Кодирование | `rust/crates/bobr-core/src/hex.rs` |
| C ABI и весь `unsafe` | `rust/crates/bobr-ffi/src/lib.rs` |
| Режимы и вызов через FFM | `HexEncoderMode.java`, `RustHexEncoder.java` рядом с `BinaryFormatterHex.java` |

## Режимы

Задаются свойством JVM `bobr.hex.mode`, например строкой `-Dbobr.hex.mode=rust` в `dbeaver.ini`.

- `java`: по умолчанию. Библиотека не ищется.
- `rust`: без рабочей библиотеки кодирование завершается ошибкой `Rust hex encoder is not available`.
- `auto`: Rust, а если библиотека недоступна, то Java и причина в логе.

Библиотека берётся из каталога `bobr.native.dir`, а если он не задан, из OSGi-фрагмента. Поддержан только Linux x86_64.

## Проверить

Нужны JDK 25, Cargo, компилятор C и Linux x86_64. Соседние репозитории указаны в `project.deps`. Команды запускаются из корня Bobr после сборки продукта и `cargo build --release` в `rust/`.

```sh
plugins=product/community/target/products/org.jkiss.dbeaver.core.product/linux/gtk/x86_64/dbeaver/plugins
experiments/hex-rust/scripts/check-modes.sh $plugins
experiments/hex-rust/scripts/bench.sh $plugins /tmp/hex-bench 5     # около 11 минут, машина должна быть свободна
python3 experiments/hex-rust/scripts/report.py /tmp/hex-bench
```

Чтобы выполнить `BinaryFormatterHexTest` или сценарий `docs/bobr/fixtures/smoke-sqlite.sh` через Rust, добавьте к команде переменную `JAVA_TOOL_OPTIONS="-Dbobr.hex.mode=rust -Dbobr.native.dir=$PWD/rust/target/release"`. В полном прогоне `mvn verify` с ней падают три теста `CDataLicenseCheckTest`: они разбирают вывод дочерней JVM, а JVM печатает туда `Picked up JAVA_TOOL_OPTIONS`.

Для запуска без свойства `bobr.native.dir` скрипт `scripts/fragment.sh <каталог>` собирает OSGi-фрагмент с библиотекой. Положите его в `plugins/` и добавьте строку в `configuration/org.eclipse.equinox.simpleconfigurator/bundles.info`.
