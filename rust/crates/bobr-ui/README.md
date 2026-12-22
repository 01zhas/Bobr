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

## Что взято откуда

| Ресурс | Источник | Лицензия | Где используется |
|---|---|---|---|
| Значки дерева и SQL, `src/components/assets.rs` | `plugins/org.jkiss.dbeaver.model/icons`, `plugins/org.jkiss.dbeaver.ui/icons` этого репозитория | Apache-2.0 | `components::icon` |
| Цвета и шрифты, `src/theme/theme.json` | замер по снимкам собранного CE на Linux (GTK, Adwaita и Adwaita dark); тёмная подсветка SQL из `e4-dark-sql-editor.css` | свои значения; CSS Apache-2.0 | `theme` |
| Поля, кнопки, списки, меню, окна, уведомления | GPUI Kit | Apache-2.0 | без копирования кода |
| Строки `locales/*.yml` | написаны для Bobr | Apache-2.0 | `i18n` |

## Границы

- Окно и снимки проверены только на Linux x86_64 под X11 без видеокарты. На Windows и macOS CI собирает crate и гоняет тесты без экрана. Вид на этих ОС, Wayland, экранный диктор, IME и смена монитора не проверялись (BOBR-187).
- В тёмной теме фоны, рамки и текст измерены по CE, цвета подсветки SQL взяты из `plugins/org.jkiss.dbeaver.ui.editors.sql/css/e4-dark-sql-editor.css`. Цвет выделения задаёт тема GTK, он не измерен.
- Масштаб задаётся размером шрифта, значки растут вместе с ним. Размеры, заданные в пикселях, не растут.
- `.github/workflows/bobr-ui.yml` проверяет crate на Linux, Windows и macOS.
