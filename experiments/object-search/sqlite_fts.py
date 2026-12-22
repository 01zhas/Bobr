"""The same names in SQLite FTS5 with trigrams, in memory, for comparison with `search_bench`.

python3 -I sqlite_fts.py names.txt
"""

import sqlite3
import sys
import time


def memory(field):
    with open("/proc/self/status") as status:
        return next(int(line.split()[1]) for line in status if line.startswith(field))


with open(sys.argv[1]) as file:
    names = file.read().split()
before = memory("VmRSS:")
start = time.perf_counter()
db = sqlite3.connect(":memory:")
db.execute("create virtual table o using fts5(name, tokenize='trigram')")
db.executemany("insert into o(name) values (?)", ((name,) for name in names))
db.commit()
built = (time.perf_counter() - start) * 1000
print(f"SQLite {sqlite3.sqlite_version}: objects {len(names)}, build {built:.0f} ms, "
      f"RSS +{memory('VmRSS:') - before} KiB, peak {memory('VmHWM:')} KiB")

# the trigram index answers queries of three characters and more; a shorter one scans
for query in ["t_rhub_report_9", "rhub", "report_4", "r", "absent"]:
    if len(query) >= 3:
        where, argument = "o match ?", f'"{query}"'
    else:
        where, argument = "name like ?", f"%{query}%"
    order = "order by lower(name) <> ?, instr(lower(name), ?) <> 1, length(name), name limit 50"
    times = []
    for _ in range(200):
        start = time.perf_counter()
        total = db.execute(f"select count(*) from o where {where}", (argument,)).fetchone()[0]
        db.execute(f"select name from o where {where} {order}", (argument, query, query)).fetchall()
        times.append((time.perf_counter() - start) * 1000)
    times.sort()
    print(f"search {query!r}: {total} matches, p50 {times[100]:.2f} ms, p95 {times[190]:.2f} ms")

times = []
for _ in range(200):
    start = time.perf_counter()
    row = db.execute("insert into o(name) values ('T_new')").lastrowid
    db.execute("delete from o where rowid = ?", (row,))
    db.commit()
    times.append((time.perf_counter() - start) * 1000)
times.sort()
print(f"add and remove one object: p50 {times[100]:.3f} ms, p95 {times[190]:.3f} ms")
