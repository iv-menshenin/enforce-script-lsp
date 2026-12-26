# Enforce Script Language Server

A comprehensive Language Server Protocol (LSP) implementation for Enforce Script, the scripting language used by the Enfusion game engine and for modding video games such as DayZ.

It is a **project-aware** language server: it discovers a mod's `config.cpp` files, indexes the whole project (and, optionally, the vanilla engine scripts and other dependency roots), resolves symbols across files and up the inheritance chain, and lints for Enforce-specific pitfalls that the engine's own tooling misses.

## 🚀 Quick Start

```bash
# Build the project
cargo build --release

# Run tests
cargo test

# Start the LSP server
cargo run --release
```

New to the project? Follow [TUTORIAL.md](TUTORIAL.md) and try the bundled
`examples/tutorial-mod` project.

## 📚 Documentation

- **[Tutorial](TUTORIAL.md)** - Step-by-step setup with `examples/tutorial-mod`, editor recipes (VS Code/Cursor, Neovim, Sublime Text, Helix, Vim), configuration reference and troubleshooting
- **[Contributing](CONTRIBUTING.md)** - How to report issues and contribute changes
- **[Syntax Reference](ENFORCE-SCRIPT-SYNTAX.md)** - Complete Enforce Script language specification
- **[Implementation Details](IMPLEMENTATION.md)** - Architecture overview, data flow and extension points
- **[Developer Guide](AGENTS.md)** - Exhaustive developer/agent reference (modules, checks, conventions)

## Features

### Core

- **Lexer/Tokenizer** — keywords, operators, literals, identifiers, comments, and the
  `#ifdef`/`#ifndef`/`#else`/`#endif` preprocessor (`#define`/`#undef` in active branches).
- **Parser** — full Enforce Script AST:
  - classes (inheritance, `modded`, generic template parameters), enums (inheritance, values),
    typedefs, functions/methods, fields, variables, control structures, expressions;
  - nested generics (`map<string, ref array<int>>`), `[attr]` registration attributes,
    primitive types as objects/values (`string.Empty`, `!= int`), generic base classes,
    C-style and class casts, `.!`, compound assignments, `default` soft keyword;
  - C-style array suffixes (`float arr[4]`, `out vector mat[3]`) wrap the declared type in
    `TypeRef::Array`;
  - vanilla syntax tolerance (statements before first `switch` case, extra `;` in `for`,
    missing semicolons reported as warnings);
  - spans for declarations/names/types/expressions (used by navigation, hover, rename,
    inlay hints and diagnostics).
- **Semantic analyzer** — symbol tables, scopes, class hierarchy, cross-file resolution via
  the symbol index (`GlobalEnvironment`), duplicate declarations, undefined identifiers.
  - Type-aware member validation with inheritance, `modded class`, enum variants, static
    members, implicit `Class` root and derived-class cast hints.
  - Conservative type checking for initializers/assignments, call arguments and `return`
    (`Incompatible type` / `Incompatible parameter` / `Incompatible return type`).
  - **Operator/type rules calibrated against DayZServer 1.30** (full matrix:
    `docs/research/operator-matrix-2026-12-22/README.md`): `%` accepts only `int`/`bool`
    operands, is rejected with `float` operand or in a `float` context (`Math.ModFloat(x, y)`
    hint), and `%=`/unary `+` are syntax errors; `& | ^ << >>` require `int`/`bool` operands
    and `int`/`bool`/`vector` contexts (`float` → `Unknown operator`); comparisons and
    `&&`/`||` accept any operand types in `int`/`float`/`bool` contexts (`vector`/`string`
    contexts → `Can't condition to non numeric type`); `+ - * /` treat `bool` as numeric,
    `vector ± vector` → `IBV`, `vector * vector` → `IFBV`, `vector * float`/`int` literal →
    `IBV` (`vector * int` variable is an error), `string + X` → `VS`; `~` is rejected in
    `float`/`vector`/`string` contexts; `-string` → `Bad type`; scalar `vector` component
    `v[i]` is `float` and valid only in a `float` context, compound/`++`/`--` on `v[i]` are
    rejected, constant index `< 0`/`>= 3` is out of range, and C arrays of vectors
    (`vector arr[4]`) are not mistaken for a scalar `vector`; compound `op=` is validated
    (including engine ICE `enf_scriptcompiler.cpp:11363` for `float` bitwise compound and
    `vector`/`string` `*= /= &= |= ^= <<= >>=`) on simple lvalues (`Identifier`/`MemberAccess`);
    unknown/non-primitive/unindexed types stay silent.
  - `out`/`inout` lvalue checking and argument compatibility; `out`/`inout` into an `auto`
    variable infers its type from the parameter.
  - `auto` local/field inference from initializers.
  - Container generic inference: `array<T>`/`set<T>`/`map<K,V>` indexing and `.Get()`.
  - User-defined generic class substitution (`class Box<Class T>`): fields, methods, return
    types, parameters (including `out`), nested container types and static generic calls
    (`Box<Player>.Load(...)`), both within a file and across files through the index.
  - Typedef alias resolution in type compatibility (`typedef array<string> TStringArray`).
  - Method calls on string literals are reported as errors.
  - `modded class` rules: engine classes cannot be modded (calibrated DayZ 1.30 list,
    274 names in `src/non_moddable.rs`; checked by the parser as a recoverable critical
    error, not lint); `modded class` must be in the same script module as the original;
    extra names via `nonModdableClasses`.
  - Redundant up-cast warning: `Target.Cast(expr)` when `expr` is already `Target`/subclass.
  - Unknown type validation in all `TypeRef` positions (`Warning` by default, `did you mean`
    suggestions, configurable via `unknownTypeSeverity`).
  - Cross-file layout checks in `.c` files: `CreateWidgets(path)` against indexed `.layout`
    files, `FindAnyWidget("Name")` against the widgets of the layout the receiver was created
    from (bindings follow assignments, declarations, `Cast`/`CastTo`, `FindAnyWidget` chains,
    string constants and string-returning helpers; unresolved templates/bindings are skipped).
- **Lint** (`src/lint.rs`) — long `+` chains, long `||`/`&&` chains, logical operators nested
  in string concatenation, ternary operator, line break after `.`, `||`/`&&` on a line
  boundary (`line-break-around-logical-operator`: a newline terminates the expression in
  Enforce, even inside parentheses — keep the expression on one line or use an if-chain),
  fields/variables shadowing built-in class names, `ToLower()`/`ToUpper()` inside string `+`
  (they mutate the string and return `int`), array `Remove(0)` (swap-remove loses order — use
  `RemoveOrdered(0)`) and `Remove(i)` while iterating the same array in `foreach`/`for` (use
  `RemoveOrdered(i)`). Multiline function-call arguments after `(`/`,` are not flagged.
  Lint findings expose a stable rule id in `Diagnostic.code` (e.g. `array-swap-remove-order`);
  the same exact id is used by inline `lint:allow` suppression. Inline suppression for
  `array-swap-remove-order`: a `lint:allow` comment followed by a rule list (space/`,`/`;`
  separated) containing the exact id `array-swap-remove-order` on the finding line or the
  line directly below the comment suppresses only this rule; for a block comment the closing
  line and the following line are covered. Limitations: `for` only tracks
  `Count()`/`Size()` calls in the loop condition (a cached `n = arr.Count()` is not detected);
  `while` loops are not tracked (only `Remove(0)` is reported); receivers are limited to
  identifiers/member chains (`GetQueue()` and `super.arr` are skipped), and normalizing
  `this.arr` to `arr` can collide when a local shadows the field.

### LSP features

- **Diagnostics** — parser, semantic, lint, layout and modded-class diagnostics with accurate
  ranges.
- **Completion** — keywords, symbols, context-aware class members after `.` (including
  template element types `arr[i].`/`map[k].`, call chains, literals and primitive/static
  members); inside `.layout`: style names (`style ...`) and classes (`scriptclass "..."`).
- **Hover** — symbol kind/type/signature/value and definition range; method parameters with
  `out`/`inout`/`ref` and defaults; generic member types are shown substituted for the
  receiver instantiation. If a doc comment sits directly above the declaration (a contiguous
  `/* ... */` block or consecutive `//` lines; attribute/preprocessor lines are skipped, a
  blank line breaks the attachment), it is appended below a `---` separator, capped at
  20 lines / 2 KB. For index/dependency symbols the source file is read lazily on hover
  (comments are not stored in the index/cache). If an override has no doc comment of its
  own, hover walks the class hierarchy and shows the nearest ancestor member's comment with
  a `_(from Class)_` marker.
- **Go to Definition** — cross-file declarations, call chains through return types, inherited
  members, `modded class` origins; inside `.layout`: `scriptclass` → class, `style` → style
  declaration, `layout "..."` → template file; in `.c`: `CreateWidgets("path")` → layout file,
  `FindAnyWidget("Name")` → widget in the bound layout.
- **Find References** — scope-aware and cross-file: globals, class members and locals resolve
  to canonical identities; member access resolves through declared field/local types,
  method-scoped locals and dotted field chains; `includeDeclaration` respected.
- **Call Hierarchy** — `textDocument/prepareCallHierarchy`, `callHierarchy/incomingCalls`,
  `callHierarchy/outgoingCalls` for methods/functions using the symbol index (override
  families aggregated; `super.Method` points to the base declaration; `modded` declarations
  share an identity); CLI `incoming-calls`/`outgoing-calls`.
- **Go to Implementation** — overrides/implementations in derived classes and `modded class`
  members; derived classes for a class.
- **Go to Type Definition** — class/enum of a variable/field/parameter/expression type
  (`array<Foo>` prefers `Foo`).
- **Workspace Symbols** — case-insensitive search over project + dependency symbols with
  `(match quality, project-first, name, URI, position)` ranking, capped at 200 after
  filtering/ranking; supports `Class.Method` member lookup over the class + its ancestors
  (including implicit `Class`, `origin|parent × inherit|modded`, no descendants), exact
  `--container` filtering and `--module`/`--scope` filters via the
  `enforceScriptLsp.workspaceSymbols` command (standard `workspace/symbol` stays plain
  `SymbolInformation[]`).
- **Rename** (`prepareRename` + `rename`) — identity-based, exact parser spans, method override
  expansion, visibility-scope filtering (declaration module's closure plus dependent modules;
  unrelated sibling modules excluded), refusal for keywords/primitives/builtins and
  dependency-root symbols, target-scope collision checks (local, class hierarchy/derived,
  global); preserves CRLF.
- **Signature Help** — function/method parameter hints.
- **Document Symbols / Folding Ranges** — classes, fields, methods, enums, functions; class
  folding.
- **Inlay Hints** — parameter-name/modifier hints at call sites and inferred type hints for
  `auto` locals.
- **Code Actions** — Quick Fix to insert a missing `;` for parser `Missing ';'` warnings.
- **Layout diagnostics** (`src/layout.rs`) — `.layout` parser/validator: braces/quotes,
  single root widget, `*WidgetClass` names, attribute arity/value/flag/color/enum shapes,
  multi-word attribute quoting, negative sizes, duplicate widget names, `Margin`/`Padding`
  arity, `"exact text size"` without `"exact text" 1`, style names from `.styles` files,
  `scriptclass` class existence, `ScriptParamsClass` keys against `reference` fields,
  `layout` template file existence.
- **Semantic tokens** and **Define profiles** (`client`/`server` runtime switching via
  `enforceScriptLsp.setDefinesProfile`).

### Project-aware features

- **`config.cpp` discovery** — walks the workspace, parses `dir`/`files[]`/`defines[]`/
  `requiredAddons[]`, resolves prefix-style and full-path-style `files[]` entries, and builds
  the set of compiled directories.
- **"excluded from compilation" warning** — flags a `.c` file not covered by any module
  `files[]`.
- **Defines-aware `#ifdef`** — project `config.cpp` defines, dependency-root config defines
  (including nested `*/Scripts/config.cpp`), preload `#define`s (`*_Defines.c`/`*Preload*`)
  and `defaultDefines`.
- **Module visibility scope** — each file's input context is its module (nearest
  `config.cpp` upward) plus the transitive `requiredAddons[]` closure plus all
  `dependencyRoots`; `references`/`implementation`/call hierarchy/rename use the declaration
  module's closure plus dependent modules (so `tR_Custom` overrides/usages remain visible) +
  `dependencyRoots`. Files outside any `config.cpp` fall back to the full scope; workspace
  symbol search without a file uses all project modules + `dependencyRoots`. Per-profile
  visibility masks keep inactive `#ifdef` branches out of parents/members/resolution.
- **Duplicate plain class diagnostics** — ERROR on both declarations when two visible plain
  classes (active profile, visible scope) share a name; `modded class` and mutually exclusive
  `#ifdef` branches are not duplicates; project+dependency reports on the project file;
  dependency files stay suppressed; uncompiled files are not flagged. Duplicate checks use the
  module's query scope (closure + dependent modules) so a one-way dependency (`A requires B`)
  flags both A and B, while unrelated sibling modules stay invisible.
- **Layered cross-file environment** — a shared dependency-root base environment per profile
  (`Arc`) plus a small per-scope project overlay (only visible non-dependency occurrences)
  with class-shadowing masks; semantic accessors combine base/overlay. This keeps the
  per-module input scope and active-profile filtering without rebuilding the huge dependency
  env for every module (env cache LRU 16 overlays, base cached once per profile). References/
  rename/call hierarchy resolve usages in the query scope+profile (not from a global
  `by_identity` snapshot), so `#ifdef`-specific parents and duplicate-class modules keep their
  own identities.
- **Client/server define profiles** — diagnostics follow the active profile; the index is
  built leniently over both profiles (with client/server profile masks), and open `.c` files with `#if` directives are also
  parsed/analyzed with the other profile's defines (`DocumentData.alternate`, diagnostics
  discarded) when the file mentions defines from the client/server symmetric difference.
  Hover, goto, references, completion, implementation/type-definition and signature help
  pick the profile AST whose innermost declaration is more specific for the cursor position
  (so navigation works inside an inactive `#ifdef` branch, including inside a shared class);
  `documentSymbol`, folding, semantic tokens and inlay hints merge both ASTs with
  deduplication. Profile switch re-analyzes open documents without restart.
- **Live `config.cpp` / `.styles` reload** — changes trigger a debounced workspace + index
  rebuild and re-analysis of open documents; unsaved `config.cpp` text is used.
- **Cross-file symbol index** — compiled `.c` files plus dependency roots; signatures are
  extracted from the parser AST and written to a persistent dependency snapshot cache
  (`src/cache.rs`, format v7 with profile masks, checksum/fingerprint validation, atomic
  writes, eviction; project files parsed fresh). On a cache miss dependency files are serialized into the snapshot
  incrementally while merging, without holding a second cloned copy of the dependency data.
- **Workspace layout/styles index** — collects `.layout` files (with widget names/positions
  and template references) and `.styles` declarations (names + source locations) from the
  workspace and dependency roots, including the `gui`/`gui/looknfeel` siblings of script roots;
  maps `config.cpp` `files[]` prefixes to directories for runtime layout paths.
- **`dependencyRoots`** — indexes extra source roots (engine scripts and dependencies);
  always visible in every scope; classes outside the file's scope are ignored rather than
  picked as duplicates (in-scope duplicates are diagnostics; fallback for synthetic indexes:
  same module → `requiredAddons[]` dependency → deterministic URI).
- **`workspaceFolders` fallback** — first workspace folder is used when `rootUri` is absent.
- **`lenientMemberScope`** — opt-in looser scoping for diagnostics/navigation.
- **Engine constants** — built-in list of engine constants/enums available without script
  declarations.

### Limitations / not implemented

- **Type checking is conservative**: unknown/unindexed types, generic template parameters in
  non-instantiated contexts, overloaded callables and `void` native parameters skip strict
  checking; operator/context rules follow the DayZServer 1.30 calibration matrix
  (`docs/research/operator-matrix-2026-12-22/README.md`) — uncalibrated edge cases (e.g.
  compound assignments on `array`/`map` elements, casts around `%`/`~`, nested `%` inside
  larger expressions) stay silent; generic typedef aliases of containers are not unwrapped
  for LSP hover/completion type resolution; `Bad type` is not diagnosed separately.
- **`#ifdef` profiles**: only `client`/`server` profiles are supported; arbitrary define sets
  require CLI/settings overrides; `script_*.log` parsing for auto-defined macros is not
  implemented.
- **Multi-root workspaces**: only the first `workspaceFolders` entry is used.
- **Rename** works on the active profile's AST (inactive `#ifdef` declarations require
  switching profile; navigation/hover/goto/references/completion do fall back to the
  alternate profile AST), uses the declaration module's scope + dependent modules and
  refuses dependency-root symbols. `workspace/symbol` with `Class.Method`/`--class` searches
  ancestors only (no descendants; use `implementation` for override families); arbitrary
  define sets beyond client/server are not modeled hierarchically.
- **Persistent dependency cache** stores one snapshot per dependency state; a fingerprint
  change rebuilds the whole dependency snapshot (no per-file incremental cache).
- **Call hierarchy**: covers methods/functions resolved through the symbol index; member calls on
  chains/literals/call results (`GetGame().GetWorkspace().CreateWidgets(...)`, `Target.Cast(...)`)
  and calls inside dependency roots (unless `indexDependencyUsages` is enabled) are not listed.
- **Layout**: no hover/quick fixes, no `.imageset`/font file existence checks; validation and
  navigation use indexed file paths (case-insensitive suffix + `config.cpp` prefix matching);
  `.c` widget checks/navigation only cover statically resolvable literal layout paths/widget
  names (no widget-name completion inside `FindAnyWidget`).
- **Parser error recovery** is basic; malformed constructs may stop parsing the remainder of a
  declaration.

## Building

### Prerequisites

- Rust 1.85+ (the crate uses edition 2024) (https://rustup.rs/)
- Cargo (comes with Rust)

### Build Instructions

```bash
# Clone the repository
git clone <repository-url>
cd enforce-script-lsp

# Build the project
cargo build --release

# Run tests
cargo test

# Run the LSP server
cargo run --release
```

The compiled binary will be available at `target/release/enforce-script-lsp` (or `.exe` on Windows).

## Usage

The LSP server communicates over stdin/stdout following the Language Server Protocol specification.

### VS Code / Cursor

A local extension is included in `editor/vscode/` (language `enforcescript`, `.c` and
`.layout` file associations, `enforceScriptLsp.*` settings, `Set Defines Profile`
command):

```bash
code --install-extension editor/vscode/enforce-script-lsp-local-0.1.0.vsix
# or: cursor --install-extension editor/vscode/enforce-script-lsp-local-0.1.0.vsix
```

Then set at least `enforceScriptLsp.serverPath` (absolute path to the binary) and
`enforceScriptLsp.dependencyRoots` in `.vscode/settings.json`. See
[TUTORIAL.md](TUTORIAL.md) for the full settings reference and editor recipes for
Neovim, Sublime Text, Helix and Vim.

### CLI (`tools/lsp_query.py`)

The repository ships a headless LSP client for diagnostics, hover/goto/references,
symbols, completion, inlay hints, code actions and rename (dry-run by default). It
reads `<root>/.vscode/settings.json` and `ENF_LSP_BIN` (default
`/opt/enf-lsp/enforce-script-lsp`):

```bash
export ENF_LSP_BIN="$PWD/target/release/enforce-script-lsp"
python3 tools/lsp_query.py --root examples/tutorial-mod \
  diagnostics examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialBroken.c
python3 tools/lsp_query.py --root examples/tutorial-mod hover \
  examples/tutorial-mod/tutorial_mod/Scripts/4_World/TutorialMod.c 76 12
```

Additional CLI modes for scripted investigations:

- `--json` — one JSON object (`cmd`/`ok`/`result`, plus optional `resolved`/`hint`/
  `enclosing`) instead of human text;
- `--batch-jsonl` — JSONL requests from stdin executed in one LSP session with one JSON
  response per line (`profile`/`enclosing`/`scope`/`class`/`container`/`module`/`exact`/`kind`
  can be set per request);
- `--files` / `--count` — group `references`/`implementation` locations per file or print
  only the total; `--enclosing` — append `[Class.Method]` enclosing context to each
  location (`references`/`implementation`);
- `--follow-declaration` — auto-jump from a declaration signature position to the symbol
  name; `references` prints a `resolved:` summary of the symbol at the query position.
- `incoming-calls` / `outgoing-calls` — call hierarchy for a method/function (standard LSP
  `prepareCallHierarchy`/`incomingCalls`/`outgoingCalls`; works for `super`/`modded` chains).
- `symbols` options: `--scope {all,root,deps}`, `--class NAME` (hierarchy-aware), `--container
  NAME` (exact `containerName`), `--module NAME`, `--exact`, `--kind
  {class,enum,function,method,field,variable,enumvariant}`, `--limit N` (0 = 200, max 1000).
  Any extended flag or a dotted `Class.Method` query uses the custom command and prints
  `[relation:declaration] [origin:module]` labels; bare `symbols <query>` uses standard
  `workspace/symbol`. If the server lacks the custom command, the CLI falls back and warns
  that the 200-symbol cap may already have cut results.
- `document-symbols`/`symbols` print name positions, so their `file:line:col` output can be
  passed directly to `hover`/`references`/`implementation`.

See [TUTORIAL.md](TUTORIAL.md) for commands and expected results on the bundled
`examples/tutorial-mod` fixture.

### OpenCode

In `opencode.jsonc`:

```jsonc
{
  "lsp": {
    "enforce-script": {
      "command": ["/path/to/enforce-script-lsp"],
      "extensions": [".c", ".layout"],
      "initialization": {
        "dependencyRoots": [
          "/path/to/DayZ/scripts",
          "/path/to/another-mod-Scripts"
        ]
      }
    }
  }
}
```

## Configuration (`initializationOptions`)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `dependencyRoots` | `string[]` | `[]` | Extra source roots to index (e.g. the vanilla engine scripts). All `.c` under them are indexed "lightly" (signatures from the AST). |
| `defaultDefines` | `string[]` | `[]` | Preprocessor defines applied to every file (engine feature flags that no `config.cpp` declares, e.g. `FEATURE_NETWORK_RECONCILIATION`). Merged into the per-module `defines[]`, dependency configs and preload `#define`s. |
| `serverDefines` | `string[]` | `["SERVER"]` | Defines added only while `activeProfile` is `server` (e.g. `SERVER`, `NO_GUI`). |
| `clientDefines` | `string[]` | `[]` | Defines added only while `activeProfile` is `client`. |
| `activeProfile` | `"client" \| "server"` | `"client"` | Active defines profile for diagnostics. Can be switched at runtime via `enforceScriptLsp.setDefinesProfile`. |
| `lintMaxConcat` | `number` | `15` | Max `+` operators in one expression before the `Formula too complex` lint error. |
| `lintMaxLogical` | `number` | `15` | Max `||`/`&&` operators in one expression (empirically 16 `&&` / 18 `||` fail in engine; vanilla 10-operator chains are valid). |
| `lenientMemberScope` | `boolean` | `false` | Treat a bare name as defined if it's a member of *any* class. Affects diagnostics and navigation only — completion always stays strict. |
| `indexDependencyUsages` | `boolean` | `false` | Collect identifier usages (find-references) inside dependency roots. Off by default: faster startup and lower memory; project usages and references to dependency symbols from project files still work. Set `true` to list occurrences inside dependency files. |
| `cacheEnabled` | `boolean` | `true` | Use the persistent dependency-index snapshot cache under `$XDG_CACHE_HOME/enforce-script-lsp` (fallback `~/.cache/enforce-script-lsp`). Disable via this option or env `ENFORCE_LSP_CACHE=0`. |
| `diagnoseDependencyRoots` | `boolean` | `false` | Publish parser/semantic/lint diagnostics for files under `dependencyRoots`. Off by default: those files are still parsed/indexed for hover/goto/completion, but kept quiet. Set `true` (or CLI `--diagnose-dependency-roots`) when debugging dependency sources. |
| `nonModdableClasses` | `string[]` | `[]` | Additional engine class names that cannot be extended with `modded class` (merged with the calibrated DayZ 1.30 list of 274 classes in `src/non_moddable.rs`). |
| `unknownTypeSeverity` | `"warning" \| "error" \| "off"` | `"warning"` | Diagnostic severity for unknown type names in `TypeRef` positions (fields, params, locals, `new`/`cast`, template args). Includes a `did you mean` suggestion; disabled when no `dependencyRoots` are configured. |

The project root is taken from the LSP `rootUri` (the opened folder) or the first
`workspaceFolders` entry — no configuration needed for a single mod.

## Deploying (operational notes)

Build, then atomically replace the binary and **restart the running server process**:

```bash
cargo build --release
cp target/release/enforce-script-lsp /path/to/enforce-script-lsp.new
mv /path/to/enforce-script-lsp.new /path/to/enforce-script-lsp
# IMPORTANT: the editor/LSP client keeps the OLD inode. Kill the running process so
# the client relaunches against the fresh binary:
pkill -f 'enforce-script-lsp --stdio'   # the editor relaunches it lazily
```

**Why the restart is required.** `mv` swaps the path to a new inode, but a process that
already loaded the binary keeps the old inode in memory. Symptoms of a stale server: recent
fixes don't take effect, `exe` shows `(deleted)` in `ls -li /proc/<PID>/exe`. Check:

```bash
ls -li /proc/$(pgrep -f 'enforce-script-lsp --stdio')/exe   # "(deleted)" = stale
```

## Architecture

### Modules

- **`lexer.rs`** - Tokenizes Enforce Script source code into tokens (plus the
  `#ifdef`/`#ifndef`/`#else`/`#endif` preprocessor)
- **`parser.rs`** - Parses tokens into an Abstract Syntax Tree (AST)
- **`semantic.rs`** - Performs semantic analysis and builds symbol tables (per-file) +
  `GlobalEnvironment` for cross-file resolution
- **`workspace.rs`** - `config.cpp` discovery, prefix map, compiled directories, `defines_for`,
  module keys, `.styles` names/locations and `.layout` index (widgets/templates/prefix aliases)
- **`layout.rs`** - `.layout` GUI parser/validator, widget/template summary extraction and
  cross-file layout index (path/widget lookup)
- **`index.rs`** - cross-file `SymbolIndex` (name → occurrences) + class hierarchy, generic
  template parameters and typedef aliases; builds leniently across client/server profiles with
  parallel parsing (files whose directives do not depend on differing defines are parsed once);
  project files collect find-references usages, dependency roots only when
  `indexDependencyUsages` is enabled
- **`cache.rs`** - persistent dependency-index snapshot cache (content-addressed binary
  snapshot validated by format version, checksum and dependency/config/defines fingerprint;
  dependency roots skip rename-only name/local spans)
- **`lint.rs`** - Enforce-specific lint checks
- **`perf_log.rs`** - JSONL performance logger (startup/request/cache/env phases; enabled by
  the LSP entry point only, so tests do not write logs)
- **`lsp.rs`** - LSP server implementation using tower-lsp
- **`main.rs`** - Entry point that starts the LSP server

### Performance logging

The LSP writes one JSONL log per server run to `/var/logs/enforce-script-lsp/`
(override with `ENFORCE_LSP_LOG_DIR`; falls back to `/tmp/enforce-script-lsp/logs/`
when the directory is not writable). Events cover workspace build/derivation,
parallel index parse (file/attempt counts, slowest files), identity resolution,
per-document analysis (`env_ms`, `env_cache_hit`, `semantic_ms`, `lint_ms`), debounced
re-index, profile switch and `config.cpp` rebuilds. Cache events: `cache.lookup`,
`cache.hit`, `cache.miss` (with reason), `cache.save`, `cache.evict`, `cache.disabled`
(with `format_version`/fingerprint); env cache: `env.build`, `env.hit`, `env.cache_clear`,
`env.invalidate`; `memory.trim` (allocator RSS before/after); `did.open`/`did.change`;
`generation.bump` (old/new generation + reason for workspace/index); interactive `request` latency (`hover`, `goto_definition`, `references`,
`completion`, …) with index/doc state snapshot and hover trace (`line`/`character`/`result`/
`branch`/`reason`/`symbol`/`resolved_type`, `line_text` on miss); `startup.ready` includes
`index_generation`, workspace generation, `env_builds`, `env_hits`, `pending_edits`, `rss_mb`;
`process.start` includes exe path/size/mtime. `lsp_query --verbose` prints binary sha256/mtime,
server pid/log dir, open-file bytes/sha256, index-ready time and raw request/response.
Each line carries `ts_ms`, `uptime_ms`, `pid`, `event`. Summarize logs with
`tools/perf_report.py` (startup phases, cache hit/miss, env medians, request p50/p95).

### Key Data Structures

- `Token` - Represents a lexical token with type, lexeme, and position
- `Expression` - Represents Enforce Script expressions in the AST
- `Statement` - Represents Enforce Script statements in the AST
- `Declaration` - Represents top-level declarations (classes, enums, functions, typedefs)
- `Symbol` - Represents a symbol in the symbol table with scope and type information
- `SymbolTable` - Maintains symbols across scopes for semantic analysis

## Testing

The project includes comprehensive unit tests for all major components:

```bash
# Run all tests
cargo test

# Run tests with output
cargo test -- --nocapture

# Run specific test module
cargo test lexer::tests
cargo test parser::tests
cargo test semantic::tests
```

### Test Coverage

- ✅ Lexer: Keywords, identifiers, numbers, strings, operators, comments
- ✅ Parser: Classes, enums, functions, expressions, statements
- ✅ Semantic: Symbol resolution, undefined variable detection
- ✅ Integration: End-to-end parsing and analysis

## Enforce Script Syntax Reference

The implementation follows the official Enforce Script syntax as documented in `ENFORCE-SCRIPT-SYNTAX.md`, which covers:

- Basic syntax (code blocks, variables, functions, comments)
- Operators (arithmetic, assignment, relational, logical, bitwise)
- Keywords and modifiers
- Types (primitives, objects, enums, templates, arrays)
- Control structures (if/else, switch, for, foreach, while)
- Object-oriented features (classes, inheritance, constructors/destructors)
- Managed classes and automatic reference counting
- Modding features (modded classes, modded constants)

## Known limitations

See [Limitations / not implemented](#limitations--not-implemented) above for the current list
of deliberate gaps (conservative type checking, client/server-only profiles, single-root
workspace folders, full-snapshot dependency cache, layout hover/quick fixes).

## 🤝 Contributing

Contributions are welcome! Please see [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines.

### Priority Areas

1. **Parser coverage** — additional engine syntax quirks and error recovery.
2. **Type inference** — user-defined generic typedef unwrapping, overload resolution,
   deeper `auto`/`out` inference.
3. **Performance** — per-file incremental dependency cache, faster cold indexing.
4. **Layout tooling** — hover/quick fixes, `.imageset`/font checks, widget navigation from `.c`.
5. **Tests** — regression fixtures for real-world Enforce projects and layout files.
6. **Documentation** — keep feature and limitation lists current.

### Development

```bash
# Run tests
cargo test

# Format code
cargo fmt

# Run linter
cargo clippy

# Build documentation
cargo doc --open
```

## License

See LICENSE file for details.

## Acknowledgments

- Bohemia Interactive for the Enforce Script language specification
- The tower-lsp library maintainers for the excellent LSP framework
- The Rust community for the robust tooling ecosystem
