#!/usr/bin/env python3
"""Compare the DBeaver source tree with the Bobr 1.0 plan (map.tsv, extension-points.tsv, scenarios.tsv).

Usage: check_coverage.py [--root TREE] [--map DIR] [--list]

The tree is the source of truth for modules, profiles, extension points, tested
bundles and delivery. The map adds what the tree cannot know: Linear issues, the
kind of module, the independent Rust check and the state of the port.
Exits with 1 and names every module and extension point that the map and the tree disagree on.
"""
import argparse
import csv
import re
import sys
import xml.etree.ElementTree as ET
from collections import Counter
from pathlib import Path

GROUPS = {"plugins": "bundle", "test": "test", "features": "feature", "product": "product"}
KINDS = {"core", "ui", "provider", "jdbc", "infra", "test", "feature", "product"}
# "excluded": Olzhas decided that Bobr does not port the module.
# "deferred": Olzhas put the module off to stage 4; stages 2 and 3 end without it.
STATES = {"java", "partial", "rust", "excluded", "deferred"}
# What replaces an extension point, see docs/bobr/extensions.md.
FATES = {"command", "exporter", "registration", "config", "ui", "core", "drop"}
JDBC_IMPORT = re.compile(r"^import (?:static )?javax?\.sql\.", re.M)


def local(element):
    return element.tag.rpartition("}")[2]


def children(element, name):
    return [e for e in element if local(e) == name]


def elements(path, name):
    return [e for e in ET.parse(path).iter() if local(e) == name] if path.is_file() else []


def declared_modules(pom):
    """List (module, profile) pairs; the profile is empty for unconditional modules."""
    project = ET.parse(pom).getroot()
    scopes = [("", project)]
    for profiles in children(project, "profiles"):
        for profile in children(profiles, "profile"):
            scopes.append((children(profile, "id")[0].text.strip(), profile))
    return [(m.text.strip(), profile)
            for profile, scope in scopes
            for modules in children(scope, "modules")
            for m in children(modules, "module")]


def manifest(path):
    if not path.is_file():
        return {}
    # A line that starts with a space continues the previous header.
    text = re.sub(r"\r?\n ", "", path.read_text(encoding="utf-8"))
    return dict(line.split(": ", 1) for line in text.splitlines() if ": " in line)


def symbolic_name(headers, header):
    return headers.get(header, "").split(";")[0].strip()


def required_bundles(headers):
    """Names from Require-Bundle, without the optional ones and quoted version ranges."""
    entries = re.sub(r'"[^"]*"', "", headers.get("Require-Bundle", "")).split(",")
    return [e.split(";")[0].strip() for e in entries if "resolution:=optional" not in e]


def delivery(root):
    """Map a feature or bundle to the products and update sites that ship it."""
    contents = {}
    for path in (root / "features").glob("*/feature.xml"):
        feature = ET.parse(path).getroot()
        contents[feature.get("id")] = (
            [e.get("id") for e in children(feature, "includes")],
            [e.get("id") for e in children(feature, "plugin")])
    # Tycho also packages bundles that no feature lists but a packaged bundle requires.
    required = {}
    for path in (root / "plugins").glob("*/META-INF/MANIFEST.MF"):
        headers = manifest(path)
        required[symbolic_name(headers, "Bundle-SymbolicName")] = required_bundles(headers)
    shipped = {}
    for path in [*root.glob("product/**/*.product"), *root.glob("product/repositories/*/category.xml")]:
        target = path.parent.name
        queue = [e.get("id") for e in elements(path, "feature")]
        seen = set()
        while queue:
            name = queue.pop()
            if name in seen:
                continue
            seen.add(name)
            shipped.setdefault(name, set()).add(target)
            features, bundles = contents.get(name, ((), ()))
            queue += [*features, *bundles, *required.get(name, ())]
    return shipped


def scan(root):
    """Return (modules by (type, name), repeated declarations, errors)."""
    modules, repeated, errors = {}, [], []
    shipped = delivery(root)
    for group, kind in GROUPS.items():
        declared = declared_modules(root / group / "pom.xml")
        repeated += [f"{group}/{name}" for name, n in Counter(m for m, _ in declared).items() for _ in range(n - 1)]
        profiles = {}
        for name, profile in declared:
            profiles.setdefault(name, set()).add(profile)
        marker = "META-INF/MANIFEST.MF" if group in ("plugins", "test") else "feature.xml"
        on_disk = {p.name for p in (root / group).iterdir() if (p / marker).is_file()}
        for name in sorted(on_disk | profiles.keys()):
            path = root / group / name
            if not path.is_dir():
                errors.append(f"{kind} {name}: declared in {group}/pom.xml but missing on disk")
                continue
            headers = manifest(path / "META-INF/MANIFEST.MF")
            points = [e.get("id") for e in elements(path / "plugin.xml", "extension-point")]
            # A test bundle without Fragment-Host is named after the bundle it tests.
            host = symbolic_name(headers, "Fragment-Host") or name.removesuffix(".test") if kind == "test" else ""
            modules[kind, name] = {
                "profiles": sorted(p or "always" for p in profiles.get(name, ())),
                "points": sorted(p if "." in p else f"{name}.{p}" for p in points),
                "uses": sorted({e.get("point") for e in elements(path / "plugin.xml", "extension") if e.get("point")}),
                "host": host if ("bundle", host) in modules else "",
                "shipped": sorted(shipped.get(symbolic_name(headers, "Bundle-SymbolicName") or name, ())),
                "jdbc": kind == "bundle" and any(
                    JDBC_IMPORT.search(p.read_text(encoding="utf-8", errors="replace"))
                    for p in path.rglob("*.java")),
            }
    return modules, repeated, errors


def read_tsv(path):
    with open(path, encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f, delimiter="\t"))


def check_points(modules, map_dir, scenarios):
    """Every extension point that the tree declares or contributes to needs a fate and an issue."""
    tree = {p for m in modules.values() for p in (*m["points"], *m["uses"])}
    errors, seen = [], set()
    for row in read_tsv(map_dir / "extension-points.tsv"):
        label = f"extension point {row['point']}"
        if row["point"] in seen:
            errors.append(f"{label}: listed twice in extension-points.tsv")
        seen.add(row["point"])
        if row["point"] not in tree:
            errors.append(f"{label}: is in extension-points.tsv but not in the tree")
        if row["fate"] not in FATES:
            errors.append(f"{label}: unknown fate '{row['fate']}'")
        if row["issue"] not in scenarios:
            errors.append(f"{label}: {row['issue'] or 'no issue'} has no scenario in scenarios.tsv")
    errors += [f"extension point {p}: is in the tree but not in extension-points.tsv" for p in sorted(tree - seen)]
    return errors


def check(root, map_dir):
    modules, repeated, errors = scan(root)
    scenarios = {r["issue"]: r["scenario"] for r in read_tsv(map_dir / "scenarios.tsv")}
    rows = {}
    for row in read_tsv(map_dir / "map.tsv"):
        key = row["type"], row["name"]
        label = " ".join(key)
        if key in rows:
            errors.append(f"{label}: listed twice in map.tsv")
        rows[key] = row
        row["issues"] = row["issues"].split(",") if row["issues"] else []
        row["checks"] = row["checks"].split(",") if row["checks"] else []
        if key not in modules:
            errors.append(f"{label}: is in map.tsv but not in the tree")
        if row["kind"] not in KINDS:
            errors.append(f"{label}: unknown kind '{row['kind']}'")
        if row["state"] not in STATES:
            errors.append(f"{label}: unknown state '{row['state']}'")
        if not row["issues"]:
            errors.append(f"{label}: no Linear issue")
        errors += [f"{label}: {i} has no scenario in scenarios.tsv" for i in row["issues"] if i not in scenarios]
        errors += [f"{label}: Rust check {c} does not exist" for c in row["checks"] if not (root / c).is_file()]
        if row["state"] in ("partial", "rust") and not row["checks"]:
            errors.append(f"{label}: state '{row['state']}' without a Rust check")
    errors += [f"{kind} {name}: is in the tree but not in map.tsv" for kind, name in modules if (kind, name) not in rows]
    errors += check_points(modules, map_dir, scenarios)
    return modules, repeated, rows, scenarios, errors


def print_matrix(modules, rows, scenarios):
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(["type", "name", "kind", "jdbc_code", "profiles", "shipped", "extension_points",
                  "contributes_to", "issues", "scenarios", "java_tests", "rust_checks", "state"])
    tests = {}
    for (kind, name), module in modules.items():
        if kind == "test" and module["host"]:
            tests.setdefault(module["host"], []).append(name)
    for key, module in sorted(modules.items()):
        row = rows.get(key)
        out.writerow([
            *key, row["kind"] if row else "UNKNOWN", "yes" if module["jdbc"] else "",
            ",".join(module["profiles"]) or "not built", ",".join(module["shipped"]),
            ",".join(module["points"]), ",".join(module["uses"]),
            ",".join(row["issues"]) if row else "",
            "; ".join(scenarios.get(i, "?") for i in row["issues"]) if row else "",
            ",".join(tests.get(key[1], ())) if key[0] == "bundle" else module["host"],
            ",".join(row["checks"]) if row else "", row["state"] if row else "UNKNOWN"])


def print_summary(modules, repeated, rows):
    for group, kind in GROUPS.items():
        found = {k: m for k, m in modules.items() if k[0] == kind}
        built = [m for m in found.values() if m["profiles"]]
        profiles = Counter(p for m in built for p in m["profiles"])
        # Modules without a map row have no state, so they never count as ported.
        states = Counter(rows[k]["state"] if k in rows else "unknown" for k in found)
        declarations = len(built) + sum(r.startswith(group + "/") for r in repeated)
        print(f"{group}: {len(built)} unique modules in {declarations} declarations ({', '.join(f'{p} {n}' for p, n in sorted(profiles.items()))});"
              f" {', '.join(f'{s} {n}' for s, n in sorted(states.items()))}")
        for _, name in (k for k, m in found.items() if not m["profiles"]):
            print(f"  on disk but not built: {name}")
    bundles = [k for k in modules if k[0] == "bundle"]
    print("bundle kinds: " + ", ".join(
        f"{k} {n}" for k, n in sorted(Counter(rows[b]["kind"] for b in bundles if b in rows).items()))
        + f"; with JDBC code {sum(modules[b]['jdbc'] for b in bundles)}")
    print("extension points:", sum(len(modules[b]["points"]) for b in bundles))
    print("repeated declarations:", ", ".join(repeated) or "none")
    for kind in ("bundle", "test"):
        total = [k for k in modules if k[0] == kind and (k not in rows or rows[k]["state"] not in ("excluded", "deferred"))]
        covered = [k for k in total if k in rows and rows[k]["state"] == "rust"]
        print(f"{kind}: {len(total) - len(covered)} of {len(total)} not covered by Rust")


def main():
    here = Path(__file__).resolve().parent
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, default=here.parents[2], help="source tree, this checkout by default")
    parser.add_argument("--map", type=Path, default=here, help="directory with map.tsv and scenarios.tsv")
    parser.add_argument("--list", action="store_true", help="print the full matrix as TSV instead of the summary")
    args = parser.parse_args()
    modules, repeated, rows, scenarios, errors = check(args.root, args.map)
    if args.list:
        print_matrix(modules, rows, scenarios)
    else:
        print_summary(modules, repeated, rows)
    for error in errors:
        print("ERROR", error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
