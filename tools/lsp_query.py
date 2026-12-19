#!/usr/bin/env python3
"""Query the Enforce Script LSP for diagnostics, navigation, or references.

Usage:
  lsp_query.py diagnostics <file> [--root DIR]
  lsp_query.py goto <file> <line> <col> [--root DIR]
  lsp_query.py hover <file> <line> <col> [--root DIR]
  lsp_query.py references <file> <line> <col> [--root DIR]

`line`/`col` are 1-based. Without `--root`, the workspace root is detected
automatically from the target file: the nearest enclosing git repository root,
otherwise the nearest directory containing `config.cpp`, otherwise the current
directory. Goto/hover/diagnostics therefore work for any Enforce Script project
without a hard-coded workspace path.

Workspace settings are read from `<root>/.vscode/settings.json`
(`enforceScriptLsp.dependencyRoots`, `defaultDefines`, `serverDefines`,
`clientDefines`, `activeProfile`). CLI `--define NAME` adds preprocessor defines
for the current query; `--profile server|client` switches the active defines
profile, and `--server-define NAME` / `--server-defines A,B` provide the server
define set for this query.
"""
import argparse
import json
import os
import queue
import re
import subprocess
import sys
import threading
import time
from pathlib import Path

BIN = os.environ.get("ENF_LSP_BIN", "/opt/enf-lsp/enforce-script-lsp")
VANILLA_ROOT = (
    "/mnt/deep-space/Steam/steamapps/compatdata/830640/pfx/drive_c/users/"
    "steamuser/Documents/DayZ Projects/scripts"
)
EXPANSION_ROOT = "/home/devalio/dayz/Work/DayZ-Expansion-Scripts"
DEFAULT_DEPS = [VANILLA_ROOT, EXPANSION_ROOT]
DEFAULT_DEFINES = ["FEATURE_NETWORK_RECONCILIATION"]

SEVERITY = {1: "ERROR", 2: "WARN", 3: "INFO", 4: "HINT"}


def strip_jsonc(text):
    """Remove // and /* */ comments and trailing commas from a JSONC file."""
    out = []
    i = 0
    in_string = False
    escaped = False
    while i < len(text):
        c = text[i]
        if in_string:
            out.append(c)
            if escaped:
                escaped = False
            elif c == "\\":
                escaped = True
            elif c == '"':
                in_string = False
            i += 1
            continue
        if c == '"':
            in_string = True
            out.append(c)
            i += 1
        elif c == "/" and i + 1 < len(text) and text[i + 1] == "/":
            i += 2
            while i < len(text) and text[i] not in "\r\n":
                i += 1
        elif c == "/" and i + 1 < len(text) and text[i + 1] == "*":
            i += 2
            while i + 1 < len(text) and not (text[i] == "*" and text[i + 1] == "/"):
                i += 1
            i = min(i + 2, len(text))
        else:
            out.append(c)
            i += 1
    cleaned = "".join(out)
    return re.sub(r",\s*([}\]])", r"\1", cleaned)


def resolve_root(file_path, root_arg, verbose=False):
    """Pick the workspace root for a query."""
    if root_arg:
        root = Path(root_arg).expanduser().resolve()
        if not root.is_dir():
            sys.exit(f"lsp_query: --root is not a directory: {root}")
        return root

    target = Path(file_path).expanduser().resolve()
    start = target.parent

    # 1. Nearest enclosing git repository (the usual workspace root for a mod
    #    or a monorepo containing several mods).
    for directory in (start, *start.parents):
        if (directory / ".git").exists():
            if verbose:
                print(f"lsp_query: root={directory} (git repository)", file=sys.stderr)
            return directory

    # 2. Nearest directory with a config.cpp (a standalone mod/PBO root).
    for directory in (start, *start.parents):
        if (directory / "config.cpp").is_file():
            if verbose:
                print(f"lsp_query: root={directory} (nearest config.cpp)", file=sys.stderr)
            return directory

    # 3. Current working directory as a final fallback.
    root = Path.cwd().resolve()
    if verbose:
        print(f"lsp_query: root={root} (current directory fallback)", file=sys.stderr)
    return root


def load_settings(root):
    """Read `enforceScriptLsp.*` settings from <root>/.vscode/settings.json."""
    settings_path = root / ".vscode" / "settings.json"
    if not settings_path.is_file():
        return {}
    try:
        text = settings_path.read_text(encoding="utf-8", errors="replace")
        data = json.loads(strip_jsonc(text))
        return data if isinstance(data, dict) else {}
    except Exception as exc:
        print(f"lsp_query: warning: cannot read {settings_path}: {exc}", file=sys.stderr)
        return {}


def _as_path_list(value, root):
    if not isinstance(value, list):
        return None
    result = []
    for item in value:
        if not isinstance(item, str) or not item.strip():
            continue
        path = Path(item).expanduser()
        if not path.is_absolute():
            path = root / path
        result.append(str(path))
    return result


def _name_list(value):
    if not isinstance(value, list):
        return None
    return [str(v) for v in value if isinstance(v, str) and v.strip()]


def _parse_define_list(text):
    return [part for part in re.split(r"[,\s]+", text or "") if part]


def query_config(
    root,
    settings,
    extra_defines,
    profile_override=None,
    extra_server_defines=None,
    lint_max_concat=None,
    lint_max_logical=None,
    verbose=False,
):
    """Resolve dependency roots and defines profiles for this query."""
    deps = _as_path_list(settings.get("enforceScriptLsp.dependencyRoots"), root)
    if deps is None:
        deps = list(DEFAULT_DEPS)

    defines = _name_list(settings.get("enforceScriptLsp.defaultDefines"))
    if defines is None:
        defines = list(DEFAULT_DEFINES)
    for name in extra_defines or []:
        if name not in defines:
            defines.append(name)

    server_defines = _name_list(settings.get("enforceScriptLsp.serverDefines"))
    if server_defines is None:
        server_defines = ["SERVER"]
    client_defines = _name_list(settings.get("enforceScriptLsp.clientDefines"))
    if client_defines is None:
        client_defines = []

    for raw in extra_server_defines or []:
        for name in _parse_define_list(raw):
            if name not in server_defines:
                server_defines.append(name)

    profile = profile_override
    if not profile:
        configured = settings.get("enforceScriptLsp.activeProfile")
        profile = configured if configured in ("client", "server") else "client"

    lint_config = {}
    for cli_value, setting_key, out_key in (
        (lint_max_concat, "enforceScriptLsp.lintMaxConcat", "lintMaxConcat"),
        (lint_max_logical, "enforceScriptLsp.lintMaxLogical", "lintMaxLogical"),
    ):
        value = cli_value
        if value is None:
            configured = settings.get(setting_key)
            if isinstance(configured, (int, float)):
                value = int(configured)
        if value is not None:
            lint_config[out_key] = value

    if verbose:
        print(f"lsp_query: root={root}", file=sys.stderr)
        print(f"lsp_query: dependencyRoots={deps}", file=sys.stderr)
        print(f"lsp_query: defaultDefines={defines}", file=sys.stderr)
        print(f"lsp_query: activeProfile={profile}", file=sys.stderr)
        print(f"lsp_query: serverDefines={server_defines}", file=sys.stderr)
        print(f"lsp_query: clientDefines={client_defines}", file=sys.stderr)
        if lint_config:
            print(f"lsp_query: lint={lint_config}", file=sys.stderr)
    return deps, defines, profile, server_defines, client_defines, lint_config


def start():
    p = subprocess.Popen(
        [BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
    )
    q = queue.Queue()

    def reader():
        data = b""
        while True:
            c = p.stdout.read(1)
            if not c:
                break
            data += c
            while b"\r\n\r\n" in data:
                header, rest = data.split(b"\r\n\r\n", 1)
                m = re.search(b"content-length: *(\\d+)", header, re.I)
                if not m:
                    data = rest
                    continue
                n = int(m.group(1))
                if len(rest) < n:
                    break
                body = rest[:n]
                data = rest[n:]
                try:
                    q.put(json.loads(body))
                except (ValueError, TypeError):
                    pass
        q.put(None)

    threading.Thread(target=reader, daemon=True).start()
    return p, q


def send(p, obj):
    body = json.dumps(obj).encode()
    p.stdin.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    p.stdin.flush()


def next_msg(q, timeout):
    try:
        return q.get(timeout=timeout)
    except queue.Empty:
        return None


def open_file(
    p,
    q,
    root,
    path,
    deps,
    defines,
    profile,
    server_defines,
    client_defines,
    lint_config=None,
    index_dependency_usages=False,
    cache_enabled=True,
):
    with open(path, encoding="utf-8", errors="replace") as f:
        text = f.read()
    uri = Path(path).resolve().as_uri()
    send(
        p,
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "rootUri": root.as_uri(),
                "capabilities": {},
                "initializationOptions": {
                    "dependencyRoots": deps,
                    "defaultDefines": defines,
                    "activeProfile": profile,
                    "serverDefines": server_defines,
                    "clientDefines": client_defines,
                    "indexDependencyUsages": index_dependency_usages,
                    "cacheEnabled": cache_enabled,
                    **(lint_config or {}),
                },
            },
        },
    )
    # Initialize response.
    next_msg(q, 10.0)
    send(p, {"jsonrpc": "2.0", "method": "initialized", "params": {}})
    # Wait for the (async) index build to finish, so didOpen analysis runs with
    # the cross-file index and doesn't emit false "undefined" diagnostics.
    wait_index(q)
    send(
        p,
        {
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": uri,
                    "languageId": "enforcescript",
                    "version": 1,
                    "text": text,
                }
            },
        },
    )
    return uri


def wait_index(q, timeout=90.0):
    """Wait until the server logs 'indexed symbols' (the index build finished)."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        m = next_msg(q, 1.0)
        if m is None:
            continue
        if (
            m.get("method") == "window/logMessage"
            and "indexed symbols" in m["params"]["message"]
        ):
            return True
    return False


def request(p, q, msg_id, method, params, timeout=60.0):
    send(p, {"jsonrpc": "2.0", "id": msg_id, "method": method, "params": params})
    deadline = time.time() + timeout
    while time.time() < deadline:
        m = next_msg(q, 1.0)
        if m is None:
            # No message within 1s — the server may still be busy (e.g. building
            # the index synchronously in `initialized`). Keep waiting until the
            # deadline instead of giving up on the first quiet second.
            continue
        if m.get("id") == msg_id:
            return m.get("result")
    return None


def wait_diagnostics(q, timeout=60.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        m = next_msg(q, 1.0)
        if m is None:
            # No message within 1s — the server may still be building the index.
            # Keep waiting until the deadline.
            continue
        if m.get("method") == "textDocument/publishDiagnostics":
            return m["params"]["diagnostics"]
    return []


def cmd_diagnostics(q):
    diags = wait_diagnostics(q)
    errors = warnings = 0
    for d in sorted(diags, key=lambda d: d["range"]["start"]["line"]):
        line = d["range"]["start"]["line"] + 1
        sev = d.get("severity")
        if sev == 1:
            errors += 1
        elif sev == 2:
            warnings += 1
        print(f"{SEVERITY.get(sev, '?'):5} {line:>5}: {d['message']}")
    print(f"--- {errors} errors, {warnings} warnings, {len(diags)} total ---")


def cmd_goto(p, q, uri, line, col):
    pos = {"line": line - 1, "character": col - 1}
    res = request(p, q, 2, "textDocument/definition",
                  {"textDocument": {"uri": uri}, "position": pos})
    if res and res.get("uri"):
        r = res["range"]["start"]
        print(f"{res['uri']}:{r['line'] + 1}:{r['character'] + 1}")
    else:
        print("(no definition found)")


def cmd_hover(p, q, uri, line, col):
    pos = {"line": line - 1, "character": col - 1}
    res = request(p, q, 3, "textDocument/hover",
                  {"textDocument": {"uri": uri}, "position": pos})
    if res and "contents" in res:
        c = res["contents"]
        if isinstance(c, dict):
            print(c.get("value", str(c)))
        else:
            print(c)
    else:
        print("(no hover info)")


def cmd_references(p, q, uri, line, col):
    pos = {"line": line - 1, "character": col - 1}
    res = request(p, q, 4, "textDocument/references",
                  {"textDocument": {"uri": uri}, "position": pos,
                   "context": {"includeDeclaration": True}})
    if res:
        for loc in res:
            r = loc["range"]["start"]
            print(f"{loc['uri']}:{r['line'] + 1}:{r['character'] + 1}")
        print(f"--- {len(res)} references ---")
    else:
        print("(no references found)")


def normalize_argv(argv):
    """Allow common options both before and after the subcommand."""
    value_flags = (
        "--root",
        "--define",
        "--profile",
        "--server-define",
        "--server-defines",
        "--max-concat",
        "--max-logical",
    )
    front = []
    rest = []
    i = 0
    while i < len(argv):
        arg = argv[i]
        if arg in ("--verbose", "--index-dependency-usages", "--no-cache"):
            front.append(arg)
            i += 1
        elif arg in value_flags:
            if i + 1 >= len(argv):
                rest.append(arg)
                i += 1
            else:
                front.extend([arg, argv[i + 1]])
                i += 2
        elif any(arg.startswith(flag + "=") for flag in value_flags):
            front.append(arg)
            i += 1
        else:
            rest.append(arg)
            i += 1
    return front + rest


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--root",
        default=None,
        help="workspace root directory (default: auto-detect from the target file)",
    )
    parser.add_argument(
        "--define",
        action="append",
        default=[],
        metavar="NAME",
        help="extra preprocessor define (repeatable)",
    )
    parser.add_argument(
        "--profile",
        choices=("client", "server"),
        default=None,
        help="active defines profile (default: .vscode setting or client)",
    )
    parser.add_argument(
        "--server-define",
        action="append",
        default=[],
        metavar="NAME",
        help="extra define for the server profile (repeatable)",
    )
    parser.add_argument(
        "--server-defines",
        action="append",
        default=[],
        metavar="A,B",
        help="comma/space-separated defines for the server profile (repeatable)",
    )
    parser.add_argument(
        "--max-concat",
        type=int,
        default=None,
        metavar="N",
        help="override lint max '+' chain operators (default from settings/LSP)",
    )
    parser.add_argument(
        "--max-logical",
        type=int,
        default=None,
        metavar="N",
        help="override lint max '||'/'&&' chain operators",
    )
    parser.add_argument(
        "--verbose",
        action="store_true",
        help="print resolved root/settings/profiles to stderr",
    )
    parser.add_argument(
        "--index-dependency-usages",
        action="store_true",
        help="collect find-references usages inside dependency roots (slower, more memory)",
    )
    parser.add_argument(
        "--no-cache",
        action="store_true",
        help="disable the persistent dependency-index snapshot cache",
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    d = sub.add_parser("diagnostics", help="print diagnostics for a file")
    d.add_argument("file")

    g = sub.add_parser("goto", help="go-to-definition at a position")
    g.add_argument("file")
    g.add_argument("line", type=int)
    g.add_argument("col", type=int)

    h = sub.add_parser("hover", help="hover info at a position")
    h.add_argument("file")
    h.add_argument("line", type=int)
    h.add_argument("col", type=int)

    r = sub.add_parser("references", help="find references at a position")
    r.add_argument("file")
    r.add_argument("line", type=int)
    r.add_argument("col", type=int)

    args = parser.parse_args(normalize_argv(sys.argv[1:]))

    target = Path(args.file).expanduser().resolve()
    if not target.is_file():
        sys.exit(f"lsp_query: file not found: {target}")

    root = resolve_root(target, args.root, verbose=args.verbose)
    settings = load_settings(root)
    server_defines_arg = list(args.server_define) + list(args.server_defines)
    deps, defines, profile, server_defines, client_defines, lint_config = query_config(
        root,
        settings,
        args.define,
        profile_override=args.profile,
        extra_server_defines=server_defines_arg,
        lint_max_concat=args.max_concat,
        lint_max_logical=args.max_logical,
        verbose=args.verbose,
    )

    index_dep_usages = bool(
        settings.get("enforceScriptLsp.indexDependencyUsages", False)
    ) or getattr(args, "index_dependency_usages", False)
    cache_enabled = bool(
        settings.get("enforceScriptLsp.cacheEnabled", True)
    ) and not getattr(args, "no_cache", False)

    p, q = start()
    uri = open_file(
        p,
        q,
        root,
        target,
        deps,
        defines,
        profile,
        server_defines,
        client_defines,
        lint_config,
        index_dependency_usages=index_dep_usages,
        cache_enabled=cache_enabled,
    )

    if args.cmd == "diagnostics":
        cmd_diagnostics(q)
    elif args.cmd == "goto":
        cmd_goto(p, q, uri, args.line, args.col)
    elif args.cmd == "hover":
        cmd_hover(p, q, uri, args.line, args.col)
    elif args.cmd == "references":
        cmd_references(p, q, uri, args.line, args.col)

    p.terminate()


if __name__ == "__main__":
    main()
