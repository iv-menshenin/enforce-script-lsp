#!/usr/bin/env python3
"""Query the Enforce Script LSP for diagnostics, navigation, symbols, or rename.

Usage:
  lsp_query.py diagnostics <file> [--root DIR]
  lsp_query.py goto <file> <line> <col> [--root DIR]
  lsp_query.py hover <file> <line> <col> [--root DIR]
  lsp_query.py references <file> <line> <col> [--root DIR]
  lsp_query.py implementation <file> <line> <col> [--root DIR]
  lsp_query.py type-definition <file> <line> <col> [--root DIR]
  lsp_query.py document-symbols <file> [--root DIR]
  lsp_query.py symbols <query> [--root DIR] [--limit N]
  lsp_query.py rename <file> <line> <col> <new-name> [--apply] [--root DIR]
  lsp_query.py completion <file> <line> <col> [--root DIR]
  lsp_query.py inlay-hints <file> [--root DIR]
  lsp_query.py code-action <file> <line> [--root DIR]

`line`/`col` are 1-based. Without `--root`, the workspace root is detected
automatically from the target file: the nearest enclosing git repository root,
otherwise the nearest directory containing `config.cpp`, otherwise the current
directory. For `symbols` (no target file) the root is detected from cwd the same
way. Goto/hover/diagnostics therefore work for any Enforce Script project
without a hard-coded workspace path.

Workspace settings are read from `<root>/.vscode/settings.json`
(`enforceScriptLsp.dependencyRoots`, `defaultDefines`, `serverDefines`,
`clientDefines`, `activeProfile`). CLI `--define NAME` adds preprocessor defines
for the current query; `--profile server|client` switches the active defines
profile, and `--server-define NAME` / `--server-defines A,B` provide the server
define set for this query.
"""
import argparse
import hashlib
import json
import os
import queue
import re
import subprocess
import sys
import threading
import time
from pathlib import Path
from urllib.parse import unquote, urlparse

BIN = os.environ.get("ENF_LSP_BIN", "/opt/enf-lsp/enforce-script-lsp")
VERBOSE = False


def log_verbose(message):
    if VERBOSE:
        print(f"lsp_query: {message}", file=sys.stderr)


def bin_fingerprint(path):
    try:
        with open(path, "rb") as f:
            data = f.read()
        st = os.stat(path)
        return f"sha256={hashlib.sha256(data).hexdigest()} bytes={st.st_size} mtime={int(st.st_mtime)}"
    except OSError as exc:
        return f"unavailable ({exc})"


def log_dir_hint():
    return os.environ.get(
        "ENFORCE_LSP_LOG_DIR",
        "/var/logs/enforce-script-lsp",
    )
VANILLA_ROOT = (
    "/mnt/deep-space/Steam/steamapps/compatdata/830640/pfx/drive_c/users/"
    "steamuser/Documents/DayZ Projects/scripts"
)
EXPANSION_ROOT = "/home/devalio/dayz/Work/DayZ-Expansion-Scripts"
DEFAULT_DEPS = [VANILLA_ROOT, EXPANSION_ROOT]
DEFAULT_DEFINES = ["FEATURE_NETWORK_RECONCILIATION"]

SEVERITY = {1: "ERROR", 2: "WARN", 3: "INFO", 4: "HINT"}
SYMBOL_KIND = {
    1: "File",
    2: "Module",
    3: "Namespace",
    4: "Package",
    5: "Class",
    6: "Method",
    7: "Property",
    8: "Field",
    9: "Constructor",
    10: "Enum",
    11: "Interface",
    12: "Function",
    13: "Variable",
    14: "Constant",
    15: "String",
    16: "Number",
    17: "Boolean",
    18: "Array",
    19: "Object",
    20: "Key",
    21: "Null",
    22: "EnumMember",
    23: "Struct",
    24: "Event",
    25: "Operator",
    26: "TypeParameter",
}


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


def resolve_root_dir(root_arg, verbose=False):
    """Pick the workspace root for queries without a target file (e.g. symbols)."""
    if root_arg:
        root = Path(root_arg).expanduser().resolve()
        if not root.is_dir():
            sys.exit(f"lsp_query: --root is not a directory: {root}")
        return root
    cwd = Path.cwd().resolve()
    for directory in (cwd, *cwd.parents):
        if (directory / ".git").exists():
            if verbose:
                print(f"lsp_query: root={directory} (git repository)", file=sys.stderr)
            return directory
    for directory in (cwd, *cwd.parents):
        if (directory / "config.cpp").is_file():
            if verbose:
                print(f"lsp_query: root={directory} (nearest config.cpp)", file=sys.stderr)
            return directory
    if verbose:
        print(f"lsp_query: root={cwd} (current directory fallback)", file=sys.stderr)
    return cwd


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
    if VERBOSE:
        log_verbose(f"server pid={p.pid} bin={BIN} {bin_fingerprint(BIN)} logs={log_dir_hint()}")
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


def initialize_session(
    p,
    q,
    root,
    deps,
    defines,
    profile,
    server_defines,
    client_defines,
    lint_config=None,
    index_dependency_usages=False,
    cache_enabled=True,
    diagnose_dependency_roots=False,
    non_moddable_classes=None,
    unknown_type_severity="warning",
):
    initialization_options = {
        "dependencyRoots": deps,
        "defaultDefines": defines,
        "activeProfile": profile,
        "serverDefines": server_defines,
        "clientDefines": client_defines,
        "indexDependencyUsages": index_dependency_usages,
        "cacheEnabled": cache_enabled,
        "diagnoseDependencyRoots": diagnose_dependency_roots,
        "nonModdableClasses": list(non_moddable_classes or []),
        "unknownTypeSeverity": unknown_type_severity,
        **(lint_config or {}),
    }
    if VERBOSE:
        log_verbose(f"initialize options: {json.dumps(initialization_options, ensure_ascii=False)}")
    send(
        p,
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "rootUri": root.as_uri(),
                "capabilities": {},
                "initializationOptions": initialization_options,
            },
        },
    )
    # Initialize response.
    next_msg(q, 10.0)
    send(p, {"jsonrpc": "2.0", "method": "initialized", "params": {}})
    # Wait for the (async) index build to finish, so analysis/requests run with
    # the cross-file index and don't emit false "undefined" diagnostics.
    wait_index(q)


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
    diagnose_dependency_roots=False,
    non_moddable_classes=None,
    unknown_type_severity="warning",
):
    with open(path, encoding="utf-8", errors="replace") as f:
        text = f.read()
    uri = Path(path).resolve().as_uri()
    if VERBOSE:
        data = Path(path).read_bytes()
        log_verbose(
            f"open file={path} uri={uri} bytes={len(data)} "
            f"sha256={hashlib.sha256(data).hexdigest()}"
        )
    initialize_session(
        p,
        q,
        root,
        deps,
        defines,
        profile,
        server_defines,
        client_defines,
        lint_config,
        index_dependency_usages,
        cache_enabled,
        diagnose_dependency_roots,
        non_moddable_classes,
        unknown_type_severity,
    )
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
    started = time.time()
    deadline = started + timeout
    while time.time() < deadline:
        m = next_msg(q, 1.0)
        if m is None:
            continue
        if (
            m.get("method") == "window/logMessage"
            and "indexed symbols" in m["params"]["message"]
        ):
            if VERBOSE:
                log_verbose(
                    f"index ready in {(time.time() - started) * 1000:.1f} ms: "
                    f"{m['params']['message']}"
                )
            return True
    if VERBOSE:
        log_verbose(f"index NOT ready after {timeout}s (wait_index timeout)")
    return False


def request_raw(p, q, msg_id, method, params, timeout=60.0):
    if VERBOSE:
        log_verbose(f"request id={msg_id} method={method} params={json.dumps(params, ensure_ascii=False)}")
    started = time.time()
    send(p, {"jsonrpc": "2.0", "id": msg_id, "method": method, "params": params})
    deadline = started + timeout
    while time.time() < deadline:
        m = next_msg(q, 1.0)
        if m is None:
            # No message within 1s — the server may still be busy (e.g. building
            # the index synchronously in `initialized`). Keep waiting until the
            # deadline instead of giving up on the first quiet second.
            continue
        if m.get("id") == msg_id:
            if VERBOSE:
                elapsed_ms = (time.time() - started) * 1000.0
                result = m.get("result")
                err = m.get("error")
                log_verbose(
                    f"response id={msg_id} method={method} ms={elapsed_ms:.1f} "
                    f"error={json.dumps(err, ensure_ascii=False) if err else 'null'} "
                    f"result={json.dumps(result, ensure_ascii=False)[:2000]}"
                )
            return m
    if VERBOSE:
        log_verbose(f"request timeout id={msg_id} method={method} after {timeout}s")
    return None


def request(p, q, msg_id, method, params, timeout=60.0):
    m = request_raw(p, q, msg_id, method, params, timeout)
    if not m:
        return None
    return m.get("result")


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


# Unicode-aware identifier tokens, consistent with `is_identifier_char` below
# and with the LSP's `find_symbol_at_position` (alphanumeric + '_').
IDENTIFIER_RE = re.compile(r"\w+")


def is_identifier_char(ch):
    return ch.isalnum() or ch == "_"


def position_miss_hint(uri, line, col, kind):
    """Explain a hover/goto miss: what character is at 1-based line:col and
    where the nearest identifier is. Tabs count as one character."""
    path = uri_to_path(uri)
    if path is None:
        return None
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            lines = f.read().splitlines()
    except OSError:
        return None
    if line < 1 or line > len(lines):
        return f"lsp_query hint: line {line} out of bounds (file has {len(lines)} lines)"
    text = lines[line - 1]
    if col < 1 or col > len(text) + 1:
        return (f"lsp_query hint: position {line}:{col} is out of bounds "
                f"(line length {len(text)}); line: {json.dumps(text)}")
    # LSP column at end of line (one past the last character) is valid.
    if col == len(text) + 1:
        tokens = list(IDENTIFIER_RE.finditer(text))
        if not tokens:
            return (f"lsp_query hint: {line}:{col} is at end of line "
                    f"(no identifier on this line); line: {json.dumps(text)}")
        nearest = tokens[-1]
        return (f"lsp_query hint: {line}:{col} is at end of line "
                f"(after last character); nearest identifier '{nearest.group(0)}' "
                f"at col {nearest.start() + 1} (retry with col {nearest.start() + 1}); "
                f"line: {json.dumps(text)}")
    idx = col - 1
    ch = text[idx]
    if is_identifier_char(ch):
        start = idx
        while start > 0 and is_identifier_char(text[start - 1]):
            start -= 1
        end = idx
        while end + 1 < len(text) and is_identifier_char(text[end + 1]):
            end += 1
        token = text[start:end + 1]
        return (f"lsp_query hint: {line}:{col} is inside identifier '{token}' "
                f"(col {start + 1}); no {kind} for this symbol here "
                f"(check --profile / active #ifdef); line: {json.dumps(text)}")
    tokens = list(IDENTIFIER_RE.finditer(text))
    if not tokens:
        return (f"lsp_query hint: {line}:{col} is {ch!r} (not an identifier); "
                f"no identifier on this line; line: {json.dumps(text)}")
    nearest = min(
        tokens,
        key=lambda m: min(abs(idx - m.start()), abs(idx - (m.end() - 1))),
    )
    return (f"lsp_query hint: {line}:{col} is {ch!r} (not an identifier); "
            f"nearest identifier '{nearest.group(0)}' at col {nearest.start() + 1} "
            f"(retry with col {nearest.start() + 1}); line: {json.dumps(text)}")


def print_miss_hint(uri, line, col, kind):
    hint = position_miss_hint(uri, line, col, kind)
    if hint:
        print(hint)


def cmd_goto(p, q, uri, line, col):
    pos = {"line": line - 1, "character": col - 1}
    res = request(p, q, 2, "textDocument/definition",
                  {"textDocument": {"uri": uri}, "position": pos})
    if res and res.get("uri"):
        r = res["range"]["start"]
        print(f"{res['uri']}:{r['line'] + 1}:{r['character'] + 1}")
    else:
        print("(no definition found)")
        print_miss_hint(uri, line, col, "definition")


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
        print_miss_hint(uri, line, col, "hover")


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
        print_miss_hint(uri, line, col, "references")


def locations_from_result(res):
    if not res:
        return []
    if isinstance(res, dict):
        if "uri" in res:
            return [res]
        if "targetUri" in res:
            rng = res.get("targetSelectionRange") or res.get("targetRange")
            return [{"uri": res["targetUri"], "range": rng}] if rng else []
        return []
    if isinstance(res, list):
        out = []
        for item in res:
            out.extend(locations_from_result(item))
        return out
    return []


def print_locations(res, empty_msg, uri=None, line=None, col=None, kind=""):
    locs = locations_from_result(res)
    if not locs:
        print(empty_msg)
        if uri is not None and line is not None and col is not None:
            print_miss_hint(uri, line, col, kind)
        return
    for loc in locs:
        r = loc["range"]["start"]
        print(f"{loc['uri']}:{r['line'] + 1}:{r['character'] + 1}")
    print(f"--- {len(locs)} locations ---")


def cmd_implementation(p, q, uri, line, col):
    pos = {"line": line - 1, "character": col - 1}
    res = request(p, q, 2, "textDocument/implementation",
                  {"textDocument": {"uri": uri}, "position": pos})
    print_locations(res, "(no implementations found)", uri, line, col, "implementation")


def cmd_type_definition(p, q, uri, line, col):
    pos = {"line": line - 1, "character": col - 1}
    res = request(p, q, 3, "textDocument/typeDefinition",
                  {"textDocument": {"uri": uri}, "position": pos})
    print_locations(res, "(no type definition found)", uri, line, col, "type definition")


def _print_document_symbol(sym, depth):
    name = sym.get("name", "")
    kind = SYMBOL_KIND.get(sym.get("kind"), str(sym.get("kind")))
    rng = sym.get("selectionRange") or sym.get("range")
    where = ""
    if rng:
        start = rng["start"]
        where = f"  {start['line'] + 1}:{start['character'] + 1}"
    container = sym.get("containerName")
    container_part = f" ({container})" if container else ""
    print(f"{'  ' * depth}{kind} {name}{container_part}{where}")
    for child in sym.get("children") or []:
        _print_document_symbol(child, depth + 1)


def cmd_document_symbols(p, q, uri):
    res = request(p, q, 4, "textDocument/documentSymbol",
                  {"textDocument": {"uri": uri}})
    if not res:
        print("(no symbols found)")
        return
    for sym in res:
        _print_document_symbol(sym, 0)


def cmd_symbols(p, q, query, limit=None):
    res = request(p, q, 2, "workspace/symbol", {"query": query}, timeout=120.0)
    if not res:
        print("(no symbols found)")
        return
    if limit is not None and limit >= 0:
        res = res[:limit]
    for sym in res:
        name = sym.get("name", "")
        kind = SYMBOL_KIND.get(sym.get("kind"), str(sym.get("kind")))
        loc = sym.get("location") or {}
        uri = loc.get("uri", "")
        rng = loc.get("range") or {}
        start = rng.get("start") or {}
        line = start.get("line", -1) + 1
        col = start.get("character", -1) + 1
        container = sym.get("containerName")
        container_part = f" ({container})" if container else ""
        print(f"{kind:10} {name}{container_part}  {uri}:{line}:{col}")
    print(f"--- {len(res)} symbols ---")


def uri_to_path(uri):
    parsed = urlparse(uri)
    if parsed.scheme != "file":
        return None
    return Path(unquote(parsed.path))


def utf16_col_to_index(line_text, col):
    units = 0
    for idx, ch in enumerate(line_text):
        if units >= col:
            return idx
        units += 2 if ord(ch) > 0xFFFF else 1
    return len(line_text)


def line_starts(text):
    """Byte-independent line start offsets (keeps CRLF/LF intact)."""
    starts = [0]
    for idx, ch in enumerate(text):
        if ch == "\n":
            starts.append(idx + 1)
    return starts


def position_to_offset(text, pos, starts=None):
    line = pos.get("line", 0)
    char = pos.get("character", 0)
    if starts is None:
        starts = line_starts(text)
    if line < 0 or line >= len(starts):
        return len(text)
    start = starts[line]
    end = starts[line + 1] - 1 if line + 1 < len(starts) else len(text)
    return start + utf16_col_to_index(text[start:end], char)


def apply_workspace_edits(changes):
    applied = 0
    for uri, edits in changes.items():
        path = uri_to_path(uri)
        if not path or not path.is_file():
            print(f"lsp_query: warning: cannot apply edits to {uri}", file=sys.stderr)
            continue
        # Read/write bytes so CRLF files (common in DayZ projects) keep their
        # line endings (text-mode read_text would normalize them to LF).
        text = path.read_bytes().decode("utf-8")
        starts = line_starts(text)
        ordered = sorted(
            edits,
            key=lambda e: (
                e["range"]["start"]["line"],
                e["range"]["start"]["character"],
            ),
            reverse=True,
        )
        for edit in ordered:
            start = position_to_offset(text, edit["range"]["start"], starts)
            end = position_to_offset(text, edit["range"]["end"], starts)
            if end < start:
                start, end = end, start
            text = text[:start] + edit.get("newText", "") + text[end:]
            applied += 1
        path.write_bytes(text.encode("utf-8"))
    return applied


def cmd_rename(p, q, uri, line, col, new_name, apply=False):
    pos = {"line": line - 1, "character": col - 1}
    raw = request_raw(
        p,
        q,
        4,
        "textDocument/rename",
        {
            "textDocument": {"uri": uri},
            "position": pos,
            "newName": new_name,
        },
    )
    if not raw:
        print("(no rename edits)")
        print_miss_hint(uri, line, col, "rename")
        return
    if raw.get("error"):
        err = raw["error"]
        message = err.get("message", err) if isinstance(err, dict) else err
        print(f"rename error: {message}")
        if "No renameable symbol" in str(message):
            print_miss_hint(uri, line, col, "rename")
        return
    res = raw.get("result")
    if not res:
        print("(no rename edits)")
        print_miss_hint(uri, line, col, "rename")
        return
    changes = res.get("changes") or {}
    if res.get("documentChanges"):
        for change in res["documentChanges"]:
            edit_doc = change.get("textDocument") or {}
            uri_key = edit_doc.get("uri")
            if uri_key:
                changes.setdefault(uri_key, []).extend(change.get("edits") or [])
    total = 0
    for uri_key, edits in sorted(changes.items()):
        for edit in edits:
            s = edit["range"]["start"]
            e = edit["range"]["end"]
            total += 1
            print(
                f"{uri_key}:{s['line'] + 1}:{s['character'] + 1}-"
                f"{e['line'] + 1}:{e['character'] + 1} -> {edit.get('newText', '')}"
            )
    if apply:
        applied = apply_workspace_edits(changes)
        print(f"--- {total} edits, applied {applied} ---")
    else:
        print(f"--- {total} edits (dry-run; pass --apply to write) ---")


def cmd_completion(p, q, uri, line, col):
    pos = {"line": line - 1, "character": col - 1}
    res = request(
        p,
        q,
        2,
        "textDocument/completion",
        {"textDocument": {"uri": uri}, "position": pos},
    )
    items = res.get("items") if isinstance(res, dict) else res
    if not items:
        print("(no completions)")
        return
    for item in items:
        label = item.get("label", "")
        detail = item.get("detail")
        suffix = f"  {detail}" if detail else ""
        print(f"{label}{suffix}")
    print(f"--- {len(items)} completions ---")


def cmd_inlay_hints(p, q, uri):
    res = request(
        p,
        q,
        2,
        "textDocument/inlayHint",
        {
            "textDocument": {"uri": uri},
            "range": {
                "start": {"line": 0, "character": 0},
                "end": {"line": 100000, "character": 0},
            },
        },
    )
    if not res:
        print("(no inlay hints)")
        return
    for hint in res:
        pos = hint.get("position") or {}
        label = hint.get("label", "")
        kind = {1: "type", 2: "param"}.get(hint.get("kind"), "hint")
        print(f"{pos.get('line', 0) + 1}:{pos.get('character', 0) + 1} [{kind}] {label}")
    print(f"--- {len(res)} inlay hints ---")


def cmd_code_action(p, q, uri, line):
    diags = wait_diagnostics(q)
    line_index = line - 1
    relevant = [
        d
        for d in diags
        if d["range"]["start"]["line"] <= line_index <= d["range"]["end"]["line"]
    ]
    res = request(
        p,
        q,
        2,
        "textDocument/codeAction",
        {
            "textDocument": {"uri": uri},
            "range": {
                "start": {"line": line_index, "character": 0},
                "end": {"line": line_index, "character": 10000},
            },
            "context": {"diagnostics": relevant},
        },
    )
    actions = res or []
    if not actions:
        print("(no code actions)")
        return
    for action in actions:
        title = action.get("title", "")
        kind = action.get("kind", "")
        print(f"{title} [{kind}]")
        changes = (action.get("edit") or {}).get("changes") or {}
        for uri_key, edits in changes.items():
            for edit in edits:
                rng = edit["range"]
                print(
                    f"  {uri_key}:{rng['start']['line'] + 1}:{rng['start']['character'] + 1}"
                    f" -> {edit.get('newText', '')!r}"
                )
    print(f"--- {len(actions)} actions ---")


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
        if arg in (
            "--verbose",
            "--index-dependency-usages",
            "--diagnose-dependency-roots",
            "--no-cache",
        ):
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
    parser.add_argument(
        "--diagnose-dependency-roots",
        action="store_true",
        help="publish diagnostics for files under dependencyRoots (vanilla/Expansion)",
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

    imp = sub.add_parser(
        "implementation", help="find overrides/implementations at a position"
    )
    imp.add_argument("file")
    imp.add_argument("line", type=int)
    imp.add_argument("col", type=int)

    td = sub.add_parser(
        "type-definition",
        aliases=("typedefinition", "type_definition"),
        help="go-to type definition at a position",
    )
    td.add_argument("file")
    td.add_argument("line", type=int)
    td.add_argument("col", type=int)

    ds = sub.add_parser(
        "document-symbols", aliases=("outline",), help="print document symbols (outline)"
    )
    ds.add_argument("file")

    sy = sub.add_parser(
        "symbols", help="search symbols across workspace+dependencies"
    )
    sy.add_argument("query")
    sy.add_argument(
        "--limit",
        type=int,
        default=None,
        metavar="N",
        help="limit number of printed symbols (server caps at 200)",
    )

    rn = sub.add_parser(
        "rename", help="rename symbol at a position (dry-run by default)"
    )
    rn.add_argument("file")
    rn.add_argument("line", type=int)
    rn.add_argument("col", type=int)
    rn.add_argument("new_name")
    rn.add_argument(
        "--apply",
        action="store_true",
        help="write rename edits to disk (default: print edits only)",
    )

    cp = sub.add_parser("completion", help="completion items at a position")
    cp.add_argument("file")
    cp.add_argument("line", type=int)
    cp.add_argument("col", type=int)

    ih = sub.add_parser("inlay-hints", help="inlay hints for a file")
    ih.add_argument("file")

    ca = sub.add_parser("code-action", help="code actions for diagnostics on a line")
    ca.add_argument("file")
    ca.add_argument("line", type=int)

    args = parser.parse_args(normalize_argv(sys.argv[1:]))
    global VERBOSE
    VERBOSE = bool(args.verbose)

    if args.cmd == "symbols":
        root = resolve_root_dir(args.root, verbose=args.verbose)
        target = None
    else:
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
    diagnose_dependency_roots = bool(
        settings.get("enforceScriptLsp.diagnoseDependencyRoots", False)
    ) or getattr(args, "diagnose_dependency_roots", False)
    non_moddable_classes = _name_list(
        settings.get("enforceScriptLsp.nonModdableClasses")
    ) or []
    unknown_type_severity = settings.get(
        "enforceScriptLsp.unknownTypeSeverity", "warning"
    )
    if unknown_type_severity not in ("warning", "error", "off"):
        unknown_type_severity = "warning"

    p, q = start()
    if target is None:
        initialize_session(
            p,
            q,
            root,
            deps,
            defines,
            profile,
            server_defines,
            client_defines,
            lint_config,
            index_dependency_usages=index_dep_usages,
            cache_enabled=cache_enabled,
            diagnose_dependency_roots=diagnose_dependency_roots,
            non_moddable_classes=non_moddable_classes,
            unknown_type_severity=unknown_type_severity,
        )
        cmd_symbols(p, q, args.query, args.limit)
    else:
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
            diagnose_dependency_roots=diagnose_dependency_roots,
            non_moddable_classes=non_moddable_classes,
            unknown_type_severity=unknown_type_severity,
        )

        if args.cmd == "diagnostics":
            cmd_diagnostics(q)
        elif args.cmd == "goto":
            cmd_goto(p, q, uri, args.line, args.col)
        elif args.cmd == "hover":
            cmd_hover(p, q, uri, args.line, args.col)
        elif args.cmd == "references":
            cmd_references(p, q, uri, args.line, args.col)
        elif args.cmd == "implementation":
            cmd_implementation(p, q, uri, args.line, args.col)
        elif args.cmd in ("type-definition", "typedefinition", "type_definition"):
            cmd_type_definition(p, q, uri, args.line, args.col)
        elif args.cmd in ("document-symbols", "outline"):
            cmd_document_symbols(p, q, uri)
        elif args.cmd == "rename":
            cmd_rename(p, q, uri, args.line, args.col, args.new_name, args.apply)
        elif args.cmd == "completion":
            cmd_completion(p, q, uri, args.line, args.col)
        elif args.cmd == "inlay-hints":
            cmd_inlay_hints(p, q, uri)
        elif args.cmd == "code-action":
            cmd_code_action(p, q, uri, args.line)

    p.terminate()


if __name__ == "__main__":
    main()
