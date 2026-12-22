#!/usr/bin/env python3
"""Prints p50 and p95 of the times and the memory from results.tsv of stand.sh."""
import statistics
import sys
from collections import defaultdict

times, allocated, memory = defaultdict(list), {}, defaultdict(list)
for line in open(sys.argv[1]):
    fields = line.rstrip("\n").split("\t")
    if fields[0] in ("loaded", "peak"):
        memory[fields[1], int(fields[2]), int(fields[3])].append((fields[0], int(fields[4]) / 1024))
    else:
        key = fields[0], int(fields[1]), int(fields[2])
        times[key] += map(float, fields[4:])
        allocated[key] = int(fields[3]) / 2**20
print("variant   rows keys     p50 ms    p95 ms  allocated MiB  loaded MiB  peak MiB")
for key in sorted(times, key=lambda key: (key[1], key[2], key[0])):
    values = sorted(times[key])
    loaded, peak = (statistics.median(v for kind, v in memory[key] if kind == name) for name in ("loaded", "peak"))
    print(f"{key[0]:7} {key[1]:>6} {key[2]:>4} {statistics.median(values):10.3f} {values[round(0.95 * (len(values) - 1))]:9.3f}"
          f" {allocated[key]:14.2f} {loaded:11.0f} {peak:9.0f}")
