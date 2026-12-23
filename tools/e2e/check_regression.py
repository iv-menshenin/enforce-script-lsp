#!/usr/bin/env python3
"""Old-vs-new diagnostics + performance regression check for enforce-script-lsp.

Runs batch ``diagnostics`` for every ``.c`` file under each repository root
(project + dependency graph loaded from ``.vscode/settings.json``), compares
diagnostics between two server binaries (or just measures one binary) and
reports wall/init/startup/env-build/analyze counts and peak RSS from the
server logs.

Examples:
  python3 tools/e2e/check_regression.py \
      --old-bin /tmp/old/enforce-script-lsp \
      --new-bin target/release/enforce-script-lsp \
      --root /home/devalio/dayz/Work/dayz-devaliada \
      --root /home/devalio/dayz/Work/botorama

  # Known, reviewed differences (e.g. botorama loadout missing requiredAddons):
  python3 tools/e2e/check_regression.py ... \
      --allow-added 'dmLoadoutApplier\\.c:84:'

Exit code: 0 when no unexpected added/removed diagnostics, 1 otherwise.
Only reads repositories; never writes into them (cache/logs go to --out).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
from collections import Counter
from pathlib import Path

DEFAULT_REPOS = [
    "/home/devalio/dayz/Work/dayz-devaliada",
    "/home/devalio/dayz/Work/dayz-devaliada-exp",
    "/home/devalio/dayz/Work/botorama",
    "/home/devalio/dayz/Work/@AutoCarMod",
]
SKIP_PARTS = {
    ".git",
    "deploy",
    "build",
    "Temp",
    "Keys",
    "node_modules",
    "Cache",
    "cache",
    ".opencode",
    "target",
}


def find_c_files(root: Path) -> list[Path]:
    files = []
    for path in root.rglob("*.c"):
        if any(part in SKIP_PARTS for part in path.parts):
            continue
        if path.is_file():
            files.append(path)
    return sorted(files)


def run_batch(
    lsp_query: Path,
    bin_path: Path,
    root: Path,
    profile: str,
    out_dir: Path,
    label: str,
    timeout: float,
) -> dict:
    run_dir = out_dir / label / f"{root.name}-{profile}"
    if run_dir.exists():
        shutil.rmtree(run_dir)
    run_dir.mkdir(parents=True, exist_ok=True)
    files = find_c_files(root)
    requests = run_dir / "requests.jsonl"
    with requests.open("w", encoding="utf-8") as fh:
        for idx, path in enumerate(files):
            fh.write(
                json.dumps(
                    {"id": idx, "cmd": "diagnostics", "file": str(path)},
                    ensure_ascii=False,
                )
                + "\n"
            )

    log_dir = run_dir / "logs"
    cache_dir = out_dir / f"cache-{label}"
    log_dir.mkdir(parents=True, exist_ok=True)
    cache_dir.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["ENF_LSP_BIN"] = str(bin_path)
    env["XDG_CACHE_HOME"] = str(cache_dir)
    env["ENFORCE_LSP_LOG_DIR"] = str(log_dir)
    stdout_path = run_dir / "responses.jsonl"
    stderr_path = run_dir / "stderr.txt"
    start = time.monotonic()
    with requests.open("rb") as stdin, stdout_path.open("wb") as stdout, stderr_path.open(
        "wb"
    ) as stderr:
        proc = subprocess.run(
            [
                sys.executable,
                str(lsp_query),
                "--root",
                str(root),
                "--profile",
                profile,
                "--batch-jsonl",
            ],
            stdin=stdin,
            stdout=stdout,
            stderr=stderr,
            env=env,
            timeout=timeout,
            check=False,
        )
    wall = round(time.monotonic() - start, 2)

    by_id: dict[int, str] = {i: str(p) for i, p in enumerate(files)}
    diagnostics: Counter = Counter()
    errors = 0
    if stdout_path.exists():
        for line in stdout_path.read_text(encoding="utf-8", errors="replace").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                resp = json.loads(line)
            except json.JSONDecodeError:
                errors += 1
                continue
            if not resp.get("ok", False):
                errors += 1
                continue
            req_id = resp.get("id")
            file_path = by_id.get(req_id, "")
            if file_path:
                try:
                    rel = str(Path(file_path).resolve().relative_to(root.resolve()))
                except ValueError:
                    rel = file_path
            else:
                rel = ""
            for diag in resp.get("result") or []:
                rng = diag.get("range") or {}
                start_pos = rng.get("start") or {}
                line_no = int(start_pos.get("line", -1)) + 1
                col_no = int(start_pos.get("character", -1)) + 1
                code = diag.get("code")
                if isinstance(code, dict):
                    code = code.get("value")
                diagnostics[
                    (
                        rel,
                        line_no,
                        col_no,
                        diag.get("severity"),
                        diag.get("message", ""),
                        str(code) if code is not None else "",
                        diag.get("source", ""),
                    )
                ] += 1

    stats = {
        "files": len(files),
        "diagnostics": sum(diagnostics.values()),
        "unique": len(diagnostics),
        "errors": errors,
        "returncode": proc.returncode,
        "wall_s": wall,
        "init_ms": None,
        "startup_ms": None,
        "env_builds": 0,
        "env_base_builds": 0,
        "analyze": 0,
        "rss_mb": None,
    }
    for log_file in sorted(log_dir.glob("*.jsonl")):
        for line in log_file.read_text(encoding="utf-8", errors="replace").splitlines():
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                continue
            name = event.get("event")
            if name == "init.total" and stats["init_ms"] is None:
                stats["init_ms"] = round(float(event.get("ms", 0.0)), 1)
            elif name == "startup.ready" and stats["startup_ms"] is None:
                stats["startup_ms"] = round(float(event.get("total_ms", 0.0)), 1)
                rss = event.get("rss_mb")
                if isinstance(rss, (int, float)):
                    stats["rss_mb"] = round(float(rss), 1)
            elif name == "env.build":
                stats["env_builds"] += 1
                if event.get("base"):
                    stats["env_base_builds"] += 1
            elif name == "doc.analyze":
                stats["analyze"] += 1
    return {
        "root": str(root),
        "profile": profile,
        "diagnostics": diagnostics,
        "errors": errors,
        "stats": stats,
        "stderr_tail": stderr_path.read_text(encoding="utf-8", errors="replace")[-2000:]
        if stderr_path.exists()
        else "",
    }


def diag_text(key: tuple) -> str:
    rel, line, col, severity, message, code, _source = key
    sev = {1: "ERROR", 2: "WARN", 3: "INFO", 4: "HINT"}.get(severity, str(severity))
    code_part = f" [{code}]" if code else ""
    return f"{rel}:{line}:{col}: {sev}{code_part} {message}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--old-bin", type=Path, help="Old enforce-script-lsp binary for diff")
    parser.add_argument(
        "--new-bin",
        type=Path,
        default=Path(os.environ.get("ENF_LSP_BIN", "/opt/enf-lsp/enforce-script-lsp")),
        help="New enforce-script-lsp binary (default: ENF_LSP_BIN or /opt/enf-lsp/enforce-script-lsp)",
    )
    parser.add_argument(
        "--lsp-query",
        type=Path,
        default=Path(__file__).resolve().parent.parent / "lsp_query.py",
        help="Path to lsp_query.py (default: tools/lsp_query.py)",
    )
    parser.add_argument("--root", action="append", type=Path, help="Repository root (repeatable)")
    parser.add_argument("--profiles", default="client,server", help="Comma-separated profiles")
    parser.add_argument(
        "--out",
        type=Path,
        default=Path("/tmp/opencode/e2e-regression"),
        help="Output directory for requests/responses/logs/summary",
    )
    parser.add_argument("--timeout", type=float, default=900.0, help="Timeout per batch run (s)")
    parser.add_argument(
        "--allow-added",
        action="append",
        default=[],
        metavar="REGEX",
        help="Regex matching known/reviewed added diagnostics (repeatable)",
    )
    parser.add_argument(
        "--allow-removed",
        action="append",
        default=[],
        metavar="REGEX",
        help="Regex matching reviewed removed diagnostics (repeatable)",
    )
    args = parser.parse_args()

    roots = args.root or [Path(r) for r in DEFAULT_REPOS if Path(r).is_dir()]
    if not roots:
        print("error: no repository roots found; pass --root", file=sys.stderr)
        return 2
    if not args.lsp_query.is_file():
        print(f"error: lsp_query.py not found: {args.lsp_query}", file=sys.stderr)
        return 2
    if not args.new_bin.is_file():
        print(f"error: new binary not found: {args.new_bin}", file=sys.stderr)
        return 2
    old_bin = args.old_bin if args.old_bin and args.old_bin.is_file() else None
    if args.old_bin and not old_bin:
        print(f"warning: old binary not found, running new only: {args.old_bin}", file=sys.stderr)

    profiles = [p.strip() for p in args.profiles.split(",") if p.strip()]
    args.out.mkdir(parents=True, exist_ok=True)
    allow_added = [re.compile(p) for p in args.allow_added]
    allow_removed = [re.compile(p) for p in args.allow_removed]

    summary = {"runs": [], "failures": []}
    failures = 0
    print(
        f"{'run':38} {'files':>5} {'new':>5} {'add':>4} {'rem':>4} "
        f"{'wall_s':>7} {'init_ms':>8} {'startup':>8} {'env':>5} {'an':>4} {'rss':>6}"
    )
    for root in roots:
        for profile in profiles:
            new_res = run_batch(args.lsp_query, args.new_bin, root, profile, args.out, "new", args.timeout)
            old_res = (
                run_batch(args.lsp_query, old_bin, root, profile, args.out, "old", args.timeout)
                if old_bin
                else None
            )
            new_diags = new_res["diagnostics"]
            added = []
            removed = []
            allowed_added = 0
            allowed_removed = 0
            if old_res is not None:
                old_diags = old_res["diagnostics"]
                for key, count in (new_diags - old_diags).items():
                    text = diag_text(key)
                    matched = sum(1 for rx in allow_added if rx.search(text))
                    if matched:
                        allowed_added += matched
                    else:
                        added.extend([text] * count)
                for key, count in (old_diags - new_diags).items():
                    text = diag_text(key)
                    matched = sum(1 for rx in allow_removed if rx.search(text))
                    if matched:
                        allowed_removed += matched
                    else:
                        removed.extend([text] * count)
            run_failed = bool(added or removed or new_res["errors"] or new_res["stats"]["returncode"])
            if run_failed:
                failures += 1
            st = new_res["stats"]
            label = f"{root.name}/{profile}"
            print(
                f"{label:38} {st['files']:>5} {new_diags.total():>5} {len(added):>4} {len(removed):>4} "
                f"{st['wall_s']:>7.2f} {str(st['init_ms'] or '-'):>8} {str(st['startup_ms'] or '-'):>8} "
                f"{st['env_builds']:>5} {st['analyze']:>4} {str(st['rss_mb'] or '-'):>6}"
            )
            if old_res is not None and old_res["stats"]["wall_s"]:
                print(
                    f"  old wall {old_res['stats']['wall_s']:.2f}s (x{st['wall_s'] / old_res['stats']['wall_s']:.2f}), "
                    f"added={len(added)} removed={len(removed)} "
                    f"allowed_added={allowed_added} allowed_removed={allowed_removed}"
                )
            if new_res["errors"]:
                print(f"  errors: {new_res['errors']} failed batch lines")
                failures += 1
            if added:
                print("  ADDED diagnostics:")
                for text in sorted(added):
                    print(f"    + {text}")
            if removed:
                print("  REMOVED diagnostics:")
                for text in sorted(removed):
                    print(f"    - {text}")
            summary["runs"].append(
                {
                    "root": str(root),
                    "profile": profile,
                    "new": st,
                    "old": old_res["stats"] if old_res else None,
                    "added": sorted(added),
                    "removed": sorted(removed),
                    "allowed_added": allowed_added,
                    "allowed_removed": allowed_removed,
                }
            )
            if run_failed:
                failures += 1
            if run_failed and new_res["stderr_tail"].strip():
                print("  stderr tail:\n" + "\n".join("    " + l for l in new_res["stderr_tail"].splitlines()[-5:]))

    summary_path = args.out / "summary.json"
    summary_path.write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"summary: {summary_path}")
    if failures:
        print(f"RESULT: FAIL ({failures} run(s) with unexpected diagnostics/errors)")
        return 1
    print("RESULT: PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
