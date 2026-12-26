# Tutorial: Using Enforce Script LSP

This tutorial shows how to build `enforce-script-lsp`, connect it to an editor, verify
that the configuration works on a small bundled project (`examples/tutorial-mod`), and
troubleshoot the most common problems.

The server is a standard LSP server that speaks JSON-RPC over stdin/stdout. It takes
no command-line arguments and no configuration files of its own: everything is passed
in the LSP `initialize` request (`rootUri`/`workspaceFolders` and
`initializationOptions`), and most editors expose those as settings shown below.

## Table of contents

1. [Quick start with `examples/tutorial-mod`](#1-quick-start-with-examplestutorial-mod)
2. [Validating from the CLI (`tools/lsp_query.py`)](#2-validating-from-the-cli-toolslsp_querypy)
3. [Configuration reference: `settings.json` and `initializationOptions`](#3-configuration-reference-settingsjson-and-initializationoptions)
4. [How to know the configuration works](#4-how-to-know-the-configuration-works)
5. [Editor setup recipes](#5-editor-setup-recipes)
6. [Feature tour](#6-feature-tour)
7. [Troubleshooting: problems and solutions](#7-troubleshooting-problems-and-solutions)
8. [Recipes for agents and scripts (CLI, JSON, batch)](#8-recipes-for-agents-and-scripts-cli-json-batch)
9. [Extending the server](#9-extending-the-server)

---

## 1. Quick start with `examples/tutorial-mod`

### What is in the bundled example

```text
examples/
├── tutorial-deps/                         # a tiny "dependency root" (stand-in for DayZ scripts)
│   └── Scripts/4_World/TutorialDeps.c     # TutorialExternalBase/Thing + minimal engine stubs
└── tutorial-mod/                          # workspace root you open in the editor
    ├── .vscode/settings.json.example      # VS Code/Cursor settings template
    └── tutorial_mod/                      # mod root (config.cpp lives here)
        ├── config.cpp                     # CfgPatches/CfgMods, files[] → Scripts/4_World + gui
        ├── Scripts/4_World/
        │   ├── TutorialMod.c              # clean code (hover/goto/references/rename/completion)
        │   └── TutorialBroken.c           # deliberate errors/warnings (diagnostics demo)
        └── gui/
            ├── layouts/TutorialHud.layout # .layout validated against classes/styles
            └── looknfeel/tutorial.styles  # <Style Name="TutorialPanelStyle" />
```

`tutorial-mod` is self-contained: `examples/tutorial-deps` declares the external classes
used by `TutorialMod.c` (`TutorialExternalThing`, `GetExternalValue`, `CreateWidgets`,
`FindAnyWidget`, …). In a real DayZ project `dependencyRoots` points at the actual
vanilla/Expansion script directories instead.

### Step 1 — Build

```bash
cargo build --release
# binary: target/release/enforce-script-lsp (.exe on Windows)
```

For every command below, run them from the repository root and publish the binary path
to `tools/lsp_query.py`:

```bash
export REPO="$PWD"
export ENF_LSP_BIN="$REPO/target/release/enforce-script-lsp"
```

### Step 2 — Configure the workspace

Copy the example settings and replace the two `/absolute/path/...` placeholders with
really absolute paths (VS Code/Cursor does not expand variables inside
`enforceScriptLsp.dependencyRoots`):

```bash
cp examples/tutorial-mod/.vscode/settings.json.example examples/tutorial-mod/.vscode/settings.json
```

```json
{
  "enforceScriptLsp.serverPath": "/absolute/path/to/enforce-script-lsp",
  "enforceScriptLsp.dependencyRoots": [
    "/absolute/path/to/enforce-script-lsp/examples/tutorial-deps"
  ],
  "enforceScriptLsp.defaultDefines": ["FEATURE_NETWORK_RECONCILIATION"],
  "enforceScriptLsp.serverDefines": ["SERVER"],
  "enforceScriptLsp.clientDefines": [],
  "enforceScriptLsp.activeProfile": "client",
  "enforceScriptLsp.lintMaxConcat": 15,
  "enforceScriptLsp.lintMaxLogical": 15,
  "enforceScriptLsp.indexDependencyUsages": false,
  "enforceScriptLsp.cacheEnabled": true,
  "enforceScriptLsp.nonModdableClasses": [],
  "enforceScriptLsp.unknownTypeSeverity": "warning"
}
```

### Step 3 — Open `examples/tutorial-mod` in the editor

Open the **folder** `examples/tutorial-mod` (not a single file). The workspace root can
be any directory above `config.cpp`; the server discovers every `config.cpp`
recursively and resolves `files[]` against the actual directories.

For a VS Code/Cursor recipe with an already built local extension, see
[VS Code / Cursor](#vs-code--cursor). For other editors see the recipes in
[section 5](#5-editor-setup-recipes).

### Step 4 — Verify with expected results

Open `tutorial_mod/Scripts/4_World/TutorialMod.c` — it must be **clean** (0 errors,
0 warnings):

```text
--- 0 errors, 0 warnings, 0 total ---
```

Open `tutorial_mod/Scripts/4_World/TutorialBroken.c`. With `activeProfile: "client"`
you should see exactly:

```text
ERROR    13: Unknown operator '%': engine compiler rejects '%' in float context. Use Math.ModFloat(x, y) at line 13
ERROR    17: Operator '+=' not supported with array accessor [] (TODO) at line 17
ERROR    21: Engine Internal compiler error on '&=': 'float' LHS is not supported (enf_scriptcompiler.cpp:11363) at line 21
ERROR    25: Undefined member 'MissingMethod' on type 'TutorialBase' at line 25
WARN     30: array.Remove(0) is a swap-remove: the last element moves into index 0 and the order is lost. Use RemoveOrdered(0) for FIFO/ordered lists.
ERROR    34: Incompatible parameter 'count' (expected 'int', got 'string') at line 34
WARN     49: Missing ';' at line 49
--- 5 errors, 2 warnings, 7 total ---
```

Line 34 (`thing.DoWork("wrong")`) appears because `dependencyRoots` includes
`examples/tutorial-deps`. Without that root the type of `thing` is unknown, so the
call's signature is not checked and line 34 disappears.

Switch the defines profile to `server` (VS Code: Command Palette →
`Enforce Script: Set Defines Profile (Client/Server)` → `server`; CLI: `--profile server`). The
`#ifdef SERVER` block becomes active and adds one error:

```text
ERROR    42: Unknown operator '%': engine compiler rejects '%' in float context. Use Math.ModFloat(x, y) at line 42
--- 6 errors, 2 warnings, 8 total ---
```

Open `tutorial_mod/gui/layouts/TutorialHud.layout` — it must be clean:

```text
--- 0 errors, 0 warnings, 0 total ---
```

Now try navigation on `TutorialMod.c`:

| Action | Position | Expected result |
|---|---|---|
| Hover `SetHealth` call at line 76 | 76:12 | `(method) SetHealth(int value): Primitive("void")` |
| Hover `GetExternalValue` (dependency root) at line 85 | 85:27 | `(method) GetExternalValue(): Primitive("int")` |
| Go to definition of `SetHealth` call | 76:12 | `TutorialMod.c:20:2` |
| Find references of field `m_Health` | 8:6 | 5 references (lines 8, 12, 17, 22, 32) |
| Go to implementation of `GetHealth` | 15:6 | `TutorialMod.c:30:11` (override in `TutorialDerived`) |
| Go to type definition of field `m_Item` | 68:15 | `TutorialMod.c:26:1` (`TutorialDerived`) |
| Go to definition of `CreateWidgets` path | 96:70 | `TutorialHud.layout:1:1` |
| Go to definition of `FindAnyWidget("Title")` | 97:75 | `TutorialHud.layout:7:19` |
| `TutorialHud.layout`: go to `style` value | 5:12 | `tutorial.styles:3:16` (`TutorialPanelStyle`) |
| `TutorialHud.layout`: go to `scriptclass` value | 17:20 | `TutorialMod.c:56:1` (`TutorialHudHandler`) |

---

## 2. Validating from the CLI (`tools/lsp_query.py`)

`tools/lsp_query.py` opens a headless LSP session and prints the result in the terminal.
It reads `<root>/.vscode/settings.json` (`enforceScriptLsp.*` keys), detects the workspace
root from `--root` or from the target file, and is the quickest way to check that a
configuration works without starting an editor.

Positions are **1-based** (`line col`), and a tab counts as **one** character — the same
positions an LSP client sends. Use `--root` explicitly inside a git repository: automatic
root detection picks the nearest `.git` directory first (which would be the LSP
repository itself for the bundled example).

```bash
# Diagnostics (client profile is activeProfile from settings)
python3 tools/lsp_query.py --root examples/tutorial-mod \
  diagnostics examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialBroken.c

# Server defines profile
python3 tools/lsp_query.py --root examples/tutorial-mod --profile server \
  diagnostics examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialBroken.c

# Hover / goto / references / implementation / type-definition
F=examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialMod.c
python3 tools/lsp_query.py --root examples/tutorial-mod hover "$F" 76 12
python3 tools/lsp_query.py --root examples/tutorial-mod goto "$F" 76 12
python3 tools/lsp_query.py --root examples/tutorial-mod references "$F" 8 6
python3 tools/lsp_query.py --root examples/tutorial-mod implementation "$F" 15 6
python3 tools/lsp_query.py --root examples/tutorial-mod type-definition "$F" 68 15

# Symbols / outline / completion
python3 tools/lsp_query.py --root examples/tutorial-mod document-symbols "$F"
python3 tools/lsp_query.py --root examples/tutorial-mod symbols TutorialExternal --limit 5
python3 tools/lsp_query.py --root examples/tutorial-mod completion "$F" 77 12

# Inlay hints (parameter names and inferred `auto` types)
python3 tools/lsp_query.py --root examples/tutorial-mod inlay-hints "$F"

# Code action for the missing-semicolon warning on TutorialBroken.c:49
python3 tools/lsp_query.py --root examples/tutorial-mod \
  code-action examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialBroken.c 49

# Rename (dry-run by default; add --apply to write edits)
python3 tools/lsp_query.py --root examples/tutorial-mod rename "$F" 15 6 GetHitPoints

# Call hierarchy (methods/functions: incoming callers / outgoing callees)
python3 tools/lsp_query.py --root examples/tutorial-mod incoming-calls "$F" 20 7
python3 tools/lsp_query.py --root examples/tutorial-mod outgoing-calls "$F" 73 7

# Layout diagnostics and navigation
L=examples/tutorial-mod/tutorial_mod/gui/layouts/TutorialHud.layout
python3 tools/lsp_query.py --root examples/tutorial-mod diagnostics "$L"
python3 tools/lsp_query.py --root examples/tutorial-mod goto "$L" 5 12
python3 tools/lsp_query.py --root examples/tutorial-mod goto "$L" 17 20

# Show the resolved root, dependencyRoots, profiles and initializationOptions
python3 tools/lsp_query.py --root examples/tutorial-mod --verbose \
  diagnostics examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialBroken.c
```

`--verbose` prints a block like:

```text
lsp_query: root=/.../examples/tutorial-mod
lsp_query: dependencyRoots=['/.../examples/tutorial-deps']
lsp_query: defaultDefines=['FEATURE_NETWORK_RECONCILIATION']
lsp_query: activeProfile=client
lsp_query: serverDefines=['SERVER']
lsp_query: clientDefines=[]
lsp_query: server pid=... bin=... sha256=... logs=/var/logs/enforce-script-lsp
lsp_query: initialize options: {"dependencyRoots": [...], ...}
lsp_query: index ready in ...: Enforce Script LSP initialized (N indexed symbols)
```

Useful flags:

| Flag | Meaning |
|---|---|
| `--root DIR` | Workspace root (overrides auto-detection). |
| `--profile client\|server` | Active defines profile for the query. |
| `--define NAME` | Extra preprocessor define for this query (repeatable). |
| `--server-define NAME`, `--server-defines A,B` | Extra server-profile defines. |
| `--max-concat N`, `--max-logical N` | Override lint chain thresholds. |
| `--index-dependency-usages` | Collect find-references usages inside dependency roots (slower, more memory). |
| `--no-cache` | Do not read/write the persistent dependency snapshot cache. |
| `--diagnose-dependency-roots` | Publish diagnostics for dependency-root files too (off by default). |
| `--verbose` | Print resolved root/settings/profiles, server binary fingerprint/pid/log dir, initialize options and timings. |
| `--json` | Print one JSON object (`{"cmd","ok","result",...}`) instead of human text; hints/errors stay off stdout. |
| `--batch-jsonl` | Read one JSON request per line from stdin and write one JSON response per line from a single LSP session. `cmd` can be any CLI command, including `incoming-calls`/`outgoing-calls`. Allowed fields: `id`, `cmd`, `file` (relative to `--root` or absolute), `line`, `col`, `query`, `limit`, `scope`, `class`, `container`, `module`, `exact`, `kind`, `new_name`, `apply`, `profile`, `enclosing`, `files`, `count`, `follow_declaration`; unknown/mistyped fields return `ok:false` for that line without stopping the batch. |
| `--follow-declaration` | For `hover`/`references`/`implementation`/`goto`/`type-definition`/`incoming-calls`/`outgoing-calls`: if the position falls inside a declaration signature (return type/modifiers), follow it to the symbol name automatically. |
| `--files`, `--count` | For `references`/`implementation`: group locations per file (`N  path`) or print only the total count. With `--json`/batch they add `"files": [{"path","count"}]` + `"count"` (or only `"count"`); `--enclosing` is skipped in these modes. |
| `--enclosing` | For `references`/`implementation`: append the nearest enclosing symbol, e.g. `path/File.c:12:9  [Class.Method]` (`[Class]` for class-level code, `[Function]` for top-level functions). Also available as a per-request `"enclosing": true` field in batch mode and as an `"enclosing"` array in JSON output. |

Notes on output:

- `document-symbols` and `symbols` print the **name** position (`selectionRange` for document
  symbols, name span for workspace symbols), so `file:line:col` from their output can be passed
  directly to `hover`/`references`/`implementation`.
- `symbols` flags: `--scope {all,root,deps}`, `--class NAME` (hierarchy-aware: class +
  ancestors including `Class`, `origin|parent × inherit|modded`), `--container NAME` (exact
  `containerName`, no hierarchy; mutually exclusive with `--class`), `--module NAME`
  (`OneShotDevaliada`, `tR_Custom`, dependency config dir/addon), `--exact`, `--kind
  {class,enum,function,method,field,variable,enumvariant}`, `--limit N` (0 = 200, max 1000).
  A dotted `Class.Method` query works without `--class`. Any extended flag or dotted query
  uses `enforceScriptLsp.workspaceSymbols` and prints `[relation:declaration]
  [origin:module]`; bare `symbols <query>` uses standard `workspace/symbol`. Extended
  output examples:
  ```bash
  python3 tools/lsp_query.py --root ... symbols OSD_ObjectiveDispatch.Check
  # method Check (OSD_ObjectiveDispatch) [origin:inherit] [project:OneShotDevaliada] ...
  python3 tools/lsp_query.py --root ... symbols PlayerBase.Cast
  # method Cast (Class) [parent:inherit] [dep:scripts] .../1_core/proto/enscript.c:94:15
  python3 tools/lsp_query.py --root ... symbols Check --exact --scope root
  python3 tools/lsp_query.py --root ... symbols Cancel --class OSD_QuestInstance --module OneShotDevaliada --exact
  python3 tools/lsp_query.py --root ... symbols Class.Check   # empty + hint with --container/--scope/implementation
  ``` Positions on a declaration signature
  (return type, `static`, field type) get a hint in `lsp_query hint:` form; use
  `--follow-declaration` to jump to the name automatically.
- `incoming-calls` / `outgoing-calls` (aliases `incoming` / `outgoing`) run the LSP call
  hierarchy (`textDocument/prepareCallHierarchy` + `callHierarchy/incomingCalls` /
  `outgoingCalls`) for a method/function at the position (declaration name or call site):
  ```
  incoming calls for SetHealth (TutorialBase) .../TutorialMod.c:20:7:
  - Init (TutorialMod)  .../TutorialMod.c:73:7
      from .../TutorialMod.c:76:10
  --- 1 incoming calls ---
  ```
  Hover out the caller/callee item to see its declaration (name position); `from` lines are
  the call sites inside the caller. Overrides are aggregated as one callable family (incoming
  calls on `TutorialBase.GetHealth` include calls through `TutorialDerived`), and a `super.Method`
  call points to the base/plain declaration. Limitations: call hierarchy covers methods/functions
  only; calls inside dependency roots are listed only when `indexDependencyUsages` is enabled;
  member calls on chains/literals/call results (for example
  `GetGame().GetWorkspace().CreateWidgets(...)` or `TutorialTextWidget.Cast(...)`) have no
  resolved receiver identity in the index and are not included.
- `references` starts with a `resolved: ...` line (short hover summary of the symbol at the
  query position), e.g. `resolved: (class) OSD_ObjectiveData`, so type usages are not confused
  with method usages.
- In single-shot mode `lsp_query.py` exits with a non-zero status and prints `lsp_query error: ...` to stderr when the server fails to start or returns an error (`--json` still prints `{"ok": false, "error": ...}` before exiting non-zero); batch mode reports `ok:false` per line and continues.
- Batch request example (one session, JSONL in/out):

```bash
cat <<'EOF' | python3 tools/lsp_query.py --root examples/tutorial-mod --batch-jsonl
{"id":1,"cmd":"hover","file":"tutorial_mod/Scripts/4_World/TutorialMod.c","line":76,"col":12}
{"id":2,"cmd":"references","file":"tutorial_mod/Scripts/4_World/TutorialMod.c","line":8,"col":6,"enclosing":true}
{"id":3,"cmd":"diagnostics","file":"tutorial_mod/Scripts/4_World/TutorialBroken.c"}
EOF
```

Exit code is non-zero if the server cannot start or the request fails. If
`ENF_LSP_BIN` is not set, `lsp_query.py` uses `/opt/enf-lsp/enforce-script-lsp`.

To check the bundled fixture without touching `.vscode/settings.json`, you can create a
throw-away settings file or use absolute paths in the copied example as shown in
[section 1](#1-quick-start-with-examplestutorial-mod).

---

## 3. Configuration reference: `settings.json` and `initializationOptions`

The server is configured through the LSP `initializationOptions` object. The local VS
Code/Cursor extension maps its `enforceScriptLsp.*` settings onto that object; other
clients pass `initializationOptions` directly (sometimes called `init_options` or
`initialization_options`).

### 3.1 VS Code / Cursor `.vscode/settings.json` attributes

Copy the template from `examples/tutorial-mod/.vscode/settings.json.example` and adjust
the paths. All settings can be placed in the workspace `.vscode/settings.json` or in
user settings.

| Setting | Type | Default | `initializationOptions` key | Meaning |
|---|---|---|---|---|
| `enforceScriptLsp.serverPath` | string | `"enforce-script-lsp"` | — (extension only: executable to spawn) | Absolute path or executable name of the LSP binary. |
| `enforceScriptLsp.dependencyRoots` | string[] | `[]` | `dependencyRoots` | Extra source roots to index: DayZ/Expansion script directories (absolute paths). Their `.c` files are indexed lightly for signatures, class hierarchy, types and members; dependency `config.cpp` files contribute their `defines[]`; sibling `gui/looknfeel` directories contribute `.styles`; `.layout` files under roots are indexed. |
| `enforceScriptLsp.defaultDefines` | string[] | `[]` | `defaultDefines` | Preprocessor defines applied to every file (engine feature flags such as `FEATURE_NETWORK_RECONCILIATION`). Merged with module `defines[]` from `config.cpp`, dependency configs and preload `#define`s. |
| `enforceScriptLsp.serverDefines` | string[] | `["SERVER"]` | `serverDefines` | Extra defines active only in the `server` profile (for example `SERVER`, `NO_GUI`). |
| `enforceScriptLsp.clientDefines` | string[] | `[]` | `clientDefines` | Extra defines active only in the `client` profile. |
| `enforceScriptLsp.activeProfile` | `"client"` \| `"server"` | `"client"` | `activeProfile` | Defines profile used for diagnostics and rename of the open document. The symbol index is always built leniently from both profiles, and hover/goto/references/completion pick the alternate-profile AST when the cursor is inside an inactive `#ifdef` branch (diagnostics remain strictly active-profile). |
| `enforceScriptLsp.lintMaxConcat` | number | `15` | `lintMaxConcat` | Maximum `+` operators in one expression before the `Formula too complex` lint error. |
| `enforceScriptLsp.lintMaxLogical` | number | `15` | `lintMaxLogical` | Maximum `\|\|`/`&&` operators in one expression. |
| `enforceScriptLsp.indexDependencyUsages` | boolean | `false` | `indexDependencyUsages` | Collect identifier usages inside dependency roots so find-references also lists occurrences in vanilla/Expansion files. Off by default (faster startup, lower memory); project usages and references to dependency symbols still work. |
| `enforceScriptLsp.cacheEnabled` | boolean | `true` | `cacheEnabled` | Use the persistent dependency-index snapshot cache under `$XDG_CACHE_HOME/enforce-script-lsp` (fallback `~/.cache`). Env `ENFORCE_LSP_CACHE=0` also disables it. |
| `enforceScriptLsp.nonModdableClasses` | string[] | `[]` | `nonModdableClasses` | Extra engine class names that cannot be extended with `modded class` (merged with the calibrated DayZ 1.30 list of 274 classes in `src/non_moddable.rs`). |
| `enforceScriptLsp.unknownTypeSeverity` | `"warning"` \| `"error"` \| `"off"` | `"warning"` | `unknownTypeSeverity` | Severity of unknown type names in `TypeRef` positions (`Unknown type 'X'` plus a `did you mean` hint). Effective only when at least one `dependencyRoots` entry is configured. |

Additional `initializationOptions` keys available to generic LSP clients and
`tools/lsp_query.py`:

| Key | Type | Default | Meaning |
|---|---|---|---|
| `lenientMemberScope` | boolean | `false` | Treat a bare name as defined if it is a member of *any* class. Affects diagnostics and navigation only (completion stays strict). |
| `diagnoseDependencyRoots` | boolean | `false` | Publish parser/semantic/lint diagnostics for files under `dependencyRoots`. Off by default: dependency files are indexed for navigation but kept quiet. CLI flag: `--diagnose-dependency-roots`. |

Notes:

- The local VS Code/Cursor extension (`editor/vscode`) exposes the 12
  `enforceScriptLsp.*` settings from the first table; other keys are passed by custom
  clients or the CLI.
- Workspace root comes from the LSP `rootUri` (or the first `workspaceFolders` entry).
  No setting is needed for a single mod: any `.c` under `<root>` that resolves through
  a `config.cpp` `files[]` entry is compiled/analyzed; other project files opened in
  the editor get a warning that they are not included in any module's `files[]`.
- Settings changes require restarting the language server (VS Code: reload window or
  run `Developer: Reload Window`; Neovim: `:LspRestart` or reopen the buffer; after
  editing `.vscode/settings.json` the extension reads the settings at activation).

### 3.2 OpenCode (`opencode.jsonc`)

```jsonc
{
  "lsp": {
    "enforce-script": {
      "command": ["/absolute/path/to/enforce-script-lsp"],
      "extensions": [".c", ".layout"],
      "initialization": {
        "dependencyRoots": [
          "/absolute/path/to/DayZ Projects/scripts",
          "/absolute/path/to/DayZ-Expansion-Scripts"
        ],
        "defaultDefines": ["FEATURE_NETWORK_RECONCILIATION"],
        "serverDefines": ["SERVER"],
        "clientDefines": [],
        "activeProfile": "client",
        "unknownTypeSeverity": "warning"
      }
    }
  }
}
```

### 3.3 Generic `initialize` request

Any LSP client that lets you pass `initializationOptions` can run the server:

| Field | Value |
|---|---|
| `command` (stdio) | `/absolute/path/to/enforce-script-lsp` — no arguments |
| `rootUri` / `workspaceFolders` | the project folder (preferably the one containing or above `config.cpp`) |
| `initializationOptions` | object with the keys from section 3.1 (pass only those you need) |
| file types | `.c` and `.layout` |

---

## 4. How to know the configuration works

Use this checklist after configuring an editor or the CLI:

1. **Server starts.** The editor's LSP output/log shows the server process; JSONL logs
   appear in `/var/logs/enforce-script-lsp/` (or `$ENFORCE_LSP_LOG_DIR`). With
   `lsp_query.py --verbose` you should see the binary fingerprint and
   `index ready in ...: Enforce Script LSP initialized (N indexed symbols)`.
2. **Workspace root is right.** `--verbose` prints `root=<...>`. In the editor, open the
   folder that contains (or is above) `config.cpp`; diagnostics for a file outside the
   compiled directories show `File is not included in any module's files[]`.
3. **Pipeline produces known diagnostics.** On the bundled fixture progress is visible:
   `TutorialBroken.c` shows the 7 diagnostics from section 1; switching to the `server`
   profile adds line 42; `TutorialMod.c` and `TutorialHud.layout` are clean.
4. **Dependencies are indexed.** `hover` on `GetExternalValue` in `TutorialMod.c:85:27`
   returns `(method) GetExternalValue(): Primitive("int")`, and `goto` on `m_Health`
   (17:10) jumps to `TutorialMod.c:8:2`. In a real mod, hovering `PlayerBase`,
   `ItemBase` or an Expansion class must show its declaration from `dependencyRoots`.
   `lsp_query.py --root ... --verbose ...` prints the exact `dependencyRoots` list that
   was sent to the server.
5. **Defines profiles work.** `enforceScriptLsp.activeProfile` (or `--profile`) changes
   which `#ifdef` branch is analyzed/diagnosed. In the fixture: client = 7 diagnostics, server =
   8 diagnostics (the extra one at line 42). Navigation in the inactive branch works in
   either profile (hover/goto/references use the alternate-profile AST).
6. **CLI and editor agree.** If `lsp_query.py` prints the same diagnostics and hover
   results as the editor, the editor is launching the same binary with the same
   settings (compare the `sha256` from `--verbose` with `sha256sum` of the binary).
7. **Layout integration works.** `TutorialHud.layout` is clean, and goto on
   `CreateWidgets("tutorial_mod/gui/layouts/TutorialHud.layout")` jumps to the layout
   file; goto on the layout's `style` value jumps to `tutorial.styles`; goto on
   `scriptclass` jumps to the class in `.c`.

If one of these checks fails, see the troubleshooting table in
[section 7](#7-troubleshooting-problems-and-solutions).

---

## 5. Editor setup recipes

Common rules for every client:

- Spawn `enforce-script-lsp` over **stdio** with **no arguments**.
- Attach the client to `.c` and `.layout` files (filetype/language may be called
  `enforcescript`; if the editor has no such language, map `.c`/`.layout` to it).
- Send `rootUri` or `workspaceFolders` for the project folder.
- Pass the options from [section 3.1](#31-vs-code--cursor-vscodesettingsjson-attributes)
  as `initializationOptions`. Key names are the `initializationOptions` column values
  (`dependencyRoots`, `defaultDefines`, `serverDefines`, `clientDefines`,
  `activeProfile`, `lintMaxConcat`, `lintMaxLogical`, `indexDependencyUsages`,
  `cacheEnabled`, `nonModdableClasses`, `unknownTypeSeverity`, `lenientMemberScope`,
  `diagnoseDependencyRoots`).

### VS Code / Cursor

A local extension is included in `editor/vscode/` (language: `enforcescript`, extensions
`.c` and `.layout`; it maps `enforceScriptLsp.*` settings to `initializationOptions`).

```bash
# Build the extension package or use the prebuilt one:
code --install-extension editor/vscode/enforce-script-lsp-local-0.1.0.vsix
# Cursor:
cursor --install-extension editor/vscode/enforce-script-lsp-local-0.1.0.vsix
```

1. Open the folder `examples/tutorial-mod` (or your mod folder containing `config.cpp`).
2. Create `.vscode/settings.json` (or run `Preferences: Open Workspace Settings (JSON)`).
   Minimal working example:

```json
{
  "enforceScriptLsp.serverPath": "/absolute/path/to/enforce-script-lsp",
  "enforceScriptLsp.dependencyRoots": [
    "/absolute/path/to/DayZ Projects/scripts",
    "/absolute/path/to/DayZ-Expansion-Scripts"
  ],
  "enforceScriptLsp.activeProfile": "client"
}
```

   The full attribute list is in section 3.1; use
   `examples/tutorial-mod/.vscode/settings.json.example` as a template.
3. Reload the window (`Developer: Reload Window`) after editing settings.
4. Verify:
   - `View → Output` → channel **Enforce Script LSP (Local)** shows the server starting;
   - `View → Problems` on `TutorialBroken.c` shows the expected diagnostics (section 1);
   - hover `SetHealth` / `GetExternalValue` shows signatures; `F12` (`Go to Definition`)
     on `SetHealth` jumps to line 20; `Shift+F12` shows references;
   - Command Palette → **Enforce Script: Set Defines Profile (Client/Server)** → `server` adds the
     line-42 error; run it again and choose `client` to switch back;
   - `.layout` files are associated with `Enforce Script`; gutter diagnostics and
     `F12` on `style`/`scriptclass` work.

### Neovim

Tested with Neovim 0.10.2; the snippet uses `vim.lsp.start`, which works on 0.10+.
Save as `~/.config/nvim/init.lua` (or `lua/enforce_script.lua` required from `init.lua`)
and replace `/absolute/path/...` with your paths:

```lua
-- Map .c and .layout to an Enforce Script filetype.
-- NOTE: mapping extension "c" affects every C file in Neovim; if you also edit C,
-- restrict this mapping (see below) instead of enabling it globally.
vim.filetype.add({ extension = { c = "enforcescript", layout = "enforcescript" } })

vim.api.nvim_create_autocmd("FileType", {
  pattern = "enforcescript",
  callback = function(args)
    local root = vim.fs.root(args.buf, { "config.cpp", ".git" }) or vim.fn.getcwd()
    vim.lsp.start({
      name = "enforce-script-lsp",
      cmd = { "/absolute/path/to/enforce-script-lsp" },
      root_dir = root,
      init_options = {
        dependencyRoots = {
          "/absolute/path/to/DayZ Projects/scripts",
          "/absolute/path/to/DayZ-Expansion-Scripts",
        },
        defaultDefines = {},
        serverDefines = { "SERVER" },
        clientDefines = {},
        activeProfile = "client",
        unknownTypeSeverity = "warning",
      },
      on_attach = function(client, bufnr)
        vim.keymap.set("n", "K", vim.lsp.buf.hover, { buffer = bufnr })
        vim.keymap.set("n", "gd", vim.lsp.buf.definition, { buffer = bufnr })
        vim.keymap.set("n", "gT", vim.lsp.buf.type_definition, { buffer = bufnr })
        vim.keymap.set("n", "gr", vim.lsp.buf.references, { buffer = bufnr })
        vim.keymap.set("n", "gi", vim.lsp.buf.implementation, { buffer = bufnr })
        vim.keymap.set("n", "<leader>rn", vim.lsp.buf.rename, { buffer = bufnr })
        vim.keymap.set("n", "]d", vim.diagnostic.goto_next, { buffer = bufnr })
        vim.keymap.set("n", "[d", vim.diagnostic.goto_prev, { buffer = bufnr })
        vim.keymap.set("n", "<leader>e", vim.diagnostic.open_float, { buffer = bufnr })
      end,
    })
  end,
})
```

Notes:

- `init_options` is sent as LSP `initializationOptions`. If your Neovim is 0.11+, the
  same table can be passed to `vim.lsp.config("enforce-script-lsp", { ... })` followed by
  `vim.lsp.enable("enforce-script-lsp")`.
- Restrict the `.c` mapping to DayZ projects if you edit regular C code, for example by
  calling `vim.bo.filetype = "enforcescript"` from a project-local autocmd instead of the
  global `vim.filetype.add` entry, or map only `.layout` globally.

Verify in Neovim:

```vim
:checkhealth vim.lsp
:LspInfo                         " or :lua vim.lsp.get_clients({ bufnr = 0 })
:lua vim.diagnostic.get(0)       " list diagnostics for the current buffer
:lua vim.diagnostic.open_float() " show diagnostics at the cursor
```

Open `examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialBroken.c`: you should
get the same 7 diagnostics as in section 1 (and 8 after setting
`activeProfile = "server"`), and `K` on `m_Health` should show
`(field) m_Health: Primitive("int")`.

Headless smoke test (no UI):

```bash
nvim --headless -u ~/.config/nvim/init.lua \
  -c 'edit examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialBroken.c' \
  -c 'lua vim.wait(5000, function() return #vim.lsp.get_clients({ bufnr = 0 }) > 0 end); vim.wait(1000); for _, d in ipairs(vim.diagnostic.get(0)) do print(d.lnum + 1, d.message) end' \
  -c 'qa!'
```

### Sublime Text

Install the **LSP** package via Package Control first.

Modern LSP (2.x): `Preferences → Package Settings → LSP → Server Configurations`
(`Packages/User/LanguageServers.sublime-settings`):

```json
{
  "enforce-script-lsp": {
    "enabled": true,
    "command": ["/absolute/path/to/enforce-script-lsp"],
    "selector": "source.c",
    "initialization_options": {
      "dependencyRoots": [
        "/absolute/path/to/DayZ Projects/scripts",
        "/absolute/path/to/DayZ-Expansion-Scripts"
      ],
      "defaultDefines": [],
      "serverDefines": ["SERVER"],
      "clientDefines": [],
      "activeProfile": "client",
      "unknownTypeSeverity": "warning"
    }
  }
}
```

- `selector` is matched against the syntax scope. Sublime's built-in C syntax gives
  `.c` files the scope `source.c` (check with `Tools → Developer → Show Scope`). If you
  install a third-party Enforce Script syntax package, use its scope (for example
  `source.enforcescript`).
- `.layout` files are not matched by `source.c`; assign them a syntax with a scope that
  is included in `selector` (for example an Enforce Script syntax package) or add a
  per-project override for them.
- Older LSP 1.x reads `Packages/User/LSP.sublime-settings` and wraps the same object into
  `"clients": { "enforce-script-lsp": { ... } }`.

Per-project override in `my-mod.sublime-project` (folder `examples/tutorial-mod`):

```json
{
  "folders": [{ "path": "." }],
  "settings": {
    "LSP": {
      "enforce-script-lsp": {
        "enabled": true,
        "command": ["/absolute/path/to/enforce-script-lsp"],
        "selector": "source.c",
        "initialization_options": {
          "dependencyRoots": ["/absolute/path/to/tutorial-deps"]
        }
      }
    }
  }
}
```

Verify: open `TutorialBroken.c`; `Tools → LSP → Troubleshoot Server` (or the status bar
LSP indicator) shows the server running; `Tools → LSP → Show Diagnostics` lists the
expected diagnostics; hover and `Goto Definition` work on `SetHealth`.

### Helix

Add to `~/.config/helix/languages.toml` (or `.helix/languages.toml` inside the project):

```toml
[language-server.enforce-script-lsp]
command = "/absolute/path/to/enforce-script-lsp"
config = { dependencyRoots = ["/absolute/path/to/DayZ Projects/scripts"], defaultDefines = ["FEATURE_NETWORK_RECONCILIATION"], serverDefines = ["SERVER"], clientDefines = [], activeProfile = "client", unknownTypeSeverity = "warning" }

[[language]]
name = "enforcescript"
language-id = "enforcescript"
scope = "source.enforcescript"
file-types = ["c", "layout"]
comment-tokens = "//"
block-comment-tokens = { start = "/*", end = "*/" }
language-servers = ["enforce-script-lsp"]
```

- `config` is the LSP `initializationOptions` table.
- `file-types = ["c", "layout"]` matches `.c`/`.layout` by extension (this also affects
  regular C files; use `{ glob = "*/Scripts/**/*.c" }` in `file-types` if you need to
  narrow it to DayZ script paths).
- Verify with `hx --health enforcescript` (shows the configured language server) and
  open `TutorialBroken.c`: `:diagnostics`/`Space+d` should show the expected errors.
  `Space+k` (hover), `g d` (definition), `Space+r` (references) work on `TutorialMod.c`.

### Vim (`vim-lsp` / `coc.nvim`)

`vim-lsp`:

```vim
let g:lsp_diagnostics_enabled = 1

augroup enforce_script_lsp
  autocmd!
  autocmd User lsp_setup call lsp#register_server({
        \ 'name': 'enforce-script-lsp',
        \ 'cmd': {server_info->['/absolute/path/to/enforce-script-lsp']},
        \ 'allowlist': ['enforcescript'],
        \ 'root_uri': {server_info->lsp#utils#path_to_uri(
        \     lsp#utils#find_nearest_parent_file_directory(
        \       lsp#utils#get_buffer_path(), 'config.cpp'))},
        \ 'initialization_options': {
        \   'dependencyRoots': ['/absolute/path/to/DayZ Projects/scripts'],
        \   'activeProfile': 'client',
        \   'serverDefines': ['SERVER']
        \ },
        \ })
  autocmd BufRead,BufNewFile *.c,*.layout setfiletype enforcescript
augroup END
```

`coc.nvim` (`:CocConfig`, `coc-settings.json`):

```json
{
  "languageserver": {
    "enforce-script-lsp": {
      "command": "/absolute/path/to/enforce-script-lsp",
      "filetypes": ["enforcescript"],
      "rootPatterns": ["config.cpp", ".git"],
      "initializationOptions": {
        "dependencyRoots": ["/absolute/path/to/DayZ Projects/scripts"],
        "activeProfile": "client"
      }
    }
  },
  "languages": {
    "enforcescript": {
      "filetypes": ["enforcescript"]
    }
  }
}
```

Verify: open `TutorialBroken.c`, `:LspStatus` (`vim-lsp`) shows the client attached;
`vim-lsp` log or `:CocInfo` should show the server; diagnostics appear in the sign
column / location list; `:LspHover`, `:LspDefinition`, `:LspReferences` work.

### Other editors

Any LSP client can run `enforce-script-lsp` over stdio using the common contract from the
top of this section. For example, in Zed or another editor with custom LSP support:
configure the server binary path, map `.c`/`.layout` to the client, set the root to the
project folder, and pass the keys from section 3.1 as `initializationOptions` (some
clients name the field `settings`, `init_options` or `initialization_options` — check
your client's documentation; it must reach the LSP `initialize` request as
`initializationOptions`).

---

## 6. Feature tour

The fixtures show every feature without needing a DayZ installation.

- **Semantic diagnostics** (`src/semantic.rs`): undefined identifiers/members/methods,
  type/argument/return incompatibilities, `out`/`inout` lvalue checks, `modded class`
  rules (engine classes cannot be modded — parse-stage critical error, 274 calibrated
  names; module must match), redundant up-cast
  warnings, unknown type warnings, and DayZ 1.30-calibrated operator rules (`%` in a
  float context, `vector[i]` compound assignments, compound ICE, unary `~`, etc.).
  Example: `TutorialBroken.c` lines 13, 17, 21, 25, 34.
- **`#ifdef` profiles**: diagnostics use the active profile (`client` by default,
  `server` adds `serverDefines`). Example: `TutorialBroken.c:42` appears only in the
  server profile; the symbol index still includes both branches for navigation.
- **Lint rules** (`src/lint.rs`): long `+`/`||`/`&&` chains (thresholds configurable),
  ternary (unsupported by Enforce), line break after `.`, `||`/`&&` on a line boundary
  (`line-break-around-logical-operator` — Enforce terminates the expression at a newline,
  even inside parentheses; keep it on one line or use an if-chain; multiline calls breaking
  after `(`/`,` are allowed), fields/variables shadowing built-in class names,
  `ToLower()`/`ToUpper()` inside string `+`, and `array-swap-remove-order`
  (`array.Remove(0)` is a swap-remove — use `RemoveOrdered(0)`; `Remove(i)` while iterating
  the same array). Lint findings expose
  a stable rule id in `Diagnostic.code`; `// lint:allow <rule-id>` on the line or the line
  above suppresses the named rule. Example: `TutorialBroken.c:30`.
- **Layout validation and navigation** (`src/layout.rs`): `.layout` structure, widget
  classes, attributes, `style` names against `.styles`, `scriptclass` against indexed
  classes, `ScriptParamsClass` against `reference` fields, `layout` templates;
  `CreateWidgets("path")` / `FindAnyWidget("Name")` in `.c` are validated against the
  layout index (`.c` warnings for missing files/widgets). Goto works from `.c` to the
  layout/widget and inside `.layout` to `.styles`/class/layout. Example:
  `TutorialHud.layout` + `TutorialMod.ShowHud()`.
- **Call hierarchy**: `incoming-calls`/`outgoing-calls` in the CLI (and standard LSP
  `prepareCallHierarchy`/`incomingCalls`/`outgoingCalls` for editors) show callers and callees
  of a method/function using the cross-file index (including `super`/`modded` chains).
- **Navigation**: go to definition/member/type, go to implementation (overrides),
  find references (scope-aware, cross-file; dependency-root usages only when
  `indexDependencyUsages` is on), document/workspace symbols, hover with signatures, doc
  comments and inferred generic types. Hover appends the doc comment directly above the
  declaration (`/** ... */` / `/* ... */` or consecutive `//` lines; `[Attribute]`/`#ifdef`
  lines are skipped, a blank line breaks the attachment) after a `---` separator, capped at
  20 lines / 2 KB; symbols from other files/dependency roots have their source read lazily.
  If an override has no own comment, the nearest ancestor member's comment is inherited and
  marked `_(from Class)_` (e.g. `DayZGame.GetCallQueue` → `CGame.GetCallQueue`).
- **Editing aids**: completion (members, keywords, types; template element types),
  inlay hints (parameter names and inferred `auto` types), code actions (quick fix
  `Add missing ';'`; try line 49 of `TutorialBroken.c`), rename (scope-aware, dry-run in
  CLI; refuses dependency-root symbols and validates collisions), signature help.
- **Rename example**: `python3 tools/lsp_query.py --root examples/tutorial-mod rename \
  <file> 15 6 GetHitPoints` returns 3 edits (declaration, override, call site); add
  `--apply` to write them.

---

## 7. Troubleshooting: problems and solutions

| Symptom | Likely cause | Solution / verification |
|---|---|---|
| `Unknown type 'PlayerBase'` / `Undefined identifier 'PlayerBase'` / `Undefined member 'Cast'` on engine or Expansion classes | `dependencyRoots` is not configured, or configured but missing the root that declares the class | Add absolute paths to `dependencyRoots` (`enforceScriptLsp.dependencyRoots` in VS Code, `initializationOptions.dependencyRoots` elsewhere), e.g. `.../DayZ Projects/scripts` and `.../DayZ-Expansion-Scripts`. Verify with `--verbose` (prints the exact `dependencyRoots` list) and hover/goto on the class; in the fixture, add `examples/tutorial-deps` and line 34 of `TutorialBroken.c` appears. |
| Hover/goto on vanilla/Expansion symbols returns nothing, but diagnostics look fine | Same as above: without any `dependencyRoots` the server cannot resolve external classes (and unknown-type warnings are disabled when no root is configured) | Configure `dependencyRoots`; check `lsp_query.py --root ... symbols PlayerBase` finds the class. |
| No diagnostics at all in the editor | Wrong workspace folder (a single file is open, or a monorepo root is open instead of the mod/project root); `config.cpp` is not under the root; the file is excluded by `files[]`; or the server failed to start | Open the folder containing/above `config.cpp`; check the editor's LSP output channel; run `python3 tools/lsp_query.py --root <project> --verbose diagnostics <file>`; make sure `serverPath` points to the built binary. |
| `File is not included in any module's files[] — excluded from compilation` | The path does not resolve through any `config.cpp` `files[]` entry under the workspace root | Check `files[]` entries and directory layout: the server resolves an entry like `"Mod/4_World"` against `<config_dir.parent()>/<entry>`, `<config_dir>/<entry>`, `<root>/<entry>`, and falls back to `<config_dir>/<last segment>`; open the root that contains the `config.cpp` and the files. For the fixture, `tutorial_mod/config.cpp` maps to `tutorial_mod/Scripts/4_World`; open `examples/tutorial-mod` (or `examples/tutorial-mod/tutorial_mod`). |
| Server-only code (`#ifdef SERVER`) is not diagnosed, or client-only code is missed | `activeProfile` is `client` (default); the `#ifdef` branch is inactive | Switch to `server`: VS Code Command Palette → `Enforce Script: Set Defines Profile (Client/Server)` → `server`; CLI `--profile server`; set `"enforceScriptLsp.activeProfile": "server"` and reload. Check `serverDefines` contains `SERVER` (default). In the fixture `TutorialBroken.c` goes from 7 to 8 diagnostics (line 42). |
| All diagnostics disappear after adding a root | `dependencyRoots` contains the workspace root (or a parent of it), so every file is treated as a dependency file and its diagnostics are suppressed unless `diagnoseDependencyRoots` is enabled | Do not put the workspace root into `dependencyRoots`; point it only at external script roots (DayZ/Expansion). If you intentionally diagnose dependency files, pass `diagnoseDependencyRoots: true` / `--diagnose-dependency-roots`. |
| `Unknown type` warnings on real engine classes | `dependencyRoots` configured but incomplete (missing a required root), or the class lives in a module not indexed | Add the missing root; if you deliberately work without full dependencies, set `"enforceScriptLsp.unknownTypeSeverity": "off"` (or `"error"` to make it strict). |
| `.layout` warnings: `Unknown style 'X'`, `scriptclass class 'X' not found`, `Layout file '...' not found`, `Widget 'X' not found` | Styles/classes/layouts are resolved from the workspace and dependency roots: `.styles` under the root (or sibling `gui/looknfeel` of a dependency root), classes from the symbol index, layout paths via `config.cpp` prefixes / suffix matching | Verify the `.styles` file is inside the workspace/dependency root (`<Style Name="...">`), the `scriptclass` class exists in a compiled `.c` file (for the fixture `TutorialHudHandler` in `TutorialMod.c`), and the layout path matches the file under `gui/layouts` (fixture reference: `tutorial_mod/gui/layouts/TutorialHud.layout`). Unresolved `layout` templates make widget presence unknown rather than reporting a false missing widget. |
| `Undefined member` / wrong `Incompatible` errors in a monorepo with several mods | Duplicate plain class names across modules; the index picked another module's class | Add `requiredAddons[]` in `config.cpp` so dependency modules are in the file's visibility scope and reload; visible-scope duplicates are now reported as ERROR on both declarations, so remove/rename the conflicting plain class. Clearing the cache (`--no-cache` / remove `$XDG_CACHE_HOME/enforce-script-lsp`) helps after big dependency changes. |
| Changed `settings.json`, but the server still uses old values | Settings are read on activation; keys must use the `enforceScriptLsp.*` prefix (VS Code/Cursor) or be passed as `initializationOptions` in other clients | Reload the window / restart the LSP client (`:LspRestart`, restart Sublime LSP server, reopen editor). Confirm with `lsp_query.py --verbose` that the same values are sent. |
| A newly built binary is not used by the editor | The old server process still runs from the old inode after `cp`/`mv` | Kill the running `enforce-script-lsp --stdio` process; the client relaunches it lazily. Check `ls -li /proc/<PID>/exe` — `(deleted)` means the process is stale. Compare the `sha256` printed by `lsp_query.py --verbose` with `sha256sum` of the binary. |
| `lsp_query.py` fails to start or prints `lsp_query: ...` errors | Default binary path is `/opt/enf-lsp/enforce-script-lsp`; the custom build is at `target/release/...` | `export ENF_LSP_BIN="$PWD/target/release/enforce-script-lsp"`; use `--verbose` to see the binary fingerprint and log directory. |
| `lsp_query.py` analyzes the wrong project or reports no files | Automatic root detection picks the nearest `.git` repository before `config.cpp` (the LSP repo itself for the bundled fixture) | Pass `--root <project dir>` explicitly. |
| Hover/goto looks up the wrong symbol or misses | Columns are counted from 1 and a tab is one character; LSP positions point at the identifier (or inside the `obj.member` chain); an inactive `#ifdef` branch also yields no AST node | Re-check the `line col` (try the start of the identifier), switch the active profile, and use `--verbose` hover/request logs to see the resolved position/branch. |
| Slow startup or high memory usage | Large dependency roots, `indexDependencyUsages: true`, cache misses | Keep `indexDependencyUsages` off unless you need references inside vanilla files; keep `cacheEnabled: true` for warm starts; check logs in `/var/logs/enforce-script-lsp/` (or `$ENFORCE_LSP_LOG_DIR`) and summarize with `python3 tools/perf_report.py`; disable cache with `--no-cache` / `cacheEnabled: false` to rule out a stale snapshot (the cache is content-addressed by dependency fingerprint). |
| `rename` is refused or edits nothing | Symbol is in a dependency root, is a keyword/primitive/built-in, or is declared only in an inactive `#ifdef` branch | Rename project symbols in the active profile; switch profile for the other `#ifdef` branch; dependency-root symbols are intentionally not renamed. Use dry-run (`lsp_query rename ...` without `--apply`) to inspect the planned edits. |
| `%` / vector / compound operator diagnostics look surprising | The semantic rules are calibrated against the DayZServer 1.30 compiler; some constructs are engine quirks (e.g. `%-in-float`, `vector[i] +=`, ICE 11363) | See the calibration matrix in `docs/research/operator-matrix-2026-12-22/README.md`; unknown/non-primitive types intentionally stay silent. |
| `.layout` files are not validated/attached in the editor | The client does not map `.layout` to the Enforce language (VS Code extension does; Sublime/Neovim need a syntax/filetype) | Ensure `.layout` is attached to the LSP client (Neovim filetype mapping, Sublime selector/syntax, Helix `file-types`, etc.). |
| Missing `Add missing ';'` quick fix | The parser reports missing semicolons only as parser warnings; code action is offered on the diagnostic line | Run `code-action <file> <line>` on the line of `Missing ';'` (fixture: `TutorialBroken.c`, line 49) or use the editor quick-fix on that line. |

---

## 8. Recipes for agents and scripts (CLI, JSON, batch)

`/opt/enf-lsp/lsp_query.py` is kept in sync with `tools/lsp_query.py` at deploy time. Use it
as the single entry point for scripted investigations and keep `ENF_LSP_BIN` pointing at the
deployed server or a fresh build.

### Base rules

- `--root` must be the monorepo/workspace root (where `.vscode/settings.json` and `src/mods`
  live): scopes, `requiredAddons` and `dependencyRoots` are resolved from it. A single mod
  folder hides sibling modules and may produce different diagnostics.
- Pass `--profile client|server` explicitly for `#ifdef` code (`diagnostics`/`rename` are
  strictly active-profile). Navigation inside an inactive `#ifdef` branch automatically uses
  the alternate profile AST; `diagnostics` of a file wrapped in `#ifdef SERVER` are empty
  without `--profile server` (expected).
- For more than one request use one LSP session: `--batch-jsonl` (init ~1.2–2.5 s, then
  requests in milliseconds). A full 386-file batch diagnostics run takes ~2–3 s warm.
- `--json` for machine parsing (`result`, `resolved`, `hint`, `warning`, `enclosing`,
  `files`, `count`); `--verbose` when root/settings/profile resolution looks wrong;
  `--no-cache` to rule out a stale dependency snapshot.

### Finding symbols (`workspace/symbol`)

- `symbols <query>` is a global substring search (project-first, cap 200; unrelated classes
  are expected). Narrow it: `--exact`, `--scope root|deps|all`, `--kind`, `--module NAME`,
  `--limit N` (0 = 200, max 1000).
- Member of a class: `symbols Class.Method` or `symbols Method --class Class` — searches
  `Class` and its ancestors (including implicit `Class`; `origin|parent × inherit|modded`,
  plain before modded) and **not descendants**. Member matching is substring by default
  (`--exact` for exact name; exact matches rank first).
- `ItemBase.Cast` / `PlayerBase.Cast` → `Cast (Class) [parent:inherit] [dep:scripts]
  .../1_core/proto/enscript.c:94:15`.
- `Class.Member` with no such member → empty + hint (`--container`, `--scope`,
  `implementation`). `--container NAME` is exact `containerName` without hierarchy; do not
  combine `--class` and `--container`.
- Duplicate class names without a file (`OSD_QuestInstance` in legacy `OneShot` vs
  `OneShotDevaliada`): results are labelled by module and scoped per module; narrow with
  `--module OneShotDevaliada`.
- Dotted enum variants (`ObjIntersect.View`) fall back to global name search; `--class` is
  for classes only.
- `symbols` returns declarations, not usages. Confirm with `hover`/`goto` (or `resolved:` on
  `references`); for override families use `implementation` from the base declaration.

### Navigation and visibility scope

- `hover`/`goto`/`type-definition`/`completion`/diagnostics resolve in the file's **input
  scope**: its module + transitive `requiredAddons` + `dependencyRoots`. Unrelated sibling
  modules are hidden.
- `references`/`implementation`/`incoming-calls`/`outgoing-calls`/`rename` use the
  declaration module's closure + **dependent modules** + `dependencyRoots`: a base method in
  `OneShotDevaliada` sees usages/overrides in `tR_Custom`, but not in unrelated legacy
  `OneShot`; from a `tR_Custom` override the base module is visible too.
- `--enclosing` adds `[Class.Method]` context; `--files`/`--count` aggregate. Put the cursor
  on an identifier name (not a type/modifier); `--follow-declaration` jumps from a signature
  position to the symbol name.
- `implementation` from an override shows only implementations below that class; call it on
  the base declaration to see the whole override family.
- `rename` is dry-run by default (prints edits across dependent modules, including
  `tR_Custom`); inspect the list before `--apply`. Dependency-root symbols are never renamed.
- Call hierarchy limitations: methods/functions only; chained calls
  (`GetGame().GetWorkspace().CreateWidgets(...)`, `Target.Cast(...)`) have no resolved
  receiver identity; dependency-root usages require `--index-dependency-usages`.

### Diagnostics and duplicates

- Diagnostics follow the active profile and input scope. Duplicate plain classes:
  project+project (including one-way `A requires B`) → ERROR on both; project+dependency →
  project file only; dependency files stay suppressed; `modded class` and mutually exclusive
  `#ifdef` branches are not duplicates; files outside `config.cpp` are not flagged.
- New `Unknown type`/`Undefined identifier` in a module that uses a class from a sibling
  module usually means a missing `requiredAddons[]` entry in `config.cpp` — check the module
  graph before calling it an LSP regression (`botorama` `loadout` → `dmAISurvivorBase` is a
  known example, see `docs/decisions.md`).
- Verify `#ifdef`-specific behavior in both profiles: parents/members can differ
  (`Man`, `ExpansionAirdropContainerBase`).

### Copy-ready commands

```bash
L=/opt/enf-lsp/lsp_query.py
R=/home/devalio/dayz/Work/dayz-devaliada

$L --root $R --profile server --json symbols OSD_ObjectiveDispatch.Check
$L --root $R --profile server --json symbols Check --exact --scope root
$L --root $R --profile server --json symbols Cancel --class OSD_QuestInstance --module OneShotDevaliada --exact
$L --root $R --profile server --json symbols Check --kind method --limit 3
$L --root $R --profile server --json symbols Class.Check       # result: [] + hint
$L --root $R --profile server --json symbols ObjIntersect.View  # dotted enum fallback

$L --root $R --profile server references src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c 35 14 --enclosing
$L --root $R --profile server implementation src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c 35 14 --enclosing
$L --root $R --profile server incoming-calls src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c 35 14
$L --root $R --profile server rename src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c 35 14 NewName  # dry-run

printf '%s\n' \
 '{"id":1,"cmd":"symbols","query":"OSD_ObjectiveDispatch.Check","exact":true}' \
 '{"id":2,"cmd":"symbols","query":"Check","exact":true,"scope":"root"}' \
 '{"id":3,"cmd":"references","file":"src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c","line":35,"col":14,"enclosing":true}' \
 | $L --root $R --profile server --batch-jsonl
```

Batch fields: `id`, `cmd`, `file`, `line`, `col`, `query`, `limit`, `scope`, `class`,
`container`, `module`, `exact`, `kind`, `new_name`, `apply`, `profile`, `enclosing`, `files`,
`count`, `follow_declaration`. A failed line returns `ok:false` and the session continues.
Extended `symbols` entries carry `origin` (`project`/`dep`), `module`, and (for hierarchy)
`relation` (`origin`/`parent`) + `declaration` (`inherit`/`modded`); an empty `Class.X` adds
`hint`, an old-server fallback adds `warning`.

For automated old-vs-new diagnostics and perf checks across repositories, see
`tools/e2e/check_regression.py` (see its `--help`).

---

## 9. Extending the server

Development details live in `AGENTS.md` (exhaustive) and `IMPLEMENTATION.md` (short
overview). Typical workflow:

- Run tests: `cargo test` (unit tests live next to modules in `#[cfg(test)]`).
- Lint rule: add a check to `src/lint.rs`, emit `LintIssue { rule: "...", message, line,
  is_error }` (the `rule` id is sent as `Diagnostic.code` and used by inline
  `// lint:allow <rule>`), and add tests in `lint.rs`.
- Semantic/type rule: add operand/context validation to `src/semantic.rs` (see
  `binary_operand_info`, `expression_context_outcome`, `context_allows_generic`),
  update unit tests, and document the rule + calibration evidence under
  `docs/research/` and `README.md`/`AGENTS.md`.
- Layout rule: `src/layout.rs` (validator) and `docs/layout-validation.md`.
- Cache format changes: bump `FORMAT_VERSION` in `src/cache.rs` and update the cache
  tests.
- Real-world checks: `tools/lsp_query.py` against your mod and the bundled fixture; see
  `feedback/` for the issue format and past regressions.
