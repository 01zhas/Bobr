# bobr-ui

Оформление и ввод клиента Bobr: темы DBeaver CE (светлая и тёмная), значки CE, каталог строк, общие элементы на [GPUI Kit](https://gpui-kit.com/) 1.1.0.

У crate своё workspace и свой `Cargo.lock`: GPUI Kit тянет несколько сотен crate и системные библиотеки, которые не нужны ядру. Команды запускаются из этой папки.

```sh
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
cargo deny check licenses bans sources
cargo run --locked --example gallery -- --dark --ru --scale 1.5
```

Для сборки на Linux нужны `libfontconfig-dev`, `libxkbcommon-x11-dev` и `libxkbcommon-dev`, для окна без видеокарты ещё `mesa-vulkan-drivers`.

## Просмотр значения ячейки

`viewers::ValueViewer` показывает одно значение на вкладках «Текст», «Двоичный», «Дерево» и «Изображение». Пробный запуск: `cargo run --locked --example viewers -- json` (ещё `null`, `xml`, `hex`, `image`, `damaged`; `--tree`, `--formatted`, `--dark`, `--ru`).

- Все вкладки смотрят на один `viewers::Draft`: исходные байты и копия после правки. Смена вкладки и сохранение без правок байты не меняют. Новое значение отдаёт `Draft::change`; в базу его пишет вызывающий.
- Текст, JSON и XML открываются в редакторе GPUI Kit (тот же, что у BOBR-104). Отступы показываются только для чтения.
- Двоичная вкладка: набор шестнадцатеричных цифр заменяет байт, `Insert` включает вставку, `Delete` удаляет выделенное, `Ctrl+Z` отменяет, поиск по байтам или тексту.
- Большой объект читается частями до 16 МиБ; если он длиннее, править и сохранять в файл нельзя. Изображение проверяется до выделения памяти: сторона до 16384, в памяти до 256 МиБ.
- Пока нет: встраивания в окно (BOBR-101), записи правок в таблицу (BOBR-128), чтения больших объектов из настоящего JDBC Worker, перехода к заданному смещению по номеру. Java сохраняет в файл только часть большого значения, здесь это запрещено.

## Что взято откуда

| Ресурс | Источник | Лицензия | Где используется |
|---|---|---|---|
| Значки дерева и SQL, `src/components/assets.rs` | `plugins/org.jkiss.dbeaver.model/icons`, `plugins/org.jkiss.dbeaver.ui/icons` этого репозитория | Apache-2.0 | `components::icon` |
| Цвета и шрифты, `src/theme/theme.json` | замер по снимкам собранного CE на Linux (GTK, Adwaita и Adwaita dark); тёмная подсветка SQL из `e4-dark-sql-editor.css` | свои значения; CSS Apache-2.0 | `theme` |
| Поля, кнопки, списки, меню, окна, уведомления | GPUI Kit | Apache-2.0 | без копирования кода |
| Строки `locales/*.yml` | написаны для Bobr | Apache-2.0 | `i18n` |

## Границы

- Проверяется только Linux. Windows, macOS и вид один в один с CE отложены на последний этап (решение Olzhas 22.12.2026). Wayland, экранный диктор, IME и смена монитора не проверялись (BOBR-187).
- В тёмной теме фоны, рамки и текст измерены по CE, цвета подсветки SQL взяты из `plugins/org.jkiss.dbeaver.ui.editors.sql/css/e4-dark-sql-editor.css`. Цвет выделения задаёт тема GTK, он не измерен.
- Масштаб задаётся размером шрифта, значки растут вместе с ним. Размеры, заданные в пикселях, не растут.
- `.github/workflows/bobr-ui.yml` проверяет crate на Linux.
