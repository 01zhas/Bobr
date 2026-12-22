# HEX на Rust: закрытый эксперимент

Не входит в продукт и в сборку Maven. Решение и замеры: [RESULTS.md](RESULTS.md), критерии: [PROTOCOL.md](PROTOCOL.md).

- `crate/`: библиотека Rust. Логика в `lib.rs`, C ABI и весь `unsafe` в `ffi.rs`.
- `java/`: адаптер FFM, выбор режима и `wire.patch`, который подключает их к `BinaryFormatterHex`.
- `bench/`, `scripts/`: замеры и проверки.

## Повторить

Нужны JDK 25, Cargo, компилятор C и Linux x86_64. Соседние репозитории указаны в `project.deps`. Команды запускаются из корня Bobr.

```sh
(cd experiments/hex-rust/crate && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test && cargo build --release)
experiments/hex-rust/scripts/apply.sh          # подключить к продукту
mvn verify -f product/aggregate/pom.xml -T1C -Pproduct-dbeaver-ce,product-dbeaver-eclipse-ce

plugins=product/community/target/products/org.jkiss.dbeaver.core.product/linux/gtk/x86_64/dbeaver/plugins
experiments/hex-rust/scripts/check-modes.sh $plugins
experiments/hex-rust/scripts/bench.sh $plugins /tmp/hex-bench 5     # около 11 минут, машина должна быть свободна
python3 experiments/hex-rust/scripts/report.py /tmp/hex-bench
experiments/hex-rust/scripts/apply.sh undo     # отключить
```

Чтобы выполнить тесты Tycho через Rust, добавьте к `mvn` переменную `JAVA_TOOL_OPTIONS="-Dbobr.hex.mode=rust -Dbobr.native.dir=$PWD/experiments/hex-rust/crate/target/release"`. С ней падают три теста `CDataLicenseCheckTest`: они разбирают вывод дочерней JVM, а JVM печатает туда `Picked up JAVA_TOOL_OPTIONS`.

Для запуска в продукте `scripts/fragment.sh <каталог>` собирает OSGi-фрагмент с библиотекой. Положите его в `plugins/`, добавьте строку в `configuration/org.eclipse.equinox.simpleconfigurator/bundles.info` и `-Dbobr.hex.mode=rust` в `dbeaver.ini`.

## ABI, версия 1

`int32 bobr_hex_encode_upper(const uint8_t *src, size_t src_len, uint8_t *dst, size_t dst_len)`

Обоими буферами владеет вызывающий, они живут до конца вызова и не пересекаются. `dst_len` равен `2 * src_len`. Коды: 0 успех, 1 нулевой указатель, 2 неверная длина, 3 panic. Указатели после вызова не сохраняются. Java передаёт массивы без копирования (`Linker.Option.critical(true)`) блоками до 1 МиБ, потому что такой вызов задерживает сборщик мусора.
