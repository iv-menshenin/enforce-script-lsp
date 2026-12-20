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

## 📚 Documentation

- **[Tutorial](TUTORIAL.md)** - Comprehensive guide to using and extending the LSP
- **[Contributing](CONTRIBUTING.md)** - Guidelines for contributors
- **[Syntax Reference](ENFORCE-SCRIPT-SYNTAX.md)** - Complete Enforce Script language specification
- **[Implementation Details](IMPLEMENTATION.md)** - Architecture and design decisions
- **[Developer Guide](AGENTS.md)** - Guide for AI agents and developers

## Features

### ✅ Implemented Features

- **Lexer/Tokenizer** - Complete tokenization of Enforce Script source code
  - Keywords, operators, literals, identifiers, comments
  - Support for all Enforce Script syntax elements

- **Parser** - Full AST generation for Enforce Script
  - Classes (with inheritance, modded classes, templates)
  - Functions and methods (with modifiers: private, protected, static, override, etc.)
  - Variables and fields (with modifiers: const, ref, autoptr, etc.)
  - Enums (with inheritance and custom values)
  - Control structures (if, else, switch, for, foreach, while)
  - Expressions (binary, unary, member access, indexing, new, etc.)
  - Typedefs
  - Nested generics (`map<string, ref array<int>>`), `[attr]` registration attributes,
    primitive types as objects/values (`string.Empty`, `!= int`), `Type name();`
    default-construction, generic base classes (`class X : array<T>`), C-style and class casts,
    `.!` negated member access, compound assignment (`^=`), and the `default` soft keyword.

- **Semantic Analyzer** - Symbol table and semantic analysis
  - Symbol resolution across scopes
  - Class hierarchy tracking
  - Type inference for variables
  - Undefined symbol detection
  - Cross-file resolution of global symbols and inherited members
  - Type-aware member validation (`obj.MissingField` / `obj.MissingMethod()`) with
    conservative skipping of unknown/dynamic/incomplete types; when the member exists on a
    derived class, the diagnostic suggests casting (e.g. `Object.IsSetForDeletion()` →
    `exists on derived class 'EntityAI'; cast first, e.g. EntityAI.Cast(...)`)
  - Method calls on string literals (`"ItemBase".ToType()`) are reported as errors — Enforce
    treats the literal as a class name in a member call; assign it to a string variable first
  - Conservative type checking for assignments/initializers, call arguments
    (`Incompatible parameter`), and return types (`string x = s.ToLower()` → error)
  - `modded class` rules: engine classes (`Object`, `Entity`, `EntityAI`, `Man`, `Human`,
    `DayZPlayer`, `InventoryItem`) cannot be modded (ERROR), and a `modded class X` must live in
    the same script module (`3_Game`/`4_World`/`5_Mission`) as the original `class X` (ERROR);
    extra engine class names via `nonModdableClasses`
  - Redundant up-cast warning: `Target.Cast(expr)` where the static type of `expr` is already
    `Target` or a subclass (compiler: `No need to use 'Cast' for up-casting`); down-casts and
    unknown types are not flagged
  - Unknown type warning: type references in fields, parameters/returns, local declarations,
    `foreach`, `typedef`, `extends`, `New`/`Cast`/generic arguments (`array<ref Typo>`) are
    validated against the index/template parameters; default `WARNING` with a `did you mean`
    suggestion (`unknownTypeSeverity`: `warning`/`error`/`off`). Disabled when no
    `dependencyRoots` are configured (engine types would otherwise be unknown)

- **Diagnostics** - Real-time error and warning detection with accurate positions
  - Syntax errors from parser with line/column information
  - Semantic errors from analyzer
  - Undefined variable warnings

- **Completion** - IntelliSense support
  - All Enforce Script keywords
  - Symbols from symbol table (classes, methods, fields, variables)
  - Context-aware completions
  - Member completion after `.` — resolves `obj.` (or `this.`/`super.`) to the type and offers
    its fields/methods, including inherited ones

- **Hover Information** - Rich symbol information on hover
  - Symbol type and kind display
  - Method/function signatures with parameters, `out`/`inout`/`ref` and defaults
  - Markdown-formatted code blocks
  - Definition location highlighting

- **Go to Definition** - Navigate to symbol definitions
  - Jump from usage to definition
  - Works with classes, functions, methods, variables
  - Cross-file via the project index, including call chains through return types
    (e.g. `GetGame().GetCallQueue(...).CallLater(...)`)

- **Find References** - Find all usages of a symbol, scope-aware and cross-file
  - Resolves the symbol to a canonical identity — global, class member (field/method),
    or local variable — so `m_X` in one class isn't conflated with `m_X` in another
  - Member access (`obj.method`) resolves through the object's declared type; local/parameter
    types are scoped per method (same-named `cond` in another method cannot overwrite the type),
    and dotted field chains (`objective.ToComplete.Quantity`) resolve through field types
  - Returns every matching usage across the whole project, not just the current file

- **Go to Implementation** - From a method declaration/call (or a class) find overrides
  and implementations in derived classes (including `modded class` members)

- **Go to Type Definition** - From a variable/field/parameter/member expression jump to
  the class/enum definition of its type (`array<Foo>` prefers `Foo`)

- **Workspace Symbols** - Search symbols across the indexed project/dependencies
  (`workspace/symbol`; case-insensitive substring, prefix/exact ranking, capped)

- **Rename** (with `prepareRename` + `RenameOptions.prepareProvider`) - Scope-aware rename
  based on the identity tree (`g:`/`m:`/`l:`), not textual replacement: renames declarations
  and usages of the same symbol across files, keeps same-named fields/locals in other scopes
  untouched, expands method overrides in derived classes, respects duplicate-class module
  priority, and refuses keywords/primitives/builtins and dependency-root symbols. New-name
  collisions are not pre-checked (run diagnostics after applying); only the active profile's
  AST is used for declarations under the cursor (switch the defines profile for the other
  `#ifdef` branch)

- **Signature Help** - Function/method parameter hints
  - Basic signature information
  - Shows function names and signatures

- **Document Symbols** - Outline view
  - Classes with fields and methods
  - Functions
  - Enums with variants
  - Hierarchical symbol tree

- **Folding Ranges** - Code folding support
  - Classes and methods
  - Code blocks

### 🧩 Project-aware features

- **config.cpp discovery** — walks the workspace, finds every `config.cpp`, parses
  `dir`/`files[]`/`defines[]`, and derives the set of compiled directories (both the
  "prefix" style `my_mod/3_Game` and the full-path style `SomeMod/Core/Scripts/3_Game`).
- **"excluded from compilation" warning** — flags a `.c` file that is not under any
  module's `files[]` (the classic "forgot to add the directory to config.cpp" footgun).
- **defines-aware `#ifdef`** — keeps/skips `#ifdef X`/`#ifndef X`/`#else`/`#endif` branches
  according to the module's `defines[]` from `config.cpp`, dependency-root configs, preload
  `#define` files (`*_Defines.c` / `*Preload*`), plus `defaultDefines`.
- **client/server define profiles** — `activeProfile` (`client` or `server`) adds
  `serverDefines` / `clientDefines` for diagnostics. The cross-file index is built over both
  profiles (lenient: symbols from both `#ifdef SERVER` branches are navigable) while open
  documents are diagnosed against the active profile. `workspace/executeCommand`
  `enforceScriptLsp.setDefinesProfile` switches the profile in a running session without
  restart; the VS Code extension exposes a command for it.
- **live `config.cpp` reload** — changes to `config.cpp` (in-memory `didOpen`/`didChange` or
  watched files) trigger a debounced workspace + index rebuild and re-analysis of open docs.
- **`.layout` validation** — parses and validates DayZ `.layout` GUI files (in
  `src/layout.rs`): balanced braces/quotes, single root widget, `*WidgetClass` names,
  `scriptclass` class existence in the index and `ScriptParamsClass` keys against the
  class's `reference` fields
  (with suggestions), attribute arity/values/flags/colors/enums, unquoted multi-word
  attributes, negative sizes, duplicate widget names, `Margin`/`Padding` arity,
  `"exact text size"` without `"exact text" 1`, and `style` names collected from
  `.styles` files (workspace, dependencies and vanilla `gui/looknfeel`). The VS Code
  extension associates `.layout` with the language server automatically.
- **`workspaceFolders` fallback** — if the client omits the deprecated `rootUri`, the first
  workspace folder is used as the project root.
- **Cross-file symbol index** — indexes all compiled `.c` files and powers go-to-definition,
  completion, hover, and scope-aware find-references across files (not just the current document).
  Built asynchronously on a blocking thread so the server stays responsive while it indexes.
- **`dependencyRoots`** — indexes extra source roots (the vanilla engine scripts and other
  dependency roots) "lightly" (signatures straight from the AST), so engine globals like
  `Math`, `vector`, `GetGame` resolve too. `defines[]` from every dependency-root
  `config.cpp` (including nested `*/Scripts/config.cpp`, e.g. `EXPANSIONMODHARDLINE`) are
  collected and applied globally; duplicate classes in monorepos prefer the current module,
  then modules listed in its `requiredAddons[]`.
- **`lenientMemberScope`** — opt-in looser scoping where a bare name is treated as defined if
  it's a member of any class (diagnostics/navigation only).
- **Engine constants** — a built-in list of engine constants that exist without a script
  declaration (e.g. `DT_CUSTOM`, input-action constants) is suppressed so they don't read as
  `undefined identifier`.
- **Enforce-specific lint** (`lint.rs`) — long `+`/`||`/`&&` chains, a `&&`/`||` nested inside a
  string `+` expression (a native engine crash), the ternary operator, a line break after `.`,
  a field/variable named after a built-in class, and `ToLower()`/`ToUpper()` used inside a
  string `+` concatenation (they mutate the receiver and return `int`; warning only).
  Duplicate variable declarations
  (including `foreach` loop variables, which are method-scoped in Enforce) are reported by
  the semantic analyzer with the diagnostic placed on the duplicate declaration.

### 🚧 Partially Implemented

- **Member completion after `.`** — resolves `obj.`/`this.`/`super.`, call chains
  (`GetGame().GetCallQueue().`), template element types (`arr[i].`, `map[k].` → value type),
  literals (`"abc".`), and primitive/static members via indexed engine classes (`vector.Zero`);
  generic typedef aliases of containers are not unwrapped yet.
- **Code Actions** — Quick Fix: insert missing `;` for parser `Missing ';'` warnings
  (`textDocument/codeAction`, kind `quickfix`); other quick fixes/refactorings are planned.

Implemented (previously stubs):

- **Inlay Hints** — parameter-name hints at call sites (including `out`/`inout`/`ref`
  modifiers) and inferred type hints for `auto` local variables.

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

### VS Code Integration

To use with VS Code, you'll need to create or update a VS Code extension that uses this LSP server. Example configuration:

```json
{
  "command": "path/to/enforce-script-lsp",
  "args": []
}
```

### OpenCode

In `opencode.jsonc`:

```jsonc
{
  "lsp": {
    "enforce-script": {
      "command": ["/path/to/enforce-script-lsp"],
      "extensions": [".c"],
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
| `indexDependencyUsages` | `boolean` | `false` | Collect identifier usages (find-references) inside dependency roots (vanilla/Expansion/COT/CF). Off by default: cuts ~800k usages to ~55k (faster startup, ~35% less memory); project usages and references to vanilla symbols from project files still work. Set `true` for the old behaviour (find-references will also list dependency-file occurrences). |
| `cacheEnabled` | `boolean` | `true` | Use the persistent dependency-index snapshot cache under `$XDG_CACHE_HOME/enforce-script-lsp` (fallback `~/.cache/enforce-script-lsp`). Disable via this option or env `ENFORCE_LSP_CACHE=0`. |
| `diagnoseDependencyRoots` | `boolean` | `false` | Publish parser/semantic/lint diagnostics for files under `dependencyRoots` (vanilla/Expansion/COT/CF). Off by default: those files are still parsed/indexed for hover/goto/completion, but kept quiet because engine code uses C++-only members and ASI style. Set `true` (or CLI `--diagnose-dependency-roots`) when debugging dependency sources. |
| `nonModdableClasses` | `string[]` | `[]` | Additional engine class names that cannot be extended with `modded class` (merged with built-in `Object`, `Entity`, `EntityAI`, `Man`, `Human`, `DayZPlayer`, `InventoryItem`). |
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
  module keys and `.styles` style names
- **`layout.rs`** - `.layout` GUI parser/validator (diagnostics for brace/attribute/style/widget errors)
- **`index.rs`** - cross-file `SymbolIndex` (name → occurrences) + class hierarchy; builds
  leniently across client/server profiles with parallel parsing (files whose directives do not
  depend on differing defines are parsed once); project files collect find-references usages,
  dependency roots only when `indexDependencyUsages` is enabled
- **`cache.rs`** - persistent dependency-index snapshot cache (content-addressed binary
  snapshot validated by format version, checksum and dependency/config/defines fingerprint;
  ~12 MB / ~70 ms load on `dayz-devaliada`; dependency roots skip rename-only name/local spans)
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
`env.invalidate`; `did.open`/`did.change`; `generation.bump` (old/new generation + reason for
workspace/index); interactive `request` latency (`hover`, `goto_definition`, `references`,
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

## Current limitations / roadmap

- **`modded class` merging** — the members of `modded class X` are indexed under `X` (so they
  resolve), but `class_parents` is not merged: a `modded class X` without `extends` overwrites
  the base `class X : Parent`, breaking the inheritance chain. Separately, `Symbol 'X' already
  defined` is a per-file scope error (the same name declared twice in one file — e.g. a global
  function overload), not a cross-file merge issue.
- **Type checking is conservative**: assignments/arguments/returns with known primitive or
  indexed class types are checked; `out`/`inout` arguments must be assignable lvalues
  (variables, fields, indexes, `this`/`null` are accepted). Container generic inference
  covers `array<T>`/`set<T>` indexing and `.Get()` → `T`, `map<K,V>` indexing/`.Get()` →
  `V`; user-defined generic class template substitution and full `out` type inference remain
  conservative/limited. Unknown/unindexed types, `auto`, generic template parameters and
  overloaded callables are skipped to avoid false positives.
- **`#ifdef` alternatives**: diagnostics cover the active profile (`client`/`server` plus
  config/preload defines); arbitrary alternative define combinations require a separate
  profile/query. The index is lenient across the client/server profile pair.
- **`.layout` validation** covers structure, widget classes, attribute formats, styles and
  duplicate names; semantic checks such as `scriptclass` class existence, `ScriptParamsClass`
  vs `reference` fields, `layout` template path resolution and `FindAnyWidget`/`CreateWidgets`
  cross-file checks are planned for a later step.
- **Rename limitations** — rename is refused for a new name that already exists in the target
  scope (local method scope, class hierarchy/derived classes, or global scope); rename is
  refused for symbols declared in dependency roots; declarations in the inactive `#ifdef`
  branch are not in the open document AST (switch `activeProfile`/`--profile` first).
- **Persistent index cache** — dependency roots (vanilla/Expansion/COT/CF, ~5.4k files) are
  cached as one content-addressed binary snapshot (fingerprint includes dependency file
  metadata, both profile define sets and `config.cpp`/preload state; format version + checksum;
  atomic write; corrupt/stale cache silently falls back to a full rebuild). Project files
  (~300) are always parsed fresh. Full per-file incremental cache for arbitrary dependency
  edits is not implemented (a fingerprint change rebuilds the whole dependency snapshot).

## 🤝 Contributing

Contributions are welcome! Please see [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines.

### Priority Areas

1. **Complete LSP Features** - Finish implementing goto definition, find references, rename, etc.
2. **Enhanced Type Checking** - More sophisticated type inference and checking
3. **Better Error Recovery** - Improve parser error recovery for better diagnostics
4. **Performance** - Optimize parsing and semantic analysis for large files
5. **Documentation** - Add more inline documentation and examples
6. **Tests** - Expand test coverage for edge cases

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
