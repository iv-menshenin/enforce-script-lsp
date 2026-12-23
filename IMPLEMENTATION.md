# Implementation Details

This document is a short overview of how `enforce-script-lsp` is put together. For the
exhaustive module-by-module reference (data structures, every check, every option) see
[AGENTS.md](AGENTS.md). For usage and editor setup see [TUTORIAL.md](TUTORIAL.md).

## Goals

- **Project-aware**: understand DayZ mod workspaces through `config.cpp` (modules,
  `files[]`, `defines[]`, `requiredAddons[]`), not just single files.
- **Fast enough for large workspaces**: parallel parsing, a lenient union index across
  client/server define profiles, a persistent dependency snapshot cache, and an
  in-memory cross-file environment cache.
- **Conservative diagnostics**: report what the Enforce compiler/engine rejects (with
  rules calibrated against DayZServer 1.30 where applicable) and stay silent for
  unknown/dynamic/unindexed types instead of producing false positives.
- **Navigation without a compiler**: hover, definition, references, implementation,
  type definition, symbols, completion, inlay hints, signature help, rename, code
  actions — over project files and external dependency roots (vanilla/Expansion).

## Module map

| Module | Responsibility |
|---|---|
| `src/main.rs` | Starts the stdio LSP server. |
| `src/lexer.rs` | Tokens, literals, comments, and the `#ifdef`/`#ifndef`/`#else`/`#endif` preprocessor (`#define`/`#undef` in active branches). |
| `src/parser.rs` | Recursive-descent AST parser: declarations, statements, expressions, templates, casts, C-style arrays (`TypeRef::Array`), attributes, spans for navigation/rename. Tolerant of vanilla syntax and incomplete code. |
| `src/semantic.rs` | Per-file symbol tables, scopes, class hierarchy, `GlobalEnvironment` (cross-file globals/types/members/parameters/typedef aliases/template params), type inference, type/operator/context/layout checks, diagnostics. |
| `src/workspace.rs` | Discovers every `config.cpp` under the root (and dependency roots), builds `compiled_dirs`, prefix map, defines (module `defines[]`, dependency configs, preload `#define`s), `.styles` names/locations, and the `.layout` index. |
| `src/index.rs` | `SymbolIndex`: name → definitions + usages, class parents, template params, typedef aliases, per-file local types; built leniently from the client/server workspaces with parallel parsing; supports find-references identities (`g:`/`m:`/`l:`) and call-hierarchy helpers (`usages_for_identity`, `declaration_for_identity`, `incoming_calls_for`, `outgoing_calls_for`). |
| `src/cache.rs` | Persistent dependency snapshot cache: content-addressed binary snapshot (format v5) validated by format version, checksum and fingerprint; streamed incrementally while merging (`DependencySnapshotBuilder`); atomic writes with eviction. |
| `src/lint.rs` | Enforce-specific lint rules (chain limits, ternary, line break after `.`, reserved names, `ToLower`/`ToUpper` in `+`, `array-swap-remove-order`), stable rule ids and inline `lint:allow` suppression. |
| `src/layout.rs` | `.layout` parser/validator and `LayoutIndex` (widgets, positions, `layout` templates, prefix aliases) powering layout diagnostics and navigation. |
| `src/perf_log.rs` | JSONL performance logging (phase timings, cache/env events, requests, RSS, `memory.trim` via `malloc_trim`). |
| `src/lsp.rs` | `tower-lsp` backend: `initialize`/`initialized`, document sync, diagnostics publishing, all LSP feature handlers, debounced `config.cpp`/`.styles` rebuilds, profile switching command, env cache, memory trimming. |
| `src/utils/` | `Position`/`Span`, error/diagnostic helpers. |
| `tools/lsp_query.py` | Headless CLI LSP client for diagnostics/navigation/symbols/rename/code actions and call hierarchy (`incoming-calls`/`outgoing-calls`); supports `--json`, `--batch-jsonl` (one session), `--files`/`--count`, `--enclosing`, declaration-signature hints and `resolved:` summaries; `symbols` filters (`--scope`, `--class`, `--container`, `--module`, `--exact`, `--kind`, `--limit`) via the `enforceScriptLsp.workspaceSymbols` command with standard-request fallback + `warning` (used for E2E checks and quick config verification). |
| `tools/perf_report.py` | Aggregates perf JSONL logs (startup phases, cache hit/miss, env/request timings). |
| `editor/vscode/` | Local VS Code/Cursor extension (language definition, TextMate grammar, settings → `initializationOptions`, `Set Defines Profile` command). |

## Data flow

```
initialize (rootUri/workspaceFolders, initializationOptions)
  └─ Workspace::build_with_overrides → discover config.cpp, compiled dirs, defines,
     styles, LayoutIndex
initialized
  └─ SymbolIndex::build_lenient(client_ws, server_ws)   (union of #ifdef branches)
     └─ persistent dependency snapshot cache (cache.rs)
didOpen / didChange
  ├─ .layout → layout::validate_layout (styles/classes/layout_index) → publishDiagnostics
  ├─ .styles / config.cpp → debounced workspace+index rebuild → re-analyze open docs
  └─ .c → lex (active profile + module/preload defines) → parse → semantic
         (plus alternate profile AST into DocumentData.alternate when text has #if and
          profiles differ; navigation-only, diagnostics discarded)
           (env + layout index) → lint → publishDiagnostics
request (hover/goto/references/completion/rename/…)
  └─ reads open DocumentData + SymbolIndex (+ env cache for cross-file context)
```

## Key invariants and design decisions

- **Profiles (`client`/`server`)**: diagnostics and rename use the active profile's defines;
  the symbol index is a lenient union of both profiles with per-occurrence client/server
  masks (cache v7, including templates/aliases) and per-profile `class_parents`, and open
  documents keep the other profile's AST in `DocumentData.alternate`. Navigation handlers pick `nav_doc_variants` by
  innermost-declaration coverage rank and use the active (or alternate) profile mask;
  `documentSymbol`/folding/semantic tokens/inlay hints merge both ASTs with deduplication.
  Runtime profile switch: `workspace/executeCommand` `enforceScriptLsp.setDefinesProfile`.
- **Visibility scope**: module = nearest `config.cpp` upward. Input scope (diagnostics,
  type/member resolution, hover/goto/completion) = module + transitive `requiredAddons` +
  `dependencyRoots`; reverse/query scope for `references`/`implementation`/call hierarchy/
  rename = declaration module's closure + dependent modules + `dependencyRoots`; no-file
  `workspace/symbol` = all project modules + `dependencyRoots`. Files outside any
  `config.cpp` fall back to the full scope. `GlobalEnvironment` is built per
  `(module, profile)` (env cache key) from visible/profile-filtered occurrences and parents;
  duplicate plain classes in the visible active profile are ERROR on all declarations
  (project/project both; project/dependency project only; dependency suppressed; `modded` and
  inactive `#ifdef` branches excluded; uncompiled files skipped).
- **Conservative type checking**: unknown/unindexed types, non-instantiated template
  parameters and overloaded callables are skipped. Operator/type/context rules for
  primitives are calibrated against the DayZServer 1.30 compiler and documented in
  `docs/research/operator-matrix-2026-12-22/README.md` (matrix A–E plus W5
  mini-calibration K1–K3). Operand errors and context errors are deduplicated via
  `expression_context_outcome`/`context_allows_generic` at the five context sites
  (field/local initializer, `=`, `return`, call argument).
- **Dependency roots**: indexed lightly for signatures/hierarchy/types/styles/layouts.
  Their diagnostics are suppressed unless `diagnoseDependencyRoots` is enabled.
  Dependency `config.cpp` files contribute `defines[]` (applied globally); dependency
  snapshot cache holds only dependency `FileIndexData`.
- **Cross-file environment (layered)**: `GlobalEnvironment` has an overlay layer (existing pub
  maps) plus `base: Option<Arc<GlobalEnvironment>>` (shared dependency-root env per profile)
  and `masked_classes`/`excluded_all_members` for project-shadowed classes; semantic uses
  accessor methods combining layers. `environment_for_scope` builds only a small project
  overlay from `project_occurrences_by_name`; env cache stores base envs once per profile +
  overlay LRU `ENV_CACHE_LIMIT = 16` keyed `(module_key, profile)`; cleared before workspace
  rebuild/profile switch/last-doc close. Scoped occurrences for references/rename/call
  hierarchy are resolved on demand in query scope+profile (`by_usage` + reusable `ScopeView`;
  `*_with_view` API, one pass per identity), not from the global `by_identity` snapshot
  (legacy/test only; `ensure_identities`/`resolve_identities` are not called in LSP/build).
  Masked classes preserve allowed dependency `modded` members; dep-vs-dep duplicate plain
  classes in the shared base are chosen deterministically by URI (no preferred-module tier in
  base; no active-profile dependency duplicates exist in current repos). Reanalysis of open
  documents is sorted by module; stale debounced reindex runs abort early.
- **Memory**: `perf_log::trim_memory` calls glibc `malloc_trim(0)` and logs before/after
  RSS after startup build, workspace rebuilds, env-changed reindex and last-doc close;
  dependency snapshot cache is serialized incrementally on a miss (no cloned copy of all
  dependency data).
- **Duplicate classes**: in-scope duplicates are diagnosed as ERROR (see above) using the
  module's query scope (closure ∪ dependents), so one-way `A requires B` flags both; env
  selection among visible duplicates prefers the same module, then `requiredAddons[]`
  dependencies, then a deterministic URI. Hierarchy classification uses member span inside the
  `modded` class declaration (plain+modded in one file works); dotted queries that do not
  resolve to a class (e.g. `Enum.Variant`) fall back to global name search. Class-qualified member lookup (`Class.Method`/`--class`) walks
  the class and all ancestors (including implicit `Class`, `origin|parent × inherit|modded`,
  `Class` standalone with no descendants) and uses per-module scopes for duplicate class names
  without a file. `workspace/symbol` returns plain `SymbolInformation[]`; the extended
  `enforceScriptLsp.workspaceSymbols` command adds `origin`/`module`/`relation`/`declaration`
  and `hint`.
- **Call hierarchy**: `prepareCallHierarchy` resolves the callable identity at the position
  (same identity resolution as references), `incomingCalls` aggregates usages across the
  override family (`call_hierarchy_family_identities`: base + derived overrides) and groups them
  by caller declaration (`enclosing_class`/`enclosing_method_line`), `outgoingCalls` resolves
  usages inside the caller method to callee declarations (`super.Method` prefers the base/plain
  declaration). Items use name-span `selection_range` and carry `{identity, line}` in `data`.
  Performance: `usage_names_by_method` (in-memory, not in the cache) limits outgoing scans to
  the caller method; incoming groups caller lookups per `(uri, line)`. Known limitation: member
  calls on chains/literals (`GetGame().GetWorkspace().CreateWidgets(...)`) have no resolved
  receiver identity and are not listed.
- **Symbol positions and references**: `documentSymbol` returns full declaration `range`
  plus `selectionRange` pointing at the name (`name_span`); `workspace/symbol` uses the
  indexed declaration name spans (`name_span_for_symbol`, fallback to the full span for
  dependency roots). References resolve `super.Member` in `modded class X` to the origin
  class `X` (`extends`-case to the parent), filter occurrences by the declaration module's
  query scope (closure + dependent modules + dependency roots) and profile, and include
  cross-module `modded`-chain declarations; rename uses the same query scope (dependent
  modules included, unrelated siblings excluded).
- **Layout integration**: `.layout` files are validated with known widget classes,
  attributes, styles, `scriptclass`/`ScriptParamsClass` (reference fields), and `layout`
  templates; `CreateWidgets`/`FindAnyWidget` in `.c` are checked against the layout index
  (including template widgets and `config.cpp` prefix aliases) and recorded as widget
  references for navigation.
- **Lint rule ids**: every `LintIssue` carries a stable `rule` id, sent as
  `Diagnostic.code`; inline `// lint:allow <rule-id>` on the finding line or the line
  above suppresses only that rule.
- **Persistent cache format v5**: bump `FORMAT_VERSION` in `src/cache.rs` on any change
  to the serialized layout; edits invalidate by fingerprint (workspace/dependency roots,
  defines profiles, parsed `config.cpp` fields, dependency file size/mtime).

## Extension points

| Task | Where to start |
|---|---|
| New lint rule | `src/lint.rs`: add `LintIssue { rule, message, line, is_error }`; add tests in `lint.rs`; document in `README.md`/`AGENTS.md`. |
| New semantic/type rule | `src/semantic.rs`: operand validation (`binary_operand_info`/`binary_operand_error_message`) and/or context validation (`expression_context_outcome`/`context_allows_generic`); add tests with `analyze_errors` (asserts parser errors are empty). |
| New layout check | `src/layout.rs` validator + `LayoutContext` lookups; update `docs/layout-validation.md`. |
| New LSP capability | `src/lsp.rs` `LanguageServer` impl; advertise capability in `ServerCapabilities`; add a `tools/lsp_query.py` subcommand for E2E checks. |
| Cache layout change | `src/cache.rs` (`FORMAT_VERSION`, encode/decode, cache tests). |
| Editor extension | `editor/vscode/extension.js` + `package.json` (settings → `initializationOptions`). |

## Testing

- Unit tests are co-located in each module (`#[cfg(test)] mod tests`), covering lexer,
  parser, semantic/type rules, index/cache, layout validation and LSP helpers.
  `cargo test` runs everything; use an isolated `CARGO_TARGET_DIR` if you want to keep a
  running server binary untouched.
- Fixtures: `examples/tutorial-mod` (+ `examples/tutorial-deps`) exercise diagnostics,
  navigation, layout checks and `dependencyRoots`; `TUTORIAL.md` lists the exact
  expected results.
- End-to-end checks: `tools/lsp_query.py` against real mods/vanilla scripts (see
  `TUTORIAL.md`), plus the operational notes in `AGENTS.md`.

## Related documents

- [AGENTS.md](AGENTS.md) — full developer reference (every module, feature, option and
  convention).
- [docs/research/](docs/research/) — API/behaviour research, including
  `operator-usage.md` and `operator-matrix-2026-12-22/` (DayZServer calibration).
- [docs/layout-validation.md](docs/layout-validation.md) — `.layout` format and rules.
- [docs/native-methods.md](docs/native-methods.md) — native method signatures notes.
- [ENFORCE-SCRIPT-SYNTAX.md](ENFORCE-SCRIPT-SYNTAX.md) — Enforce Script syntax reference.
