#!/usr/bin/env python3
"""Compare the menus, toolbars, views and preference pages that DBeaver declares with docs/bobr/ui-elements.tsv.

Usage: elements.py [--root TREE] [--list] [PLACE]

plugin.xml is the source of truth for the declared elements. The list also holds the elements that
DBeaver builds in code (their id starts with "code:"), which only a person can keep complete, and
what the declarations cannot know: the state in Bobr and the Linear issues.
Exits with 1 when a declared element has no row, a row names a declared element that is gone, or an
element that is not carried over yet has no issue. The same for the stubs in the code of the client
(NotReady::new): each names the issue of a row with the state "заглушка", and each such row has its
issue in the code. --list prints the rows that still need work.
"""
import argparse
import csv
import re
import sys
import xml.etree.ElementTree as ET
from collections import Counter
from pathlib import Path

LIST = "docs/bobr/ui-elements.tsv"
CLIENT = "rust/crates/bobr-ui/src"
STUB = re.compile(r'NotReady::new\(\s*"[\w.]+",\s*(\d+),?\s*\)')
FIELDS = ["place", "element", "name", "state", "ui_issue", "function_issue", "note"]
DONE = "есть"
# The last three carry no work for stage 2: the reason is in the note.
STATES = {DONE, "не так", "нет", "заглушка", "не переносится", "отложено", "этап 3"}
CLOSED = {DONE, "не переносится", "отложено", "этап 3"}
# Modules of the databases of stage 3; the modules that are not ported come from the coverage map.
STAGE_3 = re.compile(r"org\.jkiss\.dbeaver\.ext\.(mysql|mssql|oracle|clickhouse|sqlite|generic)\b")
MENUS = {
    "file": "Меню «Файл»", "edit": "Меню «Правка»", "navigate": "Меню «Навигация»",
    "window": "Меню «Окно»", "help": "Меню «Справка»",
}
# Menus that are declared by their label only
TITLES = {"Database": "База данных", "Navigate": "Навигация", "SQL Editor": "SQL-редактор"}
PLACES = {
    "menu:org.eclipse.ui.main.menu": "Меню",
    "menu:dataSourceMenu": "Меню «База данных»",
    "menu:org.jkiss.dbeaver.core.commit.menu": "Панель инструментов: список Commit",
    "menu:org.jkiss.dbeaver.core.rollback.menu": "Панель инструментов: список Rollback",
    "menu:org.jkiss.dbeaver.core.databaseNavigator": "Навигатор: меню вида",
    "menu:org.jkiss.dbeaver.core.menu.newConnection": "Панель инструментов: список «Новое соединение»",
    "menu:org.jkiss.dbeaver.core.menu.project": "Навигатор: список активного проекта",
    "menu:org.jkiss.dbeaver.core.menu.select.connection": "Панель инструментов: список подключений",
    "menu:org.jkiss.dbeaver.core.menu.select.schema": "Панель инструментов: список схем",
    "menu:org.jkiss.dbeaver.core.menu.txn": "Панель инструментов: список режима транзакций",
    "menu:org.jkiss.dbeaver.core.menu.txn.log": "Панель инструментов: список журнала транзакций",
    "menu:org.jkiss.dbeaver.core.projectNavigator": "Проекты: меню вида",
    "menu:org.jkiss.dbeaver.core.queryManager": "Менеджер запросов: меню вида",
    "menu:org.jkiss.dbeaver.core.resultset.copyAs": "Результат: меню «Копировать как»",
    "menu:org.jkiss.dbeaver.core.resultset.openWith": "Результат: меню «Открыть в»",
    "menu:org.jkiss.dbeaver.core.resultset.panels": "Результат: меню «Панели»",
    "menu:org.jkiss.dbeaver.core.shellProcess": "Процесс: меню вида",
    "menu:org.jkiss.dbeaver.debug.ui.menu.pulldown": "Панель инструментов: список отладки",
    "menu:org.jkiss.dbeaver.menu.dashboards": "Панель инструментов: список дашбордов",
    "menu:org.jkiss.dbeaver.menu.git": "Панель инструментов: список Git",
    "menu:org.jkiss.dbeaver.menu.sql.open": "Панель инструментов: список SQL",
    "menu:org.jkiss.dbeaver.menu.tasks": "Панель инструментов: список задач",
    "menu:org.jkiss.dbeaver.navigator.filter.object.type.menu": "Навигатор: список типа фильтра",
    "menu:org.jkiss.dbeaver.resultset.export.pulldown": "Результат: список «Экспорт»",
    "menu:org.jkiss.dbeaver.resultset.save.pulldown": "Результат: список «Сохранить»",
    "menu:org.jkiss.dbeaver.tasks": "Задачи: меню вида",
    "menu:org.jkiss.dbeaver.ui.versionUpdate.menu": "Окно «Новая версия»: меню",
    "popup:#SQLRulerContext": "SQL-редактор: меню полосы номеров строк",
    "popup:org.eclipse.ui.popup.any": "Дерево: контекстное меню",
    "popup:org.jkiss.dbeaver.core.resultset.grid.columnsHideEmpty": "Результат: меню «Скрыть пустые»",
    "popup:org.jkiss.dbeaver.ui.editors.erd.editor.ERDEditorPart.EditorContext": "Диаграмма: контекстное меню",
    "popup:org.jkiss.dbeaver.ui.editors.sql.SQLEditor.EditorContext": "SQL-редактор: контекстное меню",
    "popup:org.jkiss.dbeaver.ui.editors.sql.SQLEditor.execute": "SQL-редактор: контекстное меню",
    "toolbar:dbeaver-general": "Панель инструментов",
    "toolbar:dbeaver-tools": "Панель инструментов",
    "toolbar:org.eclipse.ui.main.toolbar": "Панель инструментов",
    "toolbar:org.jkiss.dbeaver.core.databaseNavigator": "Навигатор: панель",
    "toolbar:org.jkiss.dbeaver.core.projectExplorer": "Файлы: панель",
    "toolbar:org.jkiss.dbeaver.core.projectNavigator": "Проекты: панель",
    "toolbar:org.jkiss.dbeaver.core.queryManager": "Менеджер запросов: панель",
    "toolbar:org.jkiss.dbeaver.core.shellProcess": "Процесс: панель",
    "toolbar:org.jkiss.dbeaver.navigator.filter.toolbar.connected": "Навигатор: строка фильтра",
    "toolbar:org.jkiss.dbeaver.navigator.filter.toolbar.type": "Навигатор: строка фильтра",
    "toolbar:org.jkiss.dbeaver.tasks": "Задачи: панель",
    "toolbar:org.jkiss.dbeaver.ui.controls.resultset.status.editCmds": "Результат: нижняя панель, правка",
    "toolbar:org.jkiss.dbeaver.ui.controls.resultset.status.exportCmd": "Результат: нижняя панель, экспорт",
    "toolbar:org.jkiss.dbeaver.ui.controls.resultset.status.navCmds": "Результат: нижняя панель, строки",
    "toolbar:org.jkiss.dbeaver.ui.dashboardView": "Дашборд: панель",
    "toolbar:org.jkiss.dbeaver.ui.editors.sql.toolbar.side.bottom": "SQL-редактор: боковая панель, низ",
    "toolbar:org.jkiss.dbeaver.ui.editors.sql.toolbar.side.top": "SQL-редактор: боковая панель, верх",
}


def place(uri, path):
    """The place in words. A URI without a name is kept, so that a new place is seen in the report."""
    base = uri.partition("?")[0]
    kind, _, name = base.partition(":")
    name = MENUS.get(name) if kind == "menu" and name in MENUS else PLACES.get(base, base)
    # The groups of the toolbar are not menus
    if path and name != "Панель инструментов":
        first, *rest = [part.replace("&", "") for part in path]
        name = " > ".join([f"Меню «{TITLES.get(first, first)}»" if name == "Меню" else f"{name} > {first}", *rest])
    return name


def properties(path):
    texts = {}
    if path.is_file():
        for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
            match = re.match(r"\s*([^#=\s][^=]*?)\s*=\s*(.*)", line)
            if match:
                texts[match[1]] = match[2].strip()
    return texts


def declared(root):
    """{(place, element): name} of the modules which Bobr ports in stages 1 and 2."""
    with open(root / "tools/bobr/coverage/map.tsv", encoding="utf-8", newline="") as file:
        excluded = {row["name"] for row in csv.DictReader(file, delimiter="\t") if row["state"] == "excluded"}
    commands, found = {}, {}
    for path in sorted((root / "plugins").glob("*/plugin.xml")):
        module = path.parent
        if module.name in excluded or STAGE_3.match(module.name):
            continue
        texts = properties(module / "OSGI-INF/l10n/bundle.properties") or properties(module / "plugin.properties")

        def text(value):
            return texts.get(value[1:], value) if value and value.startswith("%") else value or ""

        def walk(node, uri, names):
            for child in node:
                if child.tag in ("command", "dynamic", "control"):
                    element = child.get("commandId") or "dynamic:" + (child.get("id") or child.get("class", ""))
                    # Separators which appear by a condition are not elements
                    if not element.endswith(".separator"):
                        found.setdefault((place(uri, names), element), text(child.get("label")))
                elif child.tag in ("menu", "toolbar"):
                    walk(child, uri, [*names, text(child.get("label")) or child.get("id") or ""])

        for extension in ET.parse(path).getroot().findall("extension"):
            point = extension.get("point")
            if point == "org.eclipse.ui.commands":
                commands.update((c.get("id"), text(c.get("name"))) for c in extension.iter("command"))
            elif point == "org.eclipse.ui.views":
                found.update((("Вид", v.get("id")), text(v.get("name"))) for v in extension.iter("view"))
            elif point == "org.eclipse.ui.preferencePages":
                found.update((("Настройки", p.get("id")), text(p.get("name"))) for p in extension.iter("page"))
            elif point == "org.eclipse.ui.menus":
                for menu in extension.findall("menuContribution"):
                    walk(menu, menu.get("locationURI"), [])
    return {key: name or commands.get(key[1], "") for key, name in found.items()}


def problems(rows, elements):
    keys = Counter((row["place"], row["element"]) for row in rows)
    yield from (f"twice in the list: {' | '.join(key)}" for key, count in keys.items() if count > 1)
    yield from (f"no row: {' | '.join(key)}" for key in elements if key not in keys)
    for row in rows:
        key = row["place"], row["element"]
        if not key[1].startswith("code:") and key not in elements:
            yield f"not declared any more: {' | '.join(key)}"
        if row["state"] not in STATES:
            yield f"unknown state {row['state']!r}: {' | '.join(key)}"
        # A stub promises the function, so it names the issue of the function
        promise = {"нет": "ui_issue", "не так": "ui_issue", "заглушка": "function_issue"}.get(row["state"])
        if promise and not re.fullmatch(r"BOBR-\d+", row[promise]):
            yield f"no {promise}: {' | '.join(key)}"
        if row["state"] in CLOSED - {DONE} and not row["note"]:
            yield f"no reason in the note: {' | '.join(key)}"


def stub_problems(rows, root):
    code = {}
    for path in sorted((root / CLIENT).rglob("*.rs")):
        # The documentation of the element itself holds examples
        if path.name != "stub.rs":
            for number in STUB.findall(path.read_text(encoding="utf-8")):
                code.setdefault(f"BOBR-{number}", path.relative_to(root))
    promised = {row["function_issue"] for row in rows if row["state"] == "заглушка"}
    yield from (f"stub without a row: {issue} in {path}" for issue, path in code.items() if issue not in promised)
    yield from (f"row without a stub in the code: {issue}" for issue in sorted(promised - code.keys()))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[3])
    parser.add_argument("--list", action="store_true", help="print the rows that still need work")
    parser.add_argument("place", nargs="?", default="", help="only places which start with this text")
    arguments = parser.parse_args()
    with open(arguments.root / LIST, encoding="utf-8", newline="") as file:
        rows = list(csv.DictReader(file, delimiter="\t"))
    found = [*problems(rows, declared(arguments.root)), *stub_problems(rows, arguments.root)]
    rows = [row for row in rows if row["place"].startswith(arguments.place)]
    if arguments.list:
        for row in rows:
            if row["state"] not in CLOSED:
                print("\t".join(row[field] for field in FIELDS))
    states = Counter(row["state"] for row in rows)
    print(f"{len(rows)} elements:", ", ".join(f"{state} {count}" for state, count in states.most_common()))
    print(*found, sep="\n", file=sys.stderr, end="\n" if found else "")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
