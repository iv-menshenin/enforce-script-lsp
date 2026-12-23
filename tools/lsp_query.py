#!/usr/bin/env python3
"""Query the Enforce Script LSP for diagnostics, navigation, symbols, rename, or call hierarchy.

Usage:
  lsp_query.py diagnostics <file> [--root DIR]
  lsp_query.py goto <file> <line> <col> [--root DIR]
  lsp_query.py hover <file> <line> <col> [--root DIR]
  lsp_query.py references <file> <line> <col> [--root DIR] [--files|--count] [--enclosing]
  lsp_query.py implementation <file> <line> <col> [--root DIR] [--files|--count] [--enclosing]
  lsp_query.py type-definition <file> <line> <col> [--root DIR]
  lsp_query.py document-symbols <file> [--root DIR]
  lsp_query.py symbols <query> [--root DIR] [--scope {all,root,deps}]
      [--class NAME] [--container NAME] [--module NAME] [--exact]
      [--kind {class,enum,function,method,field,variable,enumvariant}]
      [--limit N]
  lsp_query.py rename <file> <line> <col> <new-name> [--apply] [--root DIR]
  lsp_query.py completion <file> <line> <col> [--root DIR]
  lsp_query.py inlay-hints <file> [--root DIR]
  lsp_query.py code-action <file> <line> [--root DIR]
  lsp_query.py incoming-calls <file> <line> <col> [--root DIR]
  lsp_query.py outgoing-calls <file> <line> <col> [--root DIR]
  lsp_query.py --batch-jsonl [--root DIR] < requests.jsonl

Output modes:
  --json             single JSON line: {"cmd","ok","result", optional "resolved",
                     "hint","warning","followed_from","enclosing","files","count"}.
  --batch-jsonl      JSONL requests from stdin, one JSON response per line, all in
                     one LSP session (initialize/index once). Request fields: id,
                     cmd, file (relative to --root or absolute), line, col, query,
                     limit, scope, class, container, module, exact, kind, new_name,
                     apply, profile, enclosing, files, count, follow_declaration;
                     unknown/mistyped fields return ok:false for that line and
                     processing continues.
  --files / --count  for references/implementation: group locations per file
                     (N  path) or print only the total (also available as JSON
                     fields "files"/"count" and batch request fields).
  --enclosing        for references/implementation: append the nearest enclosing
                     symbol, e.g. "path/File.c:12:9  [Class.Method]" (also JSON
                     field "enclosing" / batch field "enclosing").
  --follow-declaration  if the position is inside a declaration signature (return
                     type/modifiers), query the symbol name position instead.
  references         starts with a "resolved: ..." summary of the symbol at the
                     query position (JSON field "resolved").

`symbols`:
  Bare `symbols <query>` uses the standard LSP `workspace/symbol` request.
  Any extended flag (`--scope`, `--class`, `--container`, `--module`, `--exact`,
  `--kind`, `--limit`) or a dotted `Class.Method` query uses the custom
  `enforceScriptLsp.workspaceSymbols` command, which returns extended entries
  (name, kind, containerName, location, origin, module, relation, declaration)
  plus `hint`. If the server does not support the custom command, the CLI falls
  back to standard `workspace/symbol` with client-side filtering and reports
  `warning` (the 200-symbol server cap may already have cut results).
  `--class NAME` performs hierarchy-aware member lookup (self + ancestors);
  `--container NAME` filters exact `containerName` without hierarchy;
  `--module NAME` filters the config.cpp module (case-insensitive);
  `--scope root|deps|all` filters project/dependency symbols;
  `--kind` filters the symbol kind; `--exact` keeps exact name matches only;
  `--limit 0` means the server default (200), the maximum is 1000.
  Human output for extended entries:
  `method Check (OSD_ObjectiveDispatch) [origin:inherit] [project:OneShotDevaliada]  uri:line:col`
  (dependency entries show `[dep:<module>]`). An empty extended result prints
  `(no symbols found)` followed by the server hint.

Exit code: non-zero for a failed single request (errors are printed to stderr as
"lsp_query error: ..."); in --batch-jsonl each failed line has ok:false and the
process keeps going.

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

Call hierarchy commands cover methods and top-level functions. Incoming calls
are aggregated across an override family (base implementation + overrides);
`super.Method()` calls point to the base/plain declaration (for `modded`
classes too). Usages inside dependency roots are indexed only when
`--index-dependency-usages` (or the matching workspace setting) is enabled, so
incoming calls from vanilla/Expansion are not listed by default.

Limitation: member calls on chains/literals/call results (for example
`GetGame().GetWorkspace().CreateWidgets(...)` or
`TutorialTextWidget.Cast(...)`) have no resolved receiver identity in the
index and are not part of call hierarchy; `prepareCallHierarchy`/
`incoming-calls`/`outgoing-calls` for such call sites may return an empty
item/list.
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
EOF = object()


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
        q.put(EOF)

    threading.Thread(target=reader, daemon=True).start()
    return p, q


def send(p, obj):
    body = json.dumps(obj).encode()
    p.stdin.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    p.stdin.flush()


def next_msg(q, timeout):
    try:
        m = q.get(timeout=timeout)
    except queue.Empty:
        return None
    if m is EOF:
        # Keep the EOF marker sticky so every subsequent wait fails fast.
        q.put(EOF)
        return EOF
    return m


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
    try:
        # id 1 is reserved for the initialize handshake; LspSession assigns
        # subsequent request ids starting at 2.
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
    except (BrokenPipeError, OSError):
        return "server exited during initialize"
    # Initialize response.
    resp = next_msg(q, 10.0)
    if resp is EOF:
        return "server exited during initialize"
    try:
        send(p, {"jsonrpc": "2.0", "method": "initialized", "params": {}})
    except (BrokenPipeError, OSError):
        return "server exited during initialize"
    # Wait for the (async) index build to finish, so analysis/requests run with
    # the cross-file index and don't emit false "undefined" diagnostics.
    status = wait_index(q)
    if status == "exited":
        return "server exited during indexing"
    return None


def wait_index(q, timeout=90.0):
    """Wait until the server logs 'indexed symbols' (the index build finished)."""
    started = time.time()
    deadline = started + timeout
    while time.time() < deadline:
        m = next_msg(q, 1.0)
        if m is None:
            continue
        if m is EOF:
            if VERBOSE:
                log_verbose("server exited while waiting for index")
            return "exited"
        if (
            m.get("method") == "window/logMessage"
            and "indexed symbols" in m["params"]["message"]
        ):
            if VERBOSE:
                log_verbose(
                    f"index ready in {(time.time() - started) * 1000:.1f} ms: "
                    f"{m['params']['message']}"
                )
            return "ready"
    if VERBOSE:
        log_verbose(f"index NOT ready after {timeout}s (wait_index timeout)")
    return "timeout"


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


COMMAND_ALIASES = {
    "outline": "document-symbols",
    "typedefinition": "type-definition",
    "type_definition": "type-definition",
    "incoming": "incoming-calls",
    "outgoing": "outgoing-calls",
}
COMMANDS = {
    "diagnostics",
    "goto",
    "hover",
    "references",
    "implementation",
    "type-definition",
    "document-symbols",
    "symbols",
    "rename",
    "completion",
    "inlay-hints",
    "code-action",
    "incoming-calls",
    "outgoing-calls",
}
HINT_COMMANDS = {
    "goto",
    "hover",
    "references",
    "implementation",
    "type-definition",
    "incoming-calls",
    "outgoing-calls",
}
POSITION_COMMANDS = {
    "goto",
    "hover",
    "references",
    "implementation",
    "type-definition",
    "rename",
    "completion",
    "incoming-calls",
    "outgoing-calls",
}


def canonical_cmd(cmd):
    return COMMAND_ALIASES.get(cmd, cmd)


class CommandError(Exception):
    def __init__(self, message, kind="command"):
        super().__init__(message)
        self.kind = kind


def rpc_error_message(err):
    if isinstance(err, dict):
        return str(err.get("message", err))
    return str(err)


class LspSession:
    """One LSP process/index/opened-files session shared by all requests."""

    def __init__(
        self,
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
        self.root = root
        self.deps = deps
        self.defines = defines
        self.profile = profile
        self.server_defines = server_defines
        self.client_defines = client_defines
        self.lint_config = lint_config or {}
        self.index_dependency_usages = index_dependency_usages
        self.cache_enabled = cache_enabled
        self.diagnose_dependency_roots = diagnose_dependency_roots
        self.non_moddable_classes = list(non_moddable_classes or [])
        self.unknown_type_severity = unknown_type_severity
        self.p = None
        self.q = None
        self.initialized = False
        self.next_id = 1
        self.opened = set()
        self.texts = {}
        self.diagnostics = {}
        self.doc_symbols_cache = {}
        self.eof = False
        self.exit_error = None

    def _mark_exited(self, phase, exc=None):
        self.eof = True
        code = None
        if self.p is not None:
            try:
                code = self.p.poll()
            except Exception:
                code = None
        message = "server exited"
        if code is not None:
            message += f" (code {code})"
        message += f" during {phase}"
        if exc is not None and str(exc):
            message += f": {exc}"
        self.exit_error = message

    def _check_alive(self, phase):
        if self.eof:
            raise CommandError(
                self.exit_error or f"server exited during {phase}",
                kind="server_exited",
            )
        if self.p is not None and self.p.poll() is not None:
            self._mark_exited(phase)
            raise CommandError(self.exit_error, kind="server_exited")

    def ensure_started(self):
        if self.p is None:
            self.p, self.q = start()

    def ensure_initialized(self):
        if self.initialized:
            return
        if self.eof:
            raise CommandError(
                self.exit_error or "server exited during initialize",
                kind="server_exited",
            )
        self.ensure_started()
        try:
            err = initialize_session(
                self.p,
                self.q,
                self.root,
                self.deps,
                self.defines,
                self.profile,
                self.server_defines,
                self.client_defines,
                self.lint_config,
                index_dependency_usages=self.index_dependency_usages,
                cache_enabled=self.cache_enabled,
                diagnose_dependency_roots=self.diagnose_dependency_roots,
                non_moddable_classes=self.non_moddable_classes,
                unknown_type_severity=self.unknown_type_severity,
            )
        except (BrokenPipeError, OSError) as exc:
            self._mark_exited("initialize", exc)
            raise CommandError(self.exit_error, kind="server_exited")
        if err is not None:
            kind = "server_exited" if "exited" in err else "initialize"
            if "exited" in err:
                self.eof = True
                self.exit_error = err
            raise CommandError(err, kind=kind)
        self.initialized = True
        self.next_id = 2

    def close(self):
        p = self.p
        if p is None:
            return
        try:
            if p.poll() is None:
                p.terminate()
            try:
                p.wait(timeout=5.0)
            except subprocess.TimeoutExpired:
                p.kill()
                try:
                    p.wait(timeout=5.0)
                except Exception:
                    pass
        except Exception:
            try:
                p.kill()
                p.wait(timeout=2.0)
            except Exception:
                pass
        self.p = None
        self.q = None

    def _new_id(self):
        msg_id = self.next_id
        self.next_id += 1
        return msg_id

    def _handle_message(self, m):
        if not isinstance(m, dict):
            return
        if m.get("method") == "textDocument/publishDiagnostics":
            params = m.get("params") or {}
            uri = params.get("uri")
            if isinstance(uri, str):
                self.diagnostics[uri] = params.get("diagnostics") or []

    def request_raw(self, method, params, timeout=60.0):
        self.ensure_initialized()
        self._check_alive(f"request {method}")
        msg_id = self._new_id()
        if VERBOSE:
            log_verbose(
                f"request id={msg_id} method={method} "
                f"params={json.dumps(params, ensure_ascii=False)}"
            )
        started = time.time()
        try:
            send(
                self.p,
                {"jsonrpc": "2.0", "id": msg_id, "method": method, "params": params},
            )
        except (BrokenPipeError, OSError) as exc:
            self._mark_exited(f"request {method}", exc)
            raise CommandError(self.exit_error, kind="server_exited")
        deadline = started + timeout
        while time.time() < deadline:
            m = next_msg(self.q, 1.0)
            if m is None:
                continue
            if m is EOF:
                self._mark_exited(f"request {method}")
                raise CommandError(self.exit_error, kind="server_exited")
            if m.get("id") == msg_id and "method" not in m:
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
            self._handle_message(m)
        if VERBOSE:
            log_verbose(f"request timeout id={msg_id} method={method} after {timeout}s")
        return None

    def request_result(self, method, params, timeout=60.0):
        raw = self.request_raw(method, params, timeout)
        if raw is None:
            return None, f"timeout after {int(timeout)}s", "timeout"
        if raw.get("error") is not None:
            return None, rpc_error_message(raw.get("error")), "rpc"
        return raw.get("result"), None, None

    def set_profile(self, profile):
        if profile not in ("client", "server"):
            return f"invalid profile '{profile}'"
        if profile == self.profile:
            return None
        res, err, _kind = self.request_result(
            "workspace/executeCommand",
            {
                "command": "enforceScriptLsp.setDefinesProfile",
                "arguments": [profile],
            },
            timeout=120.0,
        )
        if err is not None:
            return err
        if res is False:
            return f"profile switch failed: '{profile}'"
        self.profile = profile
        self.doc_symbols_cache.clear()
        return None

    def open_file(self, path):
        self.ensure_initialized()
        self._check_alive("open file")
        path = Path(path).resolve()
        uri = path.as_uri()
        if uri in self.opened:
            return uri
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                text = f.read()
        except OSError as exc:
            raise CommandError(f"cannot read file {path}: {exc}")
        if VERBOSE:
            data = text.encode("utf-8")
            log_verbose(
                f"open file={path} uri={uri} bytes={len(data)} "
                f"sha256={hashlib.sha256(data).hexdigest()}"
            )
        try:
            send(
                self.p,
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
        except (BrokenPipeError, OSError) as exc:
            self._mark_exited("open file", exc)
            raise CommandError(self.exit_error, kind="server_exited")
        self.opened.add(uri)
        self.texts[uri] = text
        self.diagnostics.pop(uri, None)
        return uri

    def wait_diagnostics(self, uri, timeout=60.0):
        self._check_alive("waiting for diagnostics")
        if uri in self.diagnostics:
            return self.diagnostics[uri]
        deadline = time.time() + timeout
        while time.time() < deadline:
            m = next_msg(self.q, 1.0)
            if m is None:
                continue
            if m is EOF:
                self._mark_exited("waiting for diagnostics")
                raise CommandError(self.exit_error, kind="server_exited")
            self._handle_message(m)
            if m.get("method") == "textDocument/publishDiagnostics" and uri in self.diagnostics:
                return self.diagnostics[uri]
        return None

    def request_document_symbols(self, uri, timeout=60.0):
        if uri in self.doc_symbols_cache:
            return self.doc_symbols_cache[uri], None, None
        res, err, kind = self.request_result(
            "textDocument/documentSymbol",
            {"textDocument": {"uri": uri}},
            timeout,
        )
        if err is None:
            self.doc_symbols_cache[uri] = res
        return res, err, kind


def resolve_query_file(root, file_value):
    if not isinstance(file_value, str) or not file_value.strip():
        raise CommandError("missing 'file'")
    path = Path(file_value).expanduser()
    if not path.is_absolute():
        path = root / path
    path = path.resolve()
    if not path.is_file():
        raise CommandError(f"file not found: {path}")
    return path


def lsp_range_contains(rng, line0, col0):
    if not isinstance(rng, dict):
        return False
    start = rng.get("start") or {}
    end = rng.get("end") or {}
    sl = start.get("line", 0)
    sc = start.get("character", 0)
    el = end.get("line", 0)
    ec = end.get("character", 0)
    if sl == el and sc == ec:
        return line0 == sl and col0 == sc
    after = line0 > sl or (line0 == sl and col0 >= sc)
    before = line0 < el or (line0 == el and col0 < ec)
    return after and before


MODIFIER_KEYWORDS = {
    "static",
    "override",
    "modded",
    "proto",
    "native",
    "private",
    "protected",
    "public",
    "const",
    "ref",
    "autoptr",
    "external",
    "volatile",
    "owned",
    "notnull",
    "obsolete",
    "event",
    "local",
    "sealed",
    "class",
    "enum",
    "typedef",
    "out",
    "inout",
}


def word_span_at_position(text, line0, col0):
    if not isinstance(text, str):
        return None
    lines = text.splitlines()
    if line0 < 0 or line0 >= len(lines):
        return None
    line_text = lines[line0]
    if col0 < 0 or col0 >= len(line_text) or not is_identifier_char(line_text[col0]):
        return None
    start = col0
    while start > 0 and is_identifier_char(line_text[start - 1]):
        start -= 1
    end = col0
    while end + 1 < len(line_text) and is_identifier_char(line_text[end + 1]):
        end += 1
    return (line_text[start : end + 1], start, end + 1)


def word_at_position(text, line0, col0):
    span = word_span_at_position(text, line0, col0)
    return span[0] if span else None


def _line_prefix_is_modifiers(line_text, col0, end_col):
    if end_col <= col0:
        return False
    segment = line_text[col0:end_col]
    if any(ch in ";{}=" for ch in segment):
        return False
    tokens = re.findall(r"[A-Za-z_][A-Za-z0-9_]*", segment)
    return all(tok.lower() in MODIFIER_KEYWORDS for tok in tokens)


def find_declaration_signature_symbol(symbols, line0, col0, text=None):
    if not isinstance(symbols, list):
        return None
    flat = []

    def collect(syms):
        for sym in syms:
            if not isinstance(sym, dict):
                continue
            flat.append(sym)
            collect(sym.get("children") or [])

    collect(symbols)

    # A position inside any symbol's name (selectionRange) is never a
    # declaration-signature position.
    for sym in flat:
        sel = sym.get("selectionRange")
        if lsp_range_contains(sel, line0, col0):
            return None

    # Deepest symbol whose full declaration range contains the position.
    owner = None
    owner_depth = -1

    def find_owner(syms, depth):
        nonlocal owner, owner_depth
        for sym in syms:
            if not isinstance(sym, dict):
                continue
            rng = sym.get("range")
            contained = lsp_range_contains(rng, line0, col0)
            next_depth = depth + 1 if contained else depth
            if contained and next_depth > owner_depth:
                owner_depth = next_depth
                owner = sym
            find_owner(sym.get("children") or [], next_depth)

    find_owner(symbols, 0)

    if owner is not None:
        sel = owner.get("selectionRange") or owner.get("range") or {}
        ss = sel.get("start") or {}
        sl = ss.get("line", 0)
        sc = ss.get("character", 0)
        # Before the name inside the declaration range: type/return type etc.
        if (line0, col0) < (sl, sc):
            return owner

    # Modifiers/attributes can lie before range.start (parser spans often start
    # at the type token). Allow only when the cursor is on a modifier keyword
    # and the rest of the gap to the declaration start is modifiers/whitespace.
    if isinstance(text, str):
        lines = text.splitlines()
        line_text = lines[line0] if 0 <= line0 < len(lines) else ""
        word_span = word_span_at_position(text, line0, col0)
        if word_span is not None and word_span[0].lower() in MODIFIER_KEYWORDS:
            word_start = word_span[1]
            candidates = []
            for sym in flat:
                sel = sym.get("selectionRange") or sym.get("range") or {}
                ss = sel.get("start") or {}
                if ss.get("line", -1) != line0:
                    continue
                sel_col = ss.get("character", -1)
                if sel_col <= col0:
                    continue
                rng = sym.get("range") or {}
                rs = rng.get("start") or {}
                if rs.get("line", -1) == line0:
                    range_col = rs.get("character", sel_col)
                else:
                    range_col = sel_col
                if range_col <= col0:
                    continue
                if not _line_prefix_is_modifiers(line_text, word_start, range_col):
                    continue
                candidates.append((sel_col, sym))
            if candidates:
                candidates.sort(key=lambda item: item[0])
                return candidates[0][1]
    return None


def compute_signature_hint(session, uri, line, col, follow_declaration):
    symbols, _err, _kind = session.request_document_symbols(uri)
    text = getattr(session, "texts", {}).get(uri)
    sym = find_declaration_signature_symbol(symbols, line - 1, col - 1, text)
    if not sym:
        return None, None
    name = sym.get("name", "")
    kind = SYMBOL_KIND.get(sym.get("kind"), str(sym.get("kind"))).lower()
    sel = sym.get("selectionRange") or {}
    start = sel.get("start") or {}
    sel_line0 = start.get("line", 0)
    sel_col0 = start.get("character", 0)
    hint = (
        f"position {line}:{col} is inside declaration signature of "
        f"'{name}' ({kind}, name at {sel_line0 + 1}:{sel_col0 + 1})"
    )
    follow_info = None
    if follow_declaration:
        follow_info = {
            "name": name,
            "line": sel_line0 + 1,
            "col": sel_col0 + 1,
        }
    return hint, follow_info


def hover_summary(res):
    if not res:
        return None
    contents = res.get("contents")
    if contents is None:
        return None
    texts = []
    if isinstance(contents, dict):
        val = contents.get("value")
        if isinstance(val, str):
            texts.append(val)
    elif isinstance(contents, list):
        for item in contents:
            if isinstance(item, dict) and isinstance(item.get("value"), str):
                texts.append(item["value"])
            elif isinstance(item, str):
                texts.append(item)
    elif isinstance(contents, str):
        texts.append(contents)
    for raw_line in "\n".join(texts).splitlines():
        line = raw_line.strip()
        if not line or line.startswith("```"):
            continue
        line = line.strip("`").strip()
        if not line:
            continue
        if len(line) > 120:
            line = line[:117] + "..."
        return line
    return None


def workspace_edit_changes(res):
    if not isinstance(res, dict):
        return {}
    changes = {}
    for uri_key, edits in (res.get("changes") or {}).items():
        changes.setdefault(uri_key, []).extend(edits)
    for change in res.get("documentChanges") or []:
        if not isinstance(change, dict):
            continue
        edit_doc = change.get("textDocument") or {}
        uri_key = edit_doc.get("uri")
        if uri_key:
            changes.setdefault(uri_key, []).extend(change.get("edits") or [])
    return changes


def enclosing_label_for_chain(chain):
    if not chain:
        return None
    deepest = chain[-1]
    parent = chain[-2] if len(chain) >= 2 else None
    kind = deepest.get("kind")
    name = deepest.get("name", "")
    parent_kind = parent.get("kind") if parent else None
    parent_name = parent.get("name") if parent else None
    type_parent_kinds = {4, 5, 10, 11, 23}  # package/class/enum/interface/struct

    # Class/enum declaration itself (or nested class inside a class).
    if kind in (5, 10):
        if parent and parent_kind in (5, 10):
            return f"{parent_name}.{name}"
        return name

    # Method/constructor/function.
    if kind in (6, 9, 12):
        if parent and parent_kind in type_parent_kinds:
            return f"{parent_name}.{name}"
        return name

    # Field/property/variable/constant/enum member: inside a class/enum the
    # enclosing context is the owning type (not `Class.Field`).
    if kind in (7, 8, 13, 14, 22):
        if parent and parent_kind in type_parent_kinds:
            return parent_name
        return name

    if parent and parent_kind in type_parent_kinds:
        return parent_name
    return name


def enclosing_for_position(symbols, line0, col0):
    if not isinstance(symbols, list):
        return None
    best_chain = None

    def visit(syms, chain):
        nonlocal best_chain
        for sym in syms:
            if not isinstance(sym, dict):
                continue
            rng = sym.get("range")
            contained = lsp_range_contains(rng, line0, col0)
            next_chain = chain + [sym] if contained else chain
            if contained and (
                best_chain is None or len(next_chain) > len(best_chain)
            ):
                best_chain = next_chain
            children = sym.get("children") or []
            if children:
                visit(children, next_chain)

    for sym in symbols:
        visit([sym], [])
    if best_chain is None:
        return None
    return enclosing_label_for_chain(best_chain)


def enclosing_for_location(session, loc):
    if not isinstance(loc, dict):
        return None
    uri = loc.get("uri")
    if not isinstance(uri, str) or not uri:
        return None
    rng = loc.get("range") or {}
    start = rng.get("start") or {}
    line0 = start.get("line")
    col0 = start.get("character")
    if not isinstance(line0, int) or not isinstance(col0, int):
        return None
    try:
        path = uri_to_path(uri)
        if path is None or not path.is_file():
            return None
        opened_uri = session.open_file(path)
        symbols, err, _kind = session.request_document_symbols(opened_uri)
    except Exception:
        return None
    if err is not None or not isinstance(symbols, list):
        return None
    return enclosing_for_position(symbols, line0, col0)


def compute_enclosing_list(session, res):
    locs = locations_from_result(res) if res else []
    return [enclosing_for_location(session, loc) for loc in locs]


def location_display_path(uri):
    path = uri_to_path(uri)
    return str(path) if path is not None else uri


def group_locations_by_file(locs):
    counts = {}
    for loc in locs:
        key = location_display_path(loc.get("uri", ""))
        counts[key] = counts.get(key, 0) + 1
    return [{"path": path, "count": counts[path]} for path in sorted(counts)]


def call_hierarchy_target_info(item):
    if not isinstance(item, dict):
        return None
    uri = item.get("uri")
    if not isinstance(uri, str):
        uri = ""
    sel = item.get("selectionRange") or {}
    start = sel.get("start") if isinstance(sel, dict) else None
    if not isinstance(start, dict):
        rng = item.get("range") or {}
        start = rng.get("start") if isinstance(rng, dict) else {}
    if not isinstance(start, dict):
        start = {}
    line = start.get("line", 0)
    col = start.get("character", 0)
    if not isinstance(line, int) or isinstance(line, bool):
        line = 0
    if not isinstance(col, int) or isinstance(col, bool):
        col = 0
    detail = item.get("detail")
    name = item.get("name")
    if isinstance(name, str):
        name_text = name
    elif name is None:
        name_text = ""
    else:
        name_text = str(name)
    return {
        "name": name_text,
        "detail": detail if isinstance(detail, str) and detail else None,
        "uri": uri,
        "path": location_display_path(uri) if uri else uri,
        "line": line + 1,
        "col": col + 1,
    }


def call_hierarchy_header(direction, item):
    info = call_hierarchy_target_info(item)
    if info is None:
        return f"{direction} calls:"
    detail = f" ({info['detail']})" if info["detail"] else ""
    return (
        f"{direction} calls for {info['name']}{detail} "
        f"{info['path']}:{info['line']}:{info['col']}:"
    )


def format_call_hierarchy_calls(direction, item, calls):
    lines = [call_hierarchy_header(direction, item)]
    items = calls if isinstance(calls, list) else []
    other_key = "from" if direction == "incoming" else "to"
    target_info = call_hierarchy_target_info(item)
    target_path = target_info["path"] if target_info is not None else ""
    formatted = 0
    for call in items:
        if not isinstance(call, dict):
            continue
        other = call.get(other_key)
        if not isinstance(other, dict):
            continue
        info = call_hierarchy_target_info(other)
        if info is None or not info["name"] or not info["uri"]:
            continue
        formatted += 1
        detail = f" ({info['detail']})" if info["detail"] else ""
        lines.append(
            f"- {info['name']}{detail}  {info['path']}:{info['line']}:{info['col']}"
        )
        # LSP: incoming fromRanges live in `from.uri`, outgoing fromRanges
        # live in the requested item's URI (the caller), not in `to.uri`.
        if direction == "incoming":
            from_path = info["path"]
        else:
            from_path = target_path or info["path"]
        for rng in call.get("fromRanges") or []:
            if not isinstance(rng, dict):
                continue
            start = rng.get("start") or {}
            line = start.get("line", 0)
            col = start.get("character", 0)
            if not isinstance(line, int) or isinstance(line, bool):
                line = 0
            if not isinstance(col, int) or isinstance(col, bool):
                col = 0
            lines.append(f"    from {from_path}:{line + 1}:{col + 1}")
    lines.append(f"--- {formatted} {direction} calls ---")
    return lines


BATCH_ALLOWED_FIELDS = {
    "id",
    "cmd",
    "file",
    "line",
    "col",
    "query",
    "limit",
    "scope",
    "class",
    "container",
    "module",
    "exact",
    "kind",
    "new_name",
    "apply",
    "profile",
    "enclosing",
    "files",
    "count",
    "follow_declaration",
}

WORKSPACE_SYMBOL_COMMAND = "enforceScriptLsp.workspaceSymbols"
WORKSPACE_SYMBOL_SCOPES = ("all", "root", "deps")
WORKSPACE_SYMBOL_KINDS = (
    "class",
    "enum",
    "function",
    "method",
    "field",
    "variable",
    "enumvariant",
)
WORKSPACE_SYMBOL_MAX_LIMIT = 1000
WORKSPACE_SYMBOL_DEFAULT_LIMIT = 200
WORKSPACE_SYMBOL_FALLBACK_WARNING = (
    "server does not support enforceScriptLsp.workspaceSymbols; "
    "filtering client-side after cap 200"
)
WORKSPACE_SYMBOL_FALLBACK_CLASS_NOTE = (
    "; --class degrades to exact containerName filter without ancestor hierarchy"
)


def workspace_symbol_fallback_warning(symbol_class):
    if symbol_class is not None:
        return WORKSPACE_SYMBOL_FALLBACK_WARNING + WORKSPACE_SYMBOL_FALLBACK_CLASS_NOTE
    return WORKSPACE_SYMBOL_FALLBACK_WARNING


WORKSPACE_SYMBOL_KIND_BY_LSP = {
    5: "class",
    6: "method",
    8: "field",
    10: "enum",
    12: "function",
    13: "variable",
    22: "enumvariant",
}


def normalize_workspace_symbol_scope(value):
    if value is None:
        return None
    if not isinstance(value, str):
        raise CommandError("'scope' must be a string")
    normalized = value.strip().lower()
    if normalized not in WORKSPACE_SYMBOL_SCOPES:
        raise CommandError(
            f"unknown scope '{value}' (expected all, root or deps)"
        )
    return normalized


def normalize_workspace_symbol_kind(value):
    if value is None:
        return None
    if not isinstance(value, str):
        raise CommandError("'kind' must be a string")
    normalized = value.strip().lower()
    if normalized not in WORKSPACE_SYMBOL_KINDS:
        raise CommandError(
            f"unknown kind '{value}' (expected class, enum, function, method, "
            "field, variable or enumvariant)"
        )
    return normalized


def normalize_workspace_symbol_name(value, field):
    if value is None:
        return None
    if not isinstance(value, str):
        raise CommandError(f"'{field}' must be a string")
    trimmed = value.strip()
    if not trimmed:
        raise CommandError(f"'{field}' must not be empty")
    return trimmed


def normalize_workspace_symbol_limit(value):
    if value is None:
        return None
    if not isinstance(value, int) or isinstance(value, bool):
        raise CommandError("'limit' must be an integer")
    if value < 0:
        raise CommandError("'limit' must not be negative")
    if value > WORKSPACE_SYMBOL_MAX_LIMIT:
        raise CommandError(
            f"'limit' must not exceed {WORKSPACE_SYMBOL_MAX_LIMIT}"
        )
    return value


def validate_workspace_symbol_options(query, symbol_class, container):
    if symbol_class is not None and container is not None:
        raise CommandError("'class' and 'container' cannot be used together")
    if symbol_class is not None and "." in query:
        class_part = query.split(".", 1)[0].strip()
        if class_part.lower() != symbol_class.lower():
            raise CommandError(
                f"query class '{class_part}' does not match 'class' "
                f"'{symbol_class}'"
            )


def validate_batch_request(req):
    if not isinstance(req, dict):
        raise CommandError("request must be a JSON object")
    unknown = sorted(field for field in req if field not in BATCH_ALLOWED_FIELDS)
    if unknown:
        raise CommandError(f"unknown field '{unknown[0]}'")
    if not isinstance(req.get("cmd"), str) or not req.get("cmd"):
        raise CommandError("'cmd' is required string")
    for field in (
        "cmd",
        "file",
        "query",
        "scope",
        "class",
        "container",
        "module",
        "kind",
        "new_name",
        "profile",
    ):
        value = req.get(field)
        if value is not None and not isinstance(value, str):
            raise CommandError(f"'{field}' must be a string")
    for field in ("line", "col", "limit"):
        value = req.get(field)
        if value is not None and (
            isinstance(value, bool) or not isinstance(value, int)
        ):
            raise CommandError(f"'{field}' must be an integer")
    for field in (
        "apply",
        "enclosing",
        "files",
        "count",
        "follow_declaration",
        "exact",
    ):
        value = req.get(field)
        if value is not None and not isinstance(value, bool):
            raise CommandError(f"'{field}' must be a boolean")
    if req.get("files") is True and req.get("count") is True:
        raise CommandError("'files' and 'count' are mutually exclusive")
    normalize_workspace_symbol_scope(req.get("scope"))
    normalize_workspace_symbol_kind(req.get("kind"))
    symbol_class = normalize_workspace_symbol_name(req.get("class"), "class")
    container = normalize_workspace_symbol_name(req.get("container"), "container")
    normalize_workspace_symbol_name(req.get("module"), "module")
    query = req.get("query")
    if not isinstance(query, str):
        query = ""
    validate_workspace_symbol_options(query, symbol_class, container)
    if canonical_cmd(req.get("cmd")) == "symbols":
        normalize_workspace_symbol_limit(req.get("limit"))
    return req


def workspace_symbol_custom_unsupported(err, kind):
    if kind != "rpc":
        return False
    message = str(err or "").lower()
    return (
        "unknown command" in message
        or "method not found" in message
        or "not found" in message
        or "unsupported" in message
        or "invalid command" in message
        or "-32601" in message
    )


def workspace_symbol_origin(uri, root, deps):
    path = uri_to_path(uri) if isinstance(uri, str) else None
    if path is None:
        return "dep"
    path_text = str(path)
    for dep in deps or []:
        try:
            dep_text = str(Path(dep).expanduser().resolve())
        except OSError:
            dep_text = str(dep)
        prefix = dep_text.rstrip("/") + "/"
        if path_text.startswith(prefix):
            return "dep"
    if root is not None:
        try:
            root_text = str(Path(root).expanduser().resolve())
        except OSError:
            root_text = str(root)
        if path_text.startswith(root_text.rstrip("/") + "/"):
            return "project"
    return "dep"


def workspace_symbol_module_name(uri):
    path = uri_to_path(uri) if isinstance(uri, str) else None
    if path is None:
        return None
    for directory in (path.parent, *path.parent.parents):
        if (directory / "config.cpp").is_file():
            return directory.name or None
    return None


def workspace_symbol_match_quality(name, query_lower):
    if not query_lower:
        return 2
    lowered = name.lower()
    if lowered == query_lower:
        return 0
    if lowered.startswith(query_lower):
        return 1
    return 2


def filter_workspace_symbols_fallback(
    symbols,
    query,
    scope,
    symbol_class,
    container,
    module,
    exact,
    kind,
    limit,
    root,
    deps,
):
    if not isinstance(symbols, list):
        return []
    query = query or ""
    dotted_query = "." in query
    member_query = query
    class_filter = symbol_class.lower() if isinstance(symbol_class, str) else None
    if dotted_query:
        class_part, _sep, member_query = query.partition(".")
        if class_filter is None:
            class_filter = class_part.strip().lower()
    container_filter = container.lower() if isinstance(container, str) else None
    module_filter = module.lower() if isinstance(module, str) else None
    query_lower = member_query.strip().lower()
    exact_target = query_lower
    filtered = []
    for sym in symbols:
        if not isinstance(sym, dict):
            continue
        name = sym.get("name")
        if not isinstance(name, str):
            continue
        container_name = sym.get("containerName")
        container_lower = (
            container_name.lower() if isinstance(container_name, str) else None
        )
        if class_filter is not None and container_lower != class_filter:
            continue
        if container_filter is not None and container_lower != container_filter:
            continue
        if dotted_query and query_lower and query_lower not in name.lower():
            continue
        if exact:
            name_lower = name.lower()
            if dotted_query:
                if name_lower not in (
                    query.strip().lower(),
                    member_query.strip().lower(),
                ):
                    continue
            elif name_lower != exact_target:
                continue
        if kind is not None:
            kind_name = WORKSPACE_SYMBOL_KIND_BY_LSP.get(sym.get("kind"))
            if kind_name != kind:
                continue
        loc = sym.get("location") or {}
        uri = loc.get("uri", "")
        origin = workspace_symbol_origin(uri, root, deps)
        if scope == "root" and origin != "project":
            continue
        if scope == "deps" and origin != "dep":
            continue
        if module_filter is not None:
            module_name = workspace_symbol_module_name(uri)
            if module_name is None or module_name.lower() != module_filter:
                continue
        filtered.append((sym, origin, uri))
    filtered.sort(
        key=lambda item: (
            workspace_symbol_match_quality(item[0].get("name", ""), query_lower),
            0 if item[1] == "project" else 1,
            str(item[0].get("name", "")).lower(),
            str(item[0].get("name", "")),
            item[2],
            (item[0].get("location") or {}).get("range", {})
            .get("start", {})
            .get("line", 0),
            (item[0].get("location") or {}).get("range", {})
            .get("start", {})
            .get("character", 0),
        )
    )
    result = [item[0] for item in filtered]
    if limit is not None:
        effective = limit if limit > 0 else WORKSPACE_SYMBOL_DEFAULT_LIMIT
        result = result[:effective]
    return result


def format_symbol_human(sym):
    raw_kind = sym.get("kind")
    kind_label = SYMBOL_KIND.get(raw_kind, str(raw_kind))
    loc = sym.get("location") or {}
    sym_uri = loc.get("uri", "")
    rng = loc.get("range") or {}
    start = rng.get("start") or {}
    line_no = start.get("line", -1) + 1
    col_no = start.get("character", -1) + 1
    name = sym.get("name", "")
    container = sym.get("containerName")
    container_part = f" ({container})" if container else ""
    extended = any(
        key in sym for key in ("origin", "module", "relation", "declaration")
    )
    if not extended:
        return (
            f"{kind_label:10} {name}{container_part}  "
            f"{sym_uri}:{line_no}:{col_no}"
        )
    extras = []
    relation = sym.get("relation")
    declaration = sym.get("declaration")
    if relation is not None or declaration is not None:
        extras.append(f"[{relation or ''}:{declaration or ''}]")
    origin = sym.get("origin")
    module = sym.get("module")
    if origin is not None or module is not None:
        if origin is not None and module:
            origin_text = f"{origin}:{module}"
        elif origin is not None:
            origin_text = str(origin)
        else:
            origin_text = str(module)
        extras.append(f"[{origin_text}]")
    suffix = (" " + " ".join(extras)) if extras else ""
    return (
        f"{str(kind_label).lower():10} {name}{container_part}{suffix}  "
        f"{sym_uri}:{line_no}:{col_no}"
    )


def fallback_workspace_symbols(
    session,
    resp,
    query,
    limit,
    scope,
    symbol_class,
    container,
    module,
    exact,
    kind,
):
    res, err, err_kind = session.request_result(
        "workspace/symbol", {"query": query}, timeout=120.0
    )
    if err is not None:
        raise CommandError(err, kind=err_kind)
    symbols = filter_workspace_symbols_fallback(
        res,
        query,
        scope,
        symbol_class,
        container,
        module,
        exact,
        kind,
        limit,
        getattr(session, "root", None),
        getattr(session, "deps", []) or [],
    )
    resp["result"] = symbols
    resp["_symbols_empty"] = not symbols
    resp["warning"] = workspace_symbol_fallback_warning(symbol_class)
    resp["ok"] = True
    return resp


def run_symbols_command(
    session,
    resp,
    query,
    limit,
    scope,
    symbol_class,
    container,
    module,
    exact,
    kind,
):
    extended = (
        scope is not None
        or symbol_class is not None
        or container is not None
        or module is not None
        or exact
        or kind is not None
        or limit is not None
        or "." in query
    )
    session.ensure_initialized()
    if not extended:
        res, err, err_kind = session.request_result(
            "workspace/symbol", {"query": query}, timeout=120.0
        )
        if err is not None:
            raise CommandError(err, kind=err_kind)
        raw_empty = not bool(res)
        resp["result"] = res
        resp["_symbols_empty"] = raw_empty
        resp["ok"] = True
        return resp

    payload = {"query": query}
    if scope is not None:
        payload["scope"] = scope
    if symbol_class is not None:
        payload["class"] = symbol_class
    if container is not None:
        payload["container"] = container
    if module is not None:
        payload["module"] = module
    if exact:
        payload["exact"] = True
    if kind is not None:
        payload["kind"] = kind
    if limit is not None:
        payload["limit"] = limit
    res, err, err_kind = session.request_result(
        "workspace/executeCommand",
        {"command": WORKSPACE_SYMBOL_COMMAND, "arguments": [payload]},
        timeout=120.0,
    )
    if err is not None:
        if workspace_symbol_custom_unsupported(err, err_kind):
            return fallback_workspace_symbols(
                session,
                resp,
                query,
                limit,
                scope,
                symbol_class,
                container,
                module,
                exact,
                kind,
            )
        raise CommandError(err, kind=err_kind)
    if res is None:
        return fallback_workspace_symbols(
            session,
            resp,
            query,
            limit,
            scope,
            symbol_class,
            container,
            module,
            exact,
            kind,
        )
    if not isinstance(res, dict) or not isinstance(res.get("symbols"), list):
        raise CommandError(
            "unexpected enforceScriptLsp.workspaceSymbols result", kind="rpc"
        )
    symbols = res["symbols"]
    resp["result"] = symbols
    resp["_symbols_empty"] = not symbols
    hint = res.get("hint")
    if isinstance(hint, str) and hint:
        resp["hint"] = hint
    resp["ok"] = True
    return resp


def execute_command(
    session,
    cmd_raw,
    *,
    file_spec=None,
    line=None,
    col=None,
    query="",
    limit=None,
    scope=None,
    symbol_class=None,
    container=None,
    module=None,
    exact=False,
    kind=None,
    new_name=None,
    apply=False,
    profile=None,
    follow_declaration=False,
    enclosing=False,
    files=False,
    count=False,
):
    cmd = canonical_cmd(cmd_raw) if isinstance(cmd_raw, str) else cmd_raw
    if not isinstance(cmd, str) or cmd not in COMMANDS:
        return {
            "cmd": cmd_raw,
            "ok": False,
            "result": None,
            "error": f"unknown cmd: {cmd_raw}",
            "_error_kind": "command",
        }
    resp = {"cmd": cmd, "ok": False, "result": None}
    try:
        if files and count:
            raise CommandError("'files' and 'count' are mutually exclusive")
        if cmd in POSITION_COMMANDS:
            if (
                not isinstance(line, int)
                or isinstance(line, bool)
                or not isinstance(col, int)
                or isinstance(col, bool)
            ):
                raise CommandError("'line' and 'col' are required integers")
        if cmd == "code-action":
            if not isinstance(line, int) or isinstance(line, bool):
                raise CommandError("'line' is required integer")
        if cmd == "symbols":
            if query is None:
                query = ""
            if not isinstance(query, str):
                raise CommandError("'query' must be a string")
            scope = normalize_workspace_symbol_scope(scope)
            symbol_class = normalize_workspace_symbol_name(symbol_class, "class")
            container = normalize_workspace_symbol_name(container, "container")
            module = normalize_workspace_symbol_name(module, "module")
            if exact is None:
                exact = False
            if not isinstance(exact, bool):
                raise CommandError("'exact' must be a boolean")
            kind = normalize_workspace_symbol_kind(kind)
            limit = normalize_workspace_symbol_limit(limit)
            validate_workspace_symbol_options(query, symbol_class, container)
        if cmd == "rename":
            if not isinstance(new_name, str) or not new_name:
                raise CommandError("'new_name' is required")

        path = None
        if cmd != "symbols":
            path = resolve_query_file(session.root, file_spec)
        if profile is not None:
            err = session.set_profile(profile)
            if err is not None:
                raise CommandError(err, kind="profile")

        if cmd == "symbols":
            return run_symbols_command(
                session,
                resp,
                query,
                limit,
                scope,
                symbol_class,
                container,
                module,
                exact,
                kind,
            )

        uri = session.open_file(path)
        resp["_uri"] = uri
        eff_line, eff_col = line, col
        if cmd in HINT_COMMANDS:
            hint, follow_info = compute_signature_hint(
                session, uri, line, col, bool(follow_declaration)
            )
            if hint is not None:
                resp["hint"] = hint
            if follow_info is not None:
                resp["followed_from"] = {"line": line, "col": col}
                resp["_follow_name"] = follow_info["name"]
                resp["_follow_line"] = follow_info["line"]
                resp["_follow_col"] = follow_info["col"]
                eff_line = follow_info["line"]
                eff_col = follow_info["col"]
        resp["_effective_line"] = eff_line
        resp["_effective_col"] = eff_col
        pos = None
        if eff_line is not None and eff_col is not None:
            pos = {"line": eff_line - 1, "character": eff_col - 1}

        if cmd == "diagnostics":
            diags = session.wait_diagnostics(uri)
            if diags is None:
                raise CommandError("timeout waiting for diagnostics", kind="timeout")
            resp["result"] = diags
        elif cmd == "goto":
            res, err, kind = session.request_result(
                "textDocument/definition",
                {"textDocument": {"uri": uri}, "position": pos},
            )
            if err is not None:
                raise CommandError(err, kind=kind)
            resp["result"] = res
        elif cmd == "hover":
            res, err, kind = session.request_result(
                "textDocument/hover",
                {"textDocument": {"uri": uri}, "position": pos},
            )
            if err is not None:
                raise CommandError(err, kind=kind)
            resp["result"] = res
        elif cmd == "references":
            res, err, kind = session.request_result(
                "textDocument/references",
                {
                    "textDocument": {"uri": uri},
                    "position": pos,
                    "context": {"includeDeclaration": True},
                },
            )
            if err is not None:
                raise CommandError(err, kind=kind)
            resp["result"] = res
            hover_res, hover_err, _ = session.request_result(
                "textDocument/hover",
                {"textDocument": {"uri": uri}, "position": pos},
            )
            if hover_err is None:
                summary = hover_summary(hover_res)
                if summary:
                    resp["resolved"] = summary
        elif cmd == "implementation":
            res, err, kind = session.request_result(
                "textDocument/implementation",
                {"textDocument": {"uri": uri}, "position": pos},
            )
            if err is not None:
                raise CommandError(err, kind=kind)
            resp["result"] = res
        elif cmd == "type-definition":
            res, err, kind = session.request_result(
                "textDocument/typeDefinition",
                {"textDocument": {"uri": uri}, "position": pos},
            )
            if err is not None:
                raise CommandError(err, kind=kind)
            resp["result"] = res
        elif cmd in ("incoming-calls", "outgoing-calls"):
            items, err, kind = session.request_result(
                "textDocument/prepareCallHierarchy",
                {"textDocument": {"uri": uri}, "position": pos},
            )
            if err is not None:
                raise CommandError(err, kind=kind)
            if not isinstance(items, list) or not items:
                resp["result"] = None
                resp["_prepare_empty"] = True
            else:
                item = items[0]
                resp["_call_item"] = item
                method = (
                    "callHierarchy/incomingCalls"
                    if cmd == "incoming-calls"
                    else "callHierarchy/outgoingCalls"
                )
                res, err, kind = session.request_result(method, {"item": item})
                if err is not None:
                    raise CommandError(err, kind=kind)
                resp["result"] = res
        elif cmd == "document-symbols":
            res, err, kind = session.request_document_symbols(uri)
            if err is not None:
                raise CommandError(err, kind=kind)
            resp["result"] = res
        elif cmd == "rename":
            res, err, kind = session.request_result(
                "textDocument/rename",
                {
                    "textDocument": {"uri": uri},
                    "position": pos,
                    "newName": new_name,
                },
            )
            if err is not None:
                raise CommandError(err, kind=kind)
            changes = workspace_edit_changes(res) if res else {}
            total = sum(len(v) for v in changes.values())
            if res and apply:
                applied = apply_workspace_edits(changes)
                resp["result"] = {
                    "applied": True,
                    "applied_edits": applied,
                    "total_edits": total,
                    "workspace_edit": res,
                }
                resp["_workspace_edit"] = res
                resp["_applied"] = applied
                resp["_apply"] = True
            else:
                resp["result"] = res
                resp["_workspace_edit"] = res
                resp["_apply"] = False
        elif cmd == "completion":
            res, err, kind = session.request_result(
                "textDocument/completion",
                {"textDocument": {"uri": uri}, "position": pos},
            )
            if err is not None:
                raise CommandError(err, kind=kind)
            resp["result"] = res
        elif cmd == "inlay-hints":
            res, err, kind = session.request_result(
                "textDocument/inlayHint",
                {
                    "textDocument": {"uri": uri},
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 100000, "character": 0},
                    },
                },
            )
            if err is not None:
                raise CommandError(err, kind=kind)
            resp["result"] = res
        elif cmd == "code-action":
            diags = session.wait_diagnostics(uri)
            if diags is None:
                diags = []
            line_index = eff_line - 1
            relevant = [
                d
                for d in diags
                if d["range"]["start"]["line"] <= line_index <= d["range"]["end"]["line"]
            ]
            res, err, kind = session.request_result(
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
            if err is not None:
                raise CommandError(err, kind=kind)
            resp["result"] = res
        if cmd in ("references", "implementation"):
            if enclosing or files or count:
                locs = (
                    locations_from_result(resp.get("result"))
                    if resp.get("result")
                    else []
                )
                if files:
                    resp["files"] = group_locations_by_file(locs)
                    resp["count"] = len(locs)
                elif count:
                    resp["count"] = len(locs)
                elif enclosing:
                    resp["enclosing"] = [
                        enclosing_for_location(session, loc) for loc in locs
                    ]
        resp["ok"] = True
        return resp
    except CommandError as exc:
        resp["ok"] = False
        resp["error"] = str(exc)
        resp["_error_kind"] = exc.kind
        return resp
    except Exception as exc:
        resp["ok"] = False
        resp["error"] = f"{type(exc).__name__}: {exc}"
        resp["_error_kind"] = "internal"
        return resp


def json_response(resp, id_value=None, include_id=False):
    out = {}
    if include_id:
        out["id"] = id_value
    out["cmd"] = resp.get("cmd")
    out["ok"] = bool(resp.get("ok"))
    if resp.get("ok"):
        out["result"] = resp.get("result")
    if resp.get("error") is not None:
        out["error"] = resp.get("error")
    for key in (
        "resolved",
        "hint",
        "warning",
        "followed_from",
        "enclosing",
        "files",
        "count",
    ):
        if resp.get(key) is not None:
            out[key] = resp[key]
    return out


def print_json_line(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def render_locations_human(
    res,
    empty_msg,
    summary_word,
    miss_kind,
    uri,
    line,
    col,
    files_mode=False,
    count_mode=False,
    enclosing=None,
):
    locs = locations_from_result(res) if res else []
    if not locs:
        if count_mode or files_mode:
            print(f"--- 0 {summary_word} ---")
        else:
            print(empty_msg)
            if uri is not None and line is not None and col is not None:
                print_miss_hint(uri, line, col, miss_kind)
        return
    if files_mode:
        for entry in group_locations_by_file(locs):
            print(f"{entry['count']}  {entry['path']}")
    elif not count_mode:
        for idx, loc in enumerate(locs):
            r = loc["range"]["start"]
            if enclosing is not None:
                display = location_display_path(loc.get("uri", ""))
                enc = enclosing[idx] if idx < len(enclosing) else None
                suffix = f"  [{enc}]" if enc else ""
                print(f"{display}:{r['line'] + 1}:{r['character'] + 1}{suffix}")
            else:
                print(f"{loc['uri']}:{r['line'] + 1}:{r['character'] + 1}")
    print(f"--- {len(locs)} {summary_word} ---")


def render_human(session, resp, files_mode=False, count_mode=False):
    cmd = resp.get("cmd")
    if resp.get("warning"):
        print(f"warning: {resp['warning']}", file=sys.stderr)
    if resp.get("hint") and cmd != "symbols":
        print(f"lsp_query hint: {resp['hint']}", file=sys.stderr)
    if resp.get("_follow_name"):
        print(
            f"lsp_query: following declaration '{resp['_follow_name']}' "
            f"to {resp['_follow_line']}:{resp['_follow_col']}",
            file=sys.stderr,
        )
    ok = bool(resp.get("ok"))
    result = resp.get("result")
    uri = resp.get("_uri")
    eff_line = resp.get("_effective_line")
    eff_col = resp.get("_effective_col")
    if not ok:
        message = resp.get("error") or "unknown error"
        if cmd == "rename":
            print(f"rename error: {message}", file=sys.stderr)
            if "No renameable symbol" in str(message) and uri is not None:
                print_miss_hint(uri, eff_line, eff_col, "rename")
        else:
            print(f"lsp_query error: {message}", file=sys.stderr)
        return

    if cmd == "diagnostics":
        diags = result if ok and isinstance(result, list) else []
        errors = warnings = 0
        for d in sorted(diags, key=lambda d: d["range"]["start"]["line"]):
            line_no = d["range"]["start"]["line"] + 1
            sev = d.get("severity")
            if sev == 1:
                errors += 1
            elif sev == 2:
                warnings += 1
            print(f"{SEVERITY.get(sev, '?'):5} {line_no:>5}: {d['message']}")
        print(f"--- {errors} errors, {warnings} warnings, {len(diags)} total ---")
        return

    if cmd == "goto":
        if ok and isinstance(result, dict) and result.get("uri"):
            r = result["range"]["start"]
            print(f"{result['uri']}:{r['line'] + 1}:{r['character'] + 1}")
        else:
            print("(no definition found)")
            if uri is not None and eff_line is not None and eff_col is not None:
                print_miss_hint(uri, eff_line, eff_col, "definition")
        return

    if cmd == "hover":
        if ok and isinstance(result, dict) and "contents" in result:
            c = result["contents"]
            if isinstance(c, dict):
                print(c.get("value", str(c)))
            else:
                print(c)
        else:
            print("(no hover info)")
            if uri is not None and eff_line is not None and eff_col is not None:
                print_miss_hint(uri, eff_line, eff_col, "hover")
        return

    if cmd == "references":
        if resp.get("resolved"):
            print(f"resolved: {resp['resolved']}")
        render_locations_human(
            result if ok else None,
            "(no references found)",
            "references",
            "references",
            uri,
            eff_line,
            eff_col,
            files_mode,
            count_mode,
            resp.get("enclosing"),
        )
        return

    if cmd == "implementation":
        render_locations_human(
            result if ok else None,
            "(no implementations found)",
            "locations",
            "implementation",
            uri,
            eff_line,
            eff_col,
            files_mode,
            count_mode,
            resp.get("enclosing"),
        )
        return

    if cmd == "type-definition":
        render_locations_human(
            result if ok else None,
            "(no type definition found)",
            "locations",
            "type definition",
            uri,
            eff_line,
            eff_col,
            files_mode,
            count_mode,
        )
        return

    if cmd in ("incoming-calls", "outgoing-calls"):
        direction = "incoming" if cmd == "incoming-calls" else "outgoing"
        if resp.get("_prepare_empty"):
            print("(no call hierarchy item found)")
            if uri is not None and eff_line is not None and eff_col is not None:
                print_miss_hint(uri, eff_line, eff_col, "call hierarchy")
            return
        item = resp.get("_call_item")
        calls = result if ok and isinstance(result, list) else []
        if not calls:
            info = call_hierarchy_target_info(item)
            if info is not None:
                print(call_hierarchy_header(direction, item))
            print(f"(no {direction} calls found)")
            print(f"--- 0 {direction} calls ---")
            return
        for line in format_call_hierarchy_calls(direction, item, calls):
            print(line)
        return

    if cmd == "document-symbols":
        if not ok or not result:
            print("(no symbols found)")
            return
        for sym in result:
            _print_document_symbol(sym, 0)
        return

    if cmd == "symbols":
        res = result if ok and isinstance(result, list) else []
        if not ok or not res or resp.get("_symbols_empty", False):
            print("(no symbols found)")
            if resp.get("hint"):
                print(resp["hint"])
            return
        for sym in res:
            print(format_symbol_human(sym))
        if resp.get("hint"):
            print(resp["hint"])
        print(f"--- {len(res)} symbols ---")
        return

    if cmd == "rename":
        raw_res = resp.get("_workspace_edit")
        if not raw_res:
            print("(no rename edits)")
            if uri is not None and eff_line is not None and eff_col is not None:
                print_miss_hint(uri, eff_line, eff_col, "rename")
            return
        changes = workspace_edit_changes(raw_res)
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
        if resp.get("_apply"):
            print(f"--- {total} edits, applied {resp.get('_applied', 0)} ---")
        else:
            print(f"--- {total} edits (dry-run; pass --apply to write) ---")
        return

    if cmd == "completion":
        items = None
        if ok:
            items = result.get("items") if isinstance(result, dict) else result
        if not items:
            print("(no completions)")
            return
        for item in items:
            label = item.get("label", "")
            detail = item.get("detail")
            suffix = f"  {detail}" if detail else ""
            print(f"{label}{suffix}")
        print(f"--- {len(items)} completions ---")
        return

    if cmd == "inlay-hints":
        res = result if ok else None
        if not res:
            print("(no inlay hints)")
            return
        for hint in res:
            pos = hint.get("position") or {}
            label = hint.get("label", "")
            kind = {1: "type", 2: "param"}.get(hint.get("kind"), "hint")
            print(
                f"{pos.get('line', 0) + 1}:{pos.get('character', 0) + 1} [{kind}] {label}"
            )
        print(f"--- {len(res)} inlay hints ---")
        return

    if cmd == "code-action":
        actions = result if ok else None
        actions = actions or []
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
        return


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
            "--json",
            "--batch-jsonl",
            "--follow-declaration",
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
    parser.add_argument(
        "--json",
        action="store_true",
        help="print a single JSON line instead of human-readable output",
    )
    parser.add_argument(
        "--batch-jsonl",
        action="store_true",
        help=(
            "read JSONL requests from stdin and print JSONL responses (one LSP session); "
            "fields: id, cmd, file, line, col, query, limit, scope, class, container, "
            "module, exact, kind, new_name, apply, profile, enclosing, files, count, "
            "follow_declaration; cmd accepts any CLI command including "
            "incoming-calls/outgoing-calls"
        ),
    )
    parser.add_argument(
        "--follow-declaration",
        action="store_true",
        help="if the position is inside a declaration signature, follow to the symbol name",
    )
    parser.add_argument(
        "--enclosing",
        action="store_true",
        help="annotate references/implementation locations with enclosing symbols",
    )
    sub = parser.add_subparsers(dest="cmd")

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
    r_group = r.add_mutually_exclusive_group()
    r_group.add_argument(
        "--count", action="store_true", help="print only the total count line"
    )
    r_group.add_argument(
        "--files", action="store_true", help="group locations by file path"
    )
    r.add_argument(
        "--enclosing",
        action="store_true",
        default=argparse.SUPPRESS,
        help="annotate locations with the enclosing class/method/function",
    )

    imp = sub.add_parser(
        "implementation", help="find overrides/implementations at a position"
    )
    imp.add_argument("file")
    imp.add_argument("line", type=int)
    imp.add_argument("col", type=int)
    imp_group = imp.add_mutually_exclusive_group()
    imp_group.add_argument(
        "--count", action="store_true", help="print only the total count line"
    )
    imp_group.add_argument(
        "--files", action="store_true", help="group locations by file path"
    )
    imp.add_argument(
        "--enclosing",
        action="store_true",
        default=argparse.SUPPRESS,
        help="annotate locations with the enclosing class/method/function",
    )

    td = sub.add_parser(
        "type-definition",
        aliases=("typedefinition", "type_definition"),
        help="go-to type definition at a position",
    )
    td.add_argument("file")
    td.add_argument("line", type=int)
    td.add_argument("col", type=int)

    ic = sub.add_parser(
        "incoming-calls",
        aliases=("incoming",),
        help=(
            "incoming calls for the method/function at a position "
            "(chained receiver calls are not resolved)"
        ),
    )
    ic.add_argument("file")
    ic.add_argument("line", type=int)
    ic.add_argument("col", type=int)

    oc = sub.add_parser(
        "outgoing-calls",
        aliases=("outgoing",),
        help=(
            "outgoing calls inside the method/function at a position "
            "(chained receiver calls are not resolved)"
        ),
    )
    oc.add_argument("file")
    oc.add_argument("line", type=int)
    oc.add_argument("col", type=int)

    ds = sub.add_parser(
        "document-symbols", aliases=("outline",), help="print document symbols (outline)"
    )
    ds.add_argument("file")

    sy = sub.add_parser(
        "symbols",
        help=(
            "search symbols across workspace+dependencies; extended flags or a "
            "Class.Method query use the enforceScriptLsp.workspaceSymbols command "
            "(with fallback warning when unsupported)"
        ),
        description=(
            "Search symbols across workspace and dependency roots. Bare "
            "`symbols <query>` uses standard LSP workspace/symbol; any extended flag "
            "(--scope, --class, --container, --module, --exact, --kind, --limit) or "
            "a dotted Class.Method query uses the "
            "enforceScriptLsp.workspaceSymbols command. If the server does not "
            "support that command, the CLI falls back to standard workspace/symbol "
            "with client-side filtering and prints a warning (the 200-symbol server "
            "cap may already have cut results)."
        ),
    )
    sy.add_argument("query")
    sy.add_argument(
        "--scope",
        choices=("all", "root", "deps"),
        default=None,
        help=("symbol origin scope: all (project+deps), root (project only) or "
              "deps (dependency roots only); default all"),
    )
    sy.add_argument(
        "--class",
        dest="symbol_class",
        default=None,
        metavar="NAME",
        help=("hierarchy-aware member lookup on class NAME (self + ancestors; "
              "same as Class.Method query)"),
    )
    sy.add_argument(
        "--container",
        default=None,
        metavar="NAME",
        help="exact containerName filter without hierarchy (mutually exclusive with --class)",
    )
    sy.add_argument(
        "--module",
        default=None,
        metavar="NAME",
        help="filter by module name (config.cpp directory, case-insensitive)",
    )
    sy.add_argument(
        "--exact",
        action="store_true",
        help="only exact name matches",
    )
    sy.add_argument(
        "--kind",
        choices=WORKSPACE_SYMBOL_KINDS,
        default=None,
        help="filter by symbol kind",
    )
    sy.add_argument(
        "--limit",
        type=int,
        default=None,
        metavar="N",
        help="limit number of symbols (0 = default 200, max 1000)",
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

    if args.batch_jsonl and args.cmd:
        parser.error("--batch-jsonl cannot be combined with a command")
    if not args.batch_jsonl and not args.cmd:
        parser.error("the following arguments are required: cmd")

    def make_session(root):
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
        return LspSession(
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

    if args.batch_jsonl:
        root = resolve_root_dir(args.root, verbose=args.verbose)
        session = make_session(root)
        try:
            for raw_line in sys.stdin:
                line_text = raw_line.strip()
                if (
                    not line_text
                    or line_text.startswith("#")
                    or line_text.startswith("//")
                ):
                    continue
                try:
                    req = json.loads(line_text)
                except Exception as exc:
                    print_json_line(
                        {
                            "id": None,
                            "cmd": None,
                            "ok": False,
                            "error": f"invalid JSON: {exc}",
                        }
                    )
                    continue
                if not isinstance(req, dict):
                    print_json_line(
                        {
                            "id": None,
                            "cmd": None,
                            "ok": False,
                            "error": "request must be a JSON object",
                        }
                    )
                    continue
                try:
                    validate_batch_request(req)
                except CommandError as exc:
                    print_json_line(
                        {
                            "id": req.get("id"),
                            "cmd": req.get("cmd"),
                            "ok": False,
                            "error": str(exc),
                        }
                    )
                    continue
                req_id = req.get("id")
                raw_cmd = req.get("cmd")
                req_enclosing = bool(args.enclosing)
                if "enclosing" in req and req.get("enclosing") is not None:
                    req_enclosing = bool(req.get("enclosing"))
                req_files = bool(req.get("files", False))
                req_count = bool(req.get("count", False))
                try:
                    resp = execute_command(
                        session,
                        raw_cmd,
                        file_spec=req.get("file"),
                        line=req.get("line"),
                        col=req.get("col"),
                        query=req.get("query", ""),
                        limit=req.get("limit"),
                        scope=req.get("scope"),
                        symbol_class=req.get("class"),
                        container=req.get("container"),
                        module=req.get("module"),
                        exact=req.get("exact"),
                        kind=req.get("kind"),
                        new_name=req.get("new_name"),
                        apply=bool(req.get("apply", False)),
                        profile=req.get("profile"),
                        follow_declaration=bool(req.get("follow_declaration", False)),
                        enclosing=req_enclosing,
                        files=req_files,
                        count=req_count,
                    )
                    out = json_response(resp, id_value=req_id, include_id=True)
                except Exception as exc:
                    out = {
                        "id": req_id,
                        "cmd": raw_cmd,
                        "ok": False,
                        "error": f"{type(exc).__name__}: {exc}",
                    }
                print_json_line(out)
        finally:
            session.close()
        return

    if args.cmd == "symbols":
        root = resolve_root_dir(args.root, verbose=args.verbose)
        target = None
    else:
        target = Path(args.file).expanduser().resolve()
        if not target.is_file():
            if args.json:
                resp = {
                    "cmd": canonical_cmd(args.cmd),
                    "ok": False,
                    "result": None,
                    "error": f"file not found: {target}",
                }
                print_json_line(json_response(resp, include_id=False))
                sys.exit(1)
            sys.exit(f"lsp_query: file not found: {target}")
        root = resolve_root(target, args.root, verbose=args.verbose)

    session = make_session(root)
    exit_code = 0
    try:
        if target is None:
            resp = execute_command(
                session,
                args.cmd,
                query=args.query,
                limit=args.limit,
                scope=getattr(args, "scope", None),
                symbol_class=getattr(args, "symbol_class", None),
                container=getattr(args, "container", None),
                module=getattr(args, "module", None),
                exact=bool(getattr(args, "exact", False)),
                kind=getattr(args, "kind", None),
            )
        else:
            files_flag = bool(getattr(args, "files", False))
            count_flag = bool(getattr(args, "count", False))
            resp = execute_command(
                session,
                args.cmd,
                file_spec=str(target),
                line=getattr(args, "line", None),
                col=getattr(args, "col", None),
                query=getattr(args, "query", ""),
                limit=getattr(args, "limit", None),
                new_name=getattr(args, "new_name", None),
                apply=bool(getattr(args, "apply", False)),
                follow_declaration=bool(getattr(args, "follow_declaration", False)),
                enclosing=bool(getattr(args, "enclosing", False)),
                files=files_flag,
                count=count_flag,
            )
        if args.json:
            print_json_line(json_response(resp, include_id=False))
        else:
            render_human(
                session,
                resp,
                files_mode=bool(getattr(args, "files", False)),
                count_mode=bool(getattr(args, "count", False)),
            )
        if not resp.get("ok"):
            exit_code = 1
    finally:
        session.close()
    if exit_code:
        sys.exit(exit_code)


if __name__ == "__main__":
    main()
