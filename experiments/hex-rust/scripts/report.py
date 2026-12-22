"""Prints a Markdown table from the JSON files of bench.sh. Usage: report.py <output directory>

Each value is the median over rounds, and one round is one separate JVM. "wins" counts the rounds
in which the encoder was faster than HexFormat in the same round.
"""
import json
import sys
from collections import defaultdict
from pathlib import Path
from statistics import median

cells = defaultdict(lambda: defaultdict(list))
for file in sorted(Path(sys.argv[1]).glob("*-*.json")):
    _, operation, encoder = file.stem.split("-")
    for run in json.loads(file.read_text()):
        metric = run["primaryMetric"]
        percentiles = metric["scorePercentiles"] if run["mode"] == "sample" else {}
        cells[operation, int(run["params"]["size"])][encoder].append({
            "mean": metric["score"],
            "p50": percentiles.get("50.0"),
            "p95": percentiles.get("95.0"),
            "alloc": run["secondaryMetrics"]["gc.alloc.rate.norm"]["score"],
        })

print("| Operation | Bytes | Encoder | mean, ns | min–max over rounds | p50, ns | p95, ns | MB/s | JVM bytes/op | vs HexFormat | wins |")
print("|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|")
for (operation, size), encoders in sorted(cells.items()):
    key = "p50" if operation == "export" else "mean"
    base = [r[key] for r in encoders["hexformat"]]
    for name in ("original", "hexformat", "table", "rust"):
        rounds = encoders[name]
        mean = [r["mean"] for r in rounds]
        text = lambda k: f"{median(r[k] for r in rounds):,.0f}" if rounds[0][k] else "—"
        change = median(r[key] for r in rounds) / median(base) - 1
        wins = sum(r[key] < b for r, b in zip(rounds, base))
        print(f"| {operation} | {size} | {name} | {median(mean):,.1f} | {min(mean):,.1f}–{max(mean):,.1f} | {text('p50')} | {text('p95')} "
              f"| {size / median(mean) * 1000:,.0f} | {text('alloc')} | {change:+.0%} | {'—' if name == 'hexformat' else f'{wins}/{len(rounds)}'} |")
