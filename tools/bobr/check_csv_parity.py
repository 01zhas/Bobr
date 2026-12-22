#!/usr/bin/env python3
"""Data and byte comparison for docs/bobr/qa/csv-parity.md. Needs only the standard library.

    check_csv_parity.py generate DIR          creates parity.db, cases.tsv and the expected CSV files in DIR
    check_csv_parity.py compare LEFT RIGHT    exit code 1 and the first difference if the files are not equal
    check_csv_parity.py rows FILE             checks that a canceled export of the table huge has only whole rows

Expected files do not depend on the code of Bobr: each value is written here next to its CSV text.
"""
import sqlite3
import sys
from pathlib import Path

# The limits of CsvBlock.java
MAX_CHARS = 128 * 1024
MAX_CELLS = 32 * 1024

CHUNK = 1 << 20
APPENDED_TO = b"existing line\n"

# (value, its text in CSV)
SPECIAL = [
    ("\U0001F600", "\U0001F600"),
    ('say "hi"', '"say ""hi"""'),
    ("line 1\nline 2", '"line 1\nline 2"'),
    ("=1+1", "'=1+1"),
    ("a,b", '"a,b"'),
]


def units(text):
    """Length in Java characters."""
    return len(text.encode("utf-16-le")) // 2


def cells_table(count):
    return [("ab", "ab")] * (count - len(SPECIAL)) + SPECIAL


def chars_table(count):
    rest = count - sum(units(value) for value, _ in SPECIAL)
    lengths = [100] * (rest // 100) + [rest % 100] * (rest % 100 > 0)
    return [("x" * length, "x" * length) for length in lengths] + SPECIAL


def large_values():
    """A block that is not full, a value that needs a whole block, a value that needs more, and a new block."""
    tail = '\U0001F600"\n,'
    quoted_tail = '\U0001F600""\n,'
    rows = [("before", "before")]
    for length in (MAX_CHARS, MAX_CHARS + 1):
        filler = "=" + "x" * (length - 1 - units(tail))
        rows.append((filler + tail, "\"'" + filler + quoted_tail + '"'))
    return rows + SPECIAL


def tables():
    result = {}
    for name, delta in (("minus1", -1), ("exact", 0), ("plus1", 1)):
        result["cells_" + name] = [(row,) for row in cells_table(MAX_CELLS + delta)]
        result["chars_" + name] = [(row,) for row in chars_table(MAX_CHARS + delta)]
    result["large"] = [(row,) for row in large_values()]
    # The limit of cells is not a multiple of 3, so blocks end inside of rows. NULL is empty in CSV
    result["wide"] = [(SPECIAL[i % 5], (None, ""), ("ab", "ab")) for i in range(MAX_CELLS // 3 + 100)]
    return result


def expected(rows, columns, header, delimiter):
    head = ",".join(f'"{column}"' for column in columns) + delimiter
    body = "".join(",".join(text for _, text in row) + delimiter for row in rows)
    return (head * (header in ("top", "both")) + body + head * (header in ("bottom", "both"))).encode("utf-8")


def generate(directory):
    (directory / "expected").mkdir()
    data = tables()
    cases = [(name, name, "top", "\\n", "PATCHNAME") for name in data]
    # Larger than the disk of 1 MiB in csv-parity.sh
    data["big"] = [(row,) for row in chars_table(16 * MAX_CHARS)]
    cases += [
        ("bottom", "chars_plus1", "bottom", "\\n", "PATCHNAME"),
        ("both_crlf", "cells_plus1", "both", "\\r\\n", "PATCHNAME"),
        ("append", "chars_plus1", "top", "\\n", "APPEND"),
        ("big", "big", "top", "\\n", "PATCHNAME"),
    ]
    with sqlite3.connect(directory / "parity.db") as database:
        for name, rows in data.items():
            columns = [f"c{i}" for i in range(len(rows[0]))]
            database.execute(f"CREATE TABLE {name} (id INTEGER PRIMARY KEY, {' TEXT, '.join(columns)} TEXT)")
            database.executemany(
                f"INSERT INTO {name} ({', '.join(columns)}) VALUES ({', '.join('?' * len(columns))})",
                ([value for value, _ in row] for row in rows))
    lines = []
    for case, table, header, delimiter, conflict in cases:
        columns = [f"c{i}" for i in range(len(data[table][0]))]
        ends = {"\\n": "\n", "\\r\\n": "\r\n"}[delimiter]
        if conflict == "APPEND":
            # The header is not repeated in an existing file
            content = APPENDED_TO + expected(data[table], columns, "none", ends)
        else:
            content = expected(data[table], columns, header, ends)
        (directory / "expected" / (case + ".csv")).write_bytes(content)
        lines.append("\t".join((case, table, ", ".join(columns), header, delimiter, conflict)) + "\n")
    (directory / "cases.tsv").write_text("".join(lines))
    (directory / "appended_to.csv").write_bytes(APPENDED_TO)


def compare(left, right):
    """Returns None or a text about the first difference. Files are read in parts and not converted."""
    offset = 0
    quotes = 0
    record = 1
    with open(left, "rb") as a, open(right, "rb") as b:
        while True:
            x, y = a.read(CHUNK), b.read(CHUNK)
            size = min(len(x), len(y))
            position = size if x[:size] == y[:size] else next(i for i in range(size) if x[i] != y[i])
            # Records are counted by line feeds outside of quotes. The header on top is record 1
            for part in x[:position].split(b"\n")[:-1]:
                quotes += part.count(b'"')
                record += quotes % 2 == 0
            quotes += x[:position].rpartition(b"\n")[2].count(b'"')
            offset += position
            if position < size or len(x) != len(y):
                return (f"{left} and {right} differ at byte {offset}, record {record}: "
                        f"{x[position:position + 20]!r} and {y[position:position + 20]!r}, "
                        f"sizes {Path(left).stat().st_size} and {Path(right).stat().st_size}")
            if not x:
                return None


def check_rows(path):
    """The rows are written by the export of the table huge in csv-parity.sh."""
    count = 0
    with open(path, "rb") as file:
        header = file.readline()
        if header != b'"id","c0","c1"\n':
            sys.exit(f"{path}: wrong header {header!r}")
        for count, line in enumerate(file, 1):
            if line != b'%d,"say ""hi"" %d","text, %d"\n' % (count, count, count):
                sys.exit(f"{path}: wrong row {count}: {line!r}")
    print(f"{path}: {count} whole rows and no footer")


def main(arguments):
    if len(arguments) == 2 and arguments[0] == "generate":
        generate(Path(arguments[1]))
    elif len(arguments) == 3 and arguments[0] == "compare":
        difference = compare(arguments[1], arguments[2])
        if difference:
            sys.exit(difference)
    elif len(arguments) == 2 and arguments[0] == "rows":
        check_rows(arguments[1])
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv[1:])
