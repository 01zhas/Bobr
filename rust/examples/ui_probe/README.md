# Прототип окна Bobr на Rust

Проба для BOBR-75: окно, дерево, две вкладки SQL, разделитель и таблица на 100 000 строк поверх GPUI Kit 1.1.0. Это не интерфейс Bobr 1.0: база данных не подключена, данные синтетические, кнопки панели инструментов нарисованы. JVM не нужна. Результаты и выводы: [ui-probe.md](../../../docs/bobr/qa/ui-probe.md).

Пакет не входит в workspace `rust/`: у него свой `Cargo.lock`, CI его не собирает.

```sh
# Ubuntu: apt install libxkbcommon-x11-dev, без видеокарты ещё mesa-vulkan-drivers
cargo run --release --locked
cargo test --locked                         # 6 тестов окна без экрана и 2 теста данных
UI_PROBE_BENCH=1 cargo run --release --locked   # замер: запуск, прокрутка, ввод, размер окна, память (Linux)
```

Клавиши: `Ctrl+Enter` показывает результат, `Ctrl+]` открывает вкладку, `Ctrl+C` копирует текст или ячейку, `Ctrl+Q` закрывает.

Сравнение с DBeaver CE из той же ревизии:

```sh
reference/capture-ce.sh <каталог продукта CE> <новый каталог> <кэш драйверов>
reference/compare.sh target/release/ui_probe <каталог из первой команды> <новый каталог>
```

Значки берутся из `plugins/` этого репозитория (Apache-2.0), файлы не копируются.
