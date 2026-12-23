#!/usr/bin/env python3
"""What DBeaver declares as data, for the Rust client: drivers, commands with their keys,
preference pages and the texts in English and Russian.

    extract.py drivers|commands|pages|strings    print JSON
    extract.py ru TEXT                           the Russian of an English text of DBeaver
    extract.py write                             rewrite rust/crates/bobr-providers/drivers.json
    extract.py check                             fail if that file is out of date
"""

import json
import pathlib
import re
import sys
import xml.etree.ElementTree as ET

ROOT = pathlib.Path(__file__).resolve().parents[3]
DRIVERS = ROOT / "rust/crates/bobr-providers/drivers.json"


def properties(path):
    """A Java .properties file as a dictionary; a missing file is empty."""
    if not path.is_file():
        return {}
    text = path.read_text(encoding="utf-8", errors="replace")
    text = re.sub(r"(?<!\\)\\\r?\n[ \t\f]*", "", text)
    found = {}
    for line in text.splitlines():
        line = line.lstrip()
        match = re.match(r"((?:\\.|[^=:\s\\])+)\s*[=:]?\s*(.*)$", line)
        if not match or line[:1] in "#!":
            continue
        key, value = (unescape(part) for part in match.groups())
        found[key] = value
    return found


def unescape(text):
    plain = {"n": "\n", "t": "\t", "r": "\r", "f": "\f"}
    return re.sub(
        r"\\(u[0-9a-fA-F]{4}|.)",
        lambda m: chr(int(m[1][1:], 16)) if len(m[1]) > 1 else plain.get(m[1], m[1]),
        text,
    )


def plugins():
    """Every plugin.xml with a function which gives a `%key` in both languages."""
    for file in sorted(ROOT.glob("plugins/*/plugin.xml")):
        folder = file.parent
        manifest = (folder / "META-INF/MANIFEST.MF").read_text(encoding="utf-8")
        named = re.search(r"^Bundle-Localization: (\S+)", manifest, re.M)
        base = named[1] if named else "OSGI-INF/l10n/bundle"
        en = properties(folder / f"{base}.properties")
        ru = properties(folder / f"{base}_ru.properties")

        def text(value, en=en, ru=ru):
            if not value or not value.startswith("%"):
                return {"en": value} if value else None
            key = value[1:]
            return {k: v for k, v in (("en", en.get(key)), ("ru", ru.get(key))) if v}

        yield ET.parse(file).getroot(), text


def drivers():
    found = []
    for root, text in plugins():
        for provider in root.iter("datasource"):
            for node in provider.iter("driver"):
                if "class" not in node.attrib or "id" not in node.attrib:
                    continue
                artifacts = [
                    f.get("path")[len("maven:/"):]
                    for f in node.findall("file")
                    if f.get("path", "").startswith("maven:/")
                    and f.get("optional") != "true"
                    and not f.get("if")
                ]
                entry = {
                    "id": node.get("id"),
                    "provider": provider.get("id"),
                    "label": (text(node.get("label")) or {}).get("en"),
                    "class": node.get("class"),
                    "url": node.get("sampleURL"),
                    "port": node.get("defaultPort"),
                    "database": node.get("defaultDatabase"),
                    "user": node.get("defaultUser"),
                    "dialect": node.get("dialect"),
                    "description": text(node.get("description")),
                    "properties": {
                        p.get("name"): p.get("value", "") for p in node.findall("property")
                    },
                    "artifacts": artifacts,
                }
                found.append({k: v for k, v in entry.items() if v})
    return sorted(found, key=lambda d: (d["provider"], d["id"]))


def commands():
    keys = {}
    declared = {}
    for root, text in plugins():
        for key in root.iter("key"):
            if key.get("commandId") and key.get("sequence"):
                keys.setdefault(key.get("commandId"), []).append(
                    {k: key.get(k) for k in ("sequence", "platform", "contextId") if key.get(k)}
                )
        for extension in root.findall("extension[@point='org.eclipse.ui.commands']"):
            for node in extension.findall("command"):
                declared[node.get("id")] = {
                    "id": node.get("id"),
                    "name": text(node.get("name")),
                    "description": text(node.get("description")),
                }
    return [
        {k: v for k, v in {**c, "keys": keys.get(i)}.items() if v}
        for i, c in sorted(declared.items())
    ]


def pages():
    found = []
    for root, text in plugins():
        for extension in root.findall("extension[@point='org.eclipse.ui.preferencePages']"):
            for node in extension.findall("page"):
                entry = {
                    "id": node.get("id"),
                    "parent": node.get("category"),
                    "name": text(node.get("name")),
                }
                found.append({k: v for k, v in entry.items() if v})
    return sorted(found, key=lambda p: p["id"])


def strings():
    """Each English text with its Russian ones, from the message and the plugin bundles."""
    found = {}
    for file in sorted(ROOT.glob("plugins/**/*_ru.properties")):
        en = properties(file.with_name(file.name.replace("_ru.properties", ".properties")))
        for key, ru in properties(file).items():
            if en.get(key) and ru:
                into = found.setdefault(en[key], [])
                if ru not in into:
                    into.append(ru)
    return found


def dumped(value):
    return json.dumps(value, ensure_ascii=False, indent=1, sort_keys=True) + "\n"


def main(args):
    lists = {"drivers": drivers, "commands": commands, "pages": pages, "strings": strings}
    match args:
        case [name] if name in lists:
            sys.stdout.write(dumped(lists[name]()))
        case ["ru", wanted]:
            # DBeaver marks a mnemonic with & and asks for more with ...
            def plain(text):
                return text.replace("&", "").rstrip(" .…:").casefold()

            for en, ru in strings().items():
                if plain(en) == plain(wanted):
                    print(f"{en}: {' | '.join(ru)}")
        case ["write"]:
            DRIVERS.write_text(dumped(drivers()), encoding="utf-8")
        case ["check"]:
            if DRIVERS.read_text(encoding="utf-8") != dumped(drivers()):
                sys.exit("drivers.json is out of date, run extract.py write")
        case _:
            sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
