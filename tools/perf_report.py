#!/usr/bin/env python3
"""Summarize enforce-script-lsp JSONL performance logs.

Usage:
  tools/perf_report.py [--dir /var/logs/enforce-script-lsp] [files...]
                       [--last N] [--all]

Parses each run (one `lsp-*.jsonl` file) and prints a compact table:
startup phases, cache hit/miss, env builds/hits, document analysis timings,
and interactive request latency (p50/p95).
"""
import argparse
import glob
import json
import os
import statistics
from collections import defaultdict


def percentile(values, p):
    if not values:
        return None
    values = sorted(values)
    if len(values) == 1:
        return values[0]
    k = (len(values) - 1) * p
    f = int(k)
    c = min(f + 1, len(values) - 1)
    if f == c:
        return values[f]
    return values[f] + (values[c] - values[f]) * (k - f)


def fmt(v, digits=1):
    if v is None:
        return "-"
    if isinstance(v, bool):
        return "yes" if v else "no"
    if isinstance(v, float):
        return f"{v:.{digits}f}"
    return str(v)


def parse_run(path):
    events = []
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                events.append(json.loads(line))
            except ValueError:
                continue
    return events


def pick(events, name):
    return [e for e in events if e.get("event") == name]


def summarize(path):
    events = parse_run(path)
    summary = {
        "file": os.path.basename(path),
        "pid": next((e.get("pid") for e in events if "pid" in e), None),
        "mtime": os.path.getmtime(path),
    }
    ready = pick(events, "startup.ready")
    if ready:
        r = ready[-1]
        summary.update(
            total_ms=r.get("total_ms"),
            build_ms=r.get("build_ms"),
            reanalyze_ms=r.get("reanalyze_ms"),
            symbols=r.get("indexed_symbols"),
            env_builds=r.get("env_builds"),
            env_hits=r.get("env_hits"),
            rss_mb=r.get("rss_mb"),
        )

    ws_build = pick(events, "ws.build")
    if ws_build:
        summary["ws_build_ms"] = sum(e.get("total_ms", 0) for e in ws_build)
        summary["ws_build_count"] = len(ws_build)
    ws_derive = pick(events, "ws.derive")
    if ws_derive:
        summary["ws_derive_ms"] = sum(e.get("total_ms", 0) for e in ws_derive)

    cache_lookup = pick(events, "cache.lookup")
    cache_hit = pick(events, "cache.hit")
    cache_miss = pick(events, "cache.miss")
    cache_save = pick(events, "cache.save")
    cache_evict = pick(events, "cache.evict")
    if cache_lookup or cache_hit or cache_miss:
        summary["cache"] = "hit" if cache_hit else (
            "miss:" + str(cache_miss[-1].get("reason")) if cache_miss else "lookup"
        )
        if cache_hit:
            h = cache_hit[-1]
            summary["cache_load_ms"] = h.get("load_ms")
            summary["cache_bytes"] = h.get("bytes")
            summary["cache_fp_ms"] = h.get("fingerprint_ms")
        elif cache_miss:
            m = cache_miss[-1]
            summary["cache_fp_ms"] = m.get("fingerprint_ms")
            summary["cache_load_ms"] = m.get("load_ms")
        if cache_save:
            s = cache_save[-1]
            summary["cache_save_ms"] = (s.get("serialize_ms", 0) or 0) + (
                s.get("write_ms", 0) or 0
            )
            summary["cache_bytes"] = s.get("bytes")
        summary["cache_evicts"] = len(cache_evict)

    idx = pick(events, "idx.parse")
    if idx:
        p = idx[-1]
        summary.update(
            files=p.get("total_files"),
            parse_file_count=p.get("parse_file_count"),
            parse_attempts=p.get("parse_attempts"),
            dup_parses=p.get("duplicate_parses"),
            directive_skip=p.get("directive_scan_skipped_parses"),
            walk_ms=p.get("walk_ms"),
            parse_wall_ms=p.get("parse_wall_ms"),
            merge_ms=p.get("merge_ms"),
        )
    ident = pick(events, "idx.identities")
    if ident:
        i = ident[-1]
        summary["ident_ms"] = i.get("ms")
        summary["usages"] = i.get("usage_count")
        summary["by_identity_keys"] = i.get("by_identity_keys")

    doc = pick(events, "doc.analyze")
    if doc:
        env = [e.get("env_ms", 0) for e in doc if not e.get("layout")]
        sem = [e.get("semantic_ms", 0) for e in doc if not e.get("layout")]
        total = [e.get("total_ms", 0) for e in doc]
        hits = sum(1 for e in doc if e.get("env_cache_hit"))
        summary["doc_count"] = len(doc)
        summary["env_med_ms"] = statistics.median(env) if env else None
        summary["env_max_ms"] = max(env) if env else None
        summary["sem_med_ms"] = statistics.median(sem) if sem else None
        summary["doc_total_med_ms"] = statistics.median(total) if total else None
        summary["env_cache_hits"] = hits

    env_build = pick(events, "env.build")
    summary["env_build_events"] = len(env_build)
    if env_build:
        summary["env_build_ms"] = sum(e.get("ms", 0) for e in env_build)

    req = pick(events, "request")
    by_method = defaultdict(list)
    for e in req:
        by_method[e.get("method", "?")].append(e.get("ms", 0))
    summary["requests"] = {
        m: (len(v), percentile(v, 0.5), percentile(v, 0.95))
        for m, v in sorted(by_method.items())
    }
    return summary


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--dir", default="/var/logs/enforce-script-lsp")
    ap.add_argument("files", nargs="*")
    ap.add_argument("--last", type=int, default=10, help="show last N runs")
    ap.add_argument("--all", action="store_true", help="show all runs")
    args = ap.parse_args()

    files = list(args.files)
    if not files:
        files = glob.glob(os.path.join(os.path.expanduser(args.dir), "lsp-*.jsonl"))
    files.sort(key=lambda p: os.path.getmtime(p))
    if not args.all and args.last > 0:
        files = files[-args.last :]

    if not files:
        print("no log files found")
        return

    summaries = [summarize(p) for p in files]
    rows = []
    for s in summaries:
        rows.append(
            [
                s.get("file", "-"),
                fmt(s.get("total_ms")),
                fmt(s.get("build_ms")),
                fmt(s.get("reanalyze_ms")),
                fmt(s.get("cache")),
                fmt(s.get("cache_load_ms")),
                fmt(s.get("cache_bytes")),
                fmt(s.get("parse_wall_ms")),
                fmt(s.get("walk_ms")),
                fmt(s.get("merge_ms")),
                fmt(s.get("ident_ms")),
                fmt(s.get("usages")),
                fmt(s.get("env_med_ms")),
                fmt(s.get("env_builds")),
                fmt(s.get("env_hits")),
                fmt(s.get("rss_mb")),
                fmt(s.get("cache_save_ms")),
            ]
        )
    headers = [
        "run",
        "total_ms",
        "build_ms",
        "reanalyze",
        "cache",
        "load_ms",
        "bytes",
        "parse_wall",
        "walk_ms",
        "merge_ms",
        "ident_ms",
        "usages",
        "env_med",
        "env_bld",
        "env_hit",
        "rss_mb",
        "save_ms",
    ]
    widths = [
        max(len(str(h)), *(len(str(r[i])) for r in rows)) if rows else len(str(h))
        for i, h in enumerate(headers)
    ]
    print(" ".join(str(h).ljust(widths[i]) for i, h in enumerate(headers)))
    print(" ".join("-" * widths[i] for i in range(len(headers))))
    for r in rows:
        print(" ".join(str(r[i]).ljust(widths[i]) for i in range(len(headers))))

    # Aggregate request latency (p50/p95) across the selected runs.
    by_method = defaultdict(list)
    for s in summaries:
        for m, (count, p50, p95) in s.get("requests", {}).items():
            by_method[m].append((count, p50, p95))
    if by_method:
        print("\nInteractive requests (aggregated over selected runs):")
        for m in sorted(by_method):
            entries = by_method[m]
            total = sum(e[0] for e in entries)
            p50_values = [e[1] for e in entries if e[1] is not None]
            p95_values = [e[2] for e in entries if e[2] is not None]
            print(
                f"  {m:16s} n={total:5d}  p50≈{fmt(statistics.median(p50_values)) if p50_values else '-':>7} ms"
                f"  p95≈{fmt(statistics.median(p95_values)) if p95_values else '-':>7} ms"
            )


if __name__ == "__main__":
    main()
