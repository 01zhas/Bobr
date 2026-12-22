#!/usr/bin/env python3
"""Prints p50 and p95 of the times and the memory from results.tsv of stand.sh."""
import statistics
import sys
from collections import defaultdict

times, allocated, memory = defaultdict(list), {}, defaultdict(list)
for line in open(sys.argv[1]):
    fields = line.rstrip("\n").split("\t")
    if fields[0] in ("loaded", "peak"):
        memory[tuple(fields[1:4])].append((fields[0], int(fields[4]) / 1024))
    else:
        key = tuple(fields[:4])
        times[key] += map(float, fields[6:])
        allocated[key] = int(fields[5]) / 2**20
print("variant   rows   columns query     p50 ms    p95 ms  allocated MiB")
for key, values in sorted(times.items(), key=lambda item: (int(item[0][1]), int(item[0][2]), item[0][3], item[0][0])):
    values.sort()
    p95 = values[round(0.95 * (len(values) - 1))]
    print(f"{key[0]:9} {key[1]:>6} {key[2]:>3} {key[3]:6} {statistics.median(values):9.3f} {p95:9.3f} {allocated[key]:9.2f}")
print("\nprocess memory, MiB: median of the rounds")
for key, values in sorted(memory.items(), key=lambda item: (int(item[0][1]), int(item[0][2]), item[0][0])):
    median = {name: statistics.median(value for kind, value in values if kind == name) for name in ("loaded", "peak")}
    print(f"{key[0]:9} {key[1]:>6} {key[2]:>3} loaded {median['loaded']:7.0f} peak {median['peak']:7.0f}")
