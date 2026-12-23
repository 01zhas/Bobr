#!/usr/bin/env python3
# Data, probes and report of app-benchmark.sh. The method is described in docs/bobr/qa/app-benchmark.md
import math
import os
import re
import sqlite3
import statistics
import struct
import subprocess
import sys
import time

# Both lists and the formula in report() are fixed: numbers of different days are compared with each other
SPEED = ["start", "connect", "query", "sort", "export"]
MEMORY = ["idle", "query", "export_peak"]
# The same for the PostgreSQL scenario of app-benchmark-pg.sh: run.value by the name in the report
PG_SPEED = ["start", "connect", "tree", "small", "large"]
PG_MEMORY = {"idle": "idle_pss", "small_query": "small_pss", "large_query": "large_pss"}
# Shown, but not part of the formula
PG_SHOWN = {"before_connect": "started_pss", "large_peak": "large_peak"}
ROWS = 100_000
EXPORT_ROWS = 1_000_000
QUIET = 2.0
TIMEOUT = 180


def data(path):
    db = sqlite3.connect(path)
    db.executescript(f"""
        CREATE TABLE grid(code TEXT, name TEXT, amount NUMERIC, created TEXT, c5 TEXT, c6 TEXT, c7 INTEGER, c8 REAL,
            c9 TEXT, note TEXT);
        WITH RECURSIVE s(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM s WHERE i < {ROWS - 1})
        INSERT INTO grid SELECT printf('K%08d', i * 7919 % 100003),
            CASE WHEN i % 20 = 0 THEN NULL ELSE 'name ' || (i * 17 % 500) END,
            (i * 7907 % 2000000 - 1000000) / 100.0, datetime(1700000000 + i * 7919 % 10000000, 'unixepoch'),
            'text ' || (i * 13 % 99991), 'more ' || (i * 29 % 99991), i * 37 % 100003, i * 1.5, NULL, 'tail ' || i FROM s;
        CREATE TABLE export(id INTEGER, name TEXT, quoted TEXT, amount REAL, created TEXT, note TEXT);
        WITH RECURSIVE s(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM s WHERE i < {EXPORT_ROWS})
        INSERT INTO export SELECT i, 'name ' || i, 'say "' || i || '", then stop', i * 1.25,
            datetime(1700000000 + i, 'unixepoch'), 'Привет, строка номер ' || i || ' таблицы для экспорта' FROM s;
    """)
    db.close()


def tree(root):
    """Processes below root: the launcher, the JVM and everything they started"""
    children = {}
    for name in os.listdir("/proc"):
        if name.isdigit():
            try:
                with open(f"/proc/{name}/stat") as f:
                    children.setdefault(int(f.read().rsplit(")", 1)[1].split()[1]), []).append(int(name))
            except OSError:
                pass
    found, queue = [], [root]
    while queue:
        below = children.get(queue.pop(), [])
        found += below
        queue += below
    return found


def cpu(root):
    total = 0
    for pid in tree(root):
        try:
            with open(f"/proc/{pid}/stat") as f:
                fields = f.read().rsplit(")", 1)[1].split()
            total += int(fields[11]) + int(fields[12])
        except OSError:
            pass
    return total / os.sysconf("SC_CLK_TCK")


class Screen:
    """Reads the frame buffer file of Xvfb, so that looking at the screen costs almost nothing"""

    def __init__(self, path, region):
        self.file = open(path, "rb")
        header = struct.unpack(">25I", self.file.read(100))
        self.offset = header[0] + header[19] * 12
        self.line = header[12]
        self.pixel = header[11] // 8
        self.x, self.y, self.width, self.height = map(int, re.split("[x+,]", region))

    def read(self):
        rows = []
        for y in range(self.y, self.y + self.height):
            self.file.seek(self.offset + y * self.line + self.x * self.pixel)
            rows.append(self.file.read(self.width * self.pixel))
        return hash(b"".join(rows))


def save(path, name, value):
    with open(path, "a") as f:
        f.write(f"{name}\t{value}\n")


def paint(out, step, root, screen, region, began, *command):
    """Time until the last change of the region. The step is over when both the picture and the processes are quiet"""
    screen = Screen(screen, region)
    before = last = screen.read()
    began = float(began) or time.time()
    if command:
        subprocess.run(command, check=True)
    changed = None
    checked, used = time.time(), cpu(int(root))
    busy = checked
    while True:
        now = time.time()
        if now - began > TIMEOUT:
            sys.exit(f"Timeout: {step}")
        current = screen.read()
        if current != last:
            last, changed = current, now
        if now - checked > 0.5:
            total = cpu(int(root))
            if (total - used) / (now - checked) > 0.3:
                busy = now
            checked, used = now, total
        if changed and now - max(changed, busy) > QUIET:
            break
        time.sleep(0.01)
    if last == before:
        sys.exit(f"The picture did not change: {step}")
    save(out, step, f"{changed - began:.3f}")


def written(out, step, root, path, *command):
    """Time from the command to the last write into the file"""
    began = time.time()
    subprocess.run(command, check=True)
    size, grown = -1, began
    while time.time() - grown < QUIET or size <= 0:
        if time.time() - began > TIMEOUT:
            sys.exit(f"Timeout: {step}")
        new = os.path.getsize(path) if os.path.exists(path) else -1
        if new != size:
            size, grown = new, time.time()
        time.sleep(0.05)
    save(out, step, f"{os.stat(path).st_mtime - began:.3f}")


def reset(root):
    for pid in tree(int(root)):
        with open(f"/proc/{pid}/clear_refs", "w") as f:
            f.write("5")  # sets VmHWM to the current RSS


def memory(out, phase, root):
    pss = rss = peak = 0
    for pid in tree(int(root)):
        with open(f"/proc/{pid}/smaps_rollup") as f:
            values = dict(re.findall(r"^(\w+): +(\d+) kB", f.read(), re.M))
        with open(f"/proc/{pid}/status") as f:
            peak += int(re.search(r"VmHWM:\s+(\d+)", f.read())[1])
        pss += int(values["Pss"])
        rss += int(values["Rss"])
    save(out, f"{phase}_pss", f"{pss / 1024:.1f}")
    save(out, f"{phase}_rss", f"{rss / 1024:.1f}")
    save(out, f"{phase}_peak", f"{peak / 1024:.1f}")


def load(path):
    with open(path) as f:
        return {name: float(value) for name, value in (line.split("\t") for line in f)}


def total(run, names):
    return math.exp(statistics.fmean(math.log(run[name]) for name in names))


def spread(values):
    return (max(values) - min(values)) / 2 / statistics.median(values)


def report(root, *names):
    pg = os.environ.get("BENCH_SCENARIO") == "pg"
    speed = PG_SPEED if pg else SPEED
    runs = {name: [] for name in names}
    for name in names:
        number = 1
        while os.path.exists(f"{root}/{number}-{name}/result.tsv"):
            run = load(f"{root}/{number}-{name}/result.tsv")
            if pg:
                run.update({name: run[value] for name, value in (PG_MEMORY | PG_SHOWN).items()})
            else:
                run.update(idle=run["idle_pss"], query_memory=run["query_pss"], export_peak=run["export_peak"])
            runs[name].append(run)
            number += 1
    memory_names = list(PG_MEMORY) if pg else ["query_memory" if name == "query" else name for name in MEMORY]
    shown = memory_names + (list(PG_SHOWN) if pg else [])
    base = names[0]
    print(f"Runs of each variant: {len(runs[base])}. Median (from - to). Reference: {base}\n")
    for title, unit, steps in (("Speed", "s", speed), ("RAM", "MiB", shown)):
        print(f"| {title}, {unit} | " + " | ".join(names) + " |")
        print("|---|" + "---:|" * len(names))
        for step in steps:
            cells = []
            for name in names:
                values = [run[step] for run in runs[name]]
                digits = 2 if unit == "s" else 0
                cells.append(f"{statistics.median(values):.{digits}f} ({min(values):.{digits}f} - {max(values):.{digits}f})")
            print(f"| {step} | " + " | ".join(cells) + " |")
        print()
    for name in names[1:]:
        for title, steps in (("time", speed), ("RAM", memory_names)):
            old = [total(run, steps) for run in runs[base]]
            new = [total(run, steps) for run in runs[name]]
            change = statistics.median(new) / statistics.median(old) - 1
            noise = max(spread(old), spread(new))
            verdict = "not visible" if abs(change) <= noise else "less" if change < 0 else "MORE"
            print(f"{name} against {base}: {title} {change:+.1%}, spread {noise:.1%}: {verdict}")


if __name__ == "__main__":
    commands = {"data": data, "paint": paint, "written": written, "reset": reset, "memory": memory, "report": report}
    commands[sys.argv[1]](*sys.argv[2:])
