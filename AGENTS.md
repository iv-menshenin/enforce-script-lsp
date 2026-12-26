# Enforce Script Language Server Developer Agent

This project contains an implementation of an LSP (language server protocol) for the Enforce Script programming language used with the Enfusion game engine and for modding video games such as DayZ.
The LSP is implemented using Rust and the `tower-lsp` library, primarily for use within Visual Studio Code via the `devz-tools` extension.

It is a **project-aware** language server: it discovers a mod's `config.cpp` files, indexes the whole project (and, optionally, the vanilla engine scripts and other dependency roots), and resolves symbols across files and up the inheritance chain.

## Project Structure

```
enforce-script-lsp/
├── Cargo.toml              # Rust package manifest with dependencies
├── AGENTS.md               # This file - developer guide for AI agents
├── ENFORCE-SCRIPT-SYNTAX.md # Complete Enforce Script language specification
├── TUTORIAL.md             # User tutorial: fixtures, editor recipes, config, troubleshooting
├── CONTRIBUTING.md         # General contributor guide
├── IMPLEMENTATION.md       # Short architecture overview and extension points
├── README.md               # User-facing documentation with quick start
├── docs/                   # Research notes/calibration (docs/research/), plans (docs/plans/), decisions.md
├── examples/tutorial-mod/  # Bundled tutorial fixture (+ examples/tutorial-deps/)
├── editor/vscode/          # Local VS Code/Cursor extension (settings → initializationOptions)
├── tools/                  # lsp_query.py (headless LSP CLI), perf_report.py, e2e/check_regression.py
└── src/
    ├── main.rs            # Entry point (~15 lines)
    ├── lexer.rs           # Tokenizer + preprocessor (#ifdef/#ifndef/#else/#endif)
    ├── parser.rs          # AST generator (recursive descent; non-moddable class error)
    ├── non_moddable.rs    # calibrated 274 non-moddable engine classes (DayZ 1.30)
    ├── semantic.rs        # Per-file symbol tables + GlobalEnvironment (cross-file)
    ├── workspace.rs       # config.cpp discovery, prefix map, compiled dirs
    ├── index.rs           # cross-file SymbolIndex + class hierarchy
    ├── cache.rs           # persistent dependency-index snapshot cache
    ├── lint.rs            # Enforce-specific lint checks
    ├── layout.rs          # DayZ .layout parser/validator + widget/template layout index
    ├── perf_log.rs        # JSONL performance logger (/var/logs/enforce-script-lsp)
    ├── lsp.rs             # LSP server implementation (tower-lsp)
    └── utils/             # Utility modules
        ├── mod.rs         # Module declarations with doc comments
        ├── position.rs    # Position and Span types
        ├── error.rs       # Error types and handling
        └── diagnostics.rs # Diagnostic utilities
```

## Core Components

### 1. Lexer (`src/lexer.rs`)
- **Purpose**: Tokenizes Enforce Script source code into typed tokens
- **Key Types**: `TokenType`, `Token`, `Lexer`
- **Functionality**: 
  - Handles all Enforce Script keywords (class, enum, modded, proto, etc.)
  - Operators and delimiters
  - String literals with escape sequences
  - Integer, float, and hex literals
  - Single-line (`//`) and multi-line (`/* */`) comments
  - Vector literals (e.g., `"1 2 3"`)
  - The `#ifdef`/`#ifndef`/`#else`/`#endif` preprocessor (evaluated against active defines)
  - In-file `#define`/`#undef` in active branches
  - Primitive types as objects/values: `string`/`float`/`int`/`bool`/`vector`/`typename`
    followed by `.` are emitted as identifiers so `string.Empty` is a member access.

### 2. Parser (`src/parser.rs`)
- **Purpose**: Parses tokens into Abstract Syntax Tree (AST)
- **Key Types**: `Parser`, `Declaration`, `Class`, `Enum`, `Method`, `Field`, `Statement`, `Expression`, `TypeRef`, `Parameter`
- **Functionality**:
  - Recursive descent parser with operator precedence
  - Parses classes (with inheritance, modded, proto modifiers)
  - Parses enums (with extends)
  - Methods with parameters, return types, modifiers (static, private, protected, etc.)
  - Full expression parsing (binary, unary, call, member access, array access, new, cast, ternary)
  - All statement types (if, switch, for, foreach, while, return, break, continue, delete)
  - Vanilla syntax tolerance: statements/declarations before the first `case` in a `switch`
    (`Statement::Switch.pre_case_statements`) and extra `;` before `)` in `for (...; ...;;)`
  - Variable declarations with type inference (`auto`)
  - Template types (array<T>, map<K,V>), including nested generics (`map<string, ref array<int>>`)
  - C-style array suffixes (`float arr[4]`, `out vector mat[3]`, `const string X[1]`) wrap the
    declared type in `TypeRef::Array(inner, size)` (`consume_array_brackets`), so semantic
    checks can distinguish arrays from scalar `vector`/`float`.
  - `[attr]` registration attributes, `(ClassName)expr`/`(Type){...}` casts, `.!` negated
    member access, compound assignment (`^=`), and the `default` soft keyword.
  - Tolerates incomplete code while the editor awaits completion: an incomplete member access
    (`obj.` with no member yet) yields an empty member name, and an expression statement may
    omit the trailing `;` before `}`/EOF.
  - AST nodes keep exact token spans for rename: `name_span` on declarations/parameters/enum
    variants, `type_span` on declarations/parameters/statements/`new`/`cast`, `member_span` on
    `MemberAccess`, `name_spans` on local `VariableDeclaration`, `extends_span` on class/enum,
    plus `key_name_span`/`value_name_span` on `foreach`.
  - Index stores declaration name spans and local definitions (`LocalDef`) so rename edits
    exact identifier tokens even when a type and a field share a name (`Foo Foo;`).

### 3. Semantic Analyzer (`src/semantic.rs`)
- **Purpose**: Builds symbol tables and performs semantic analysis
- **Key Types**: `SemanticAnalyzer`, `SymbolTable`, `Symbol`, `SymbolKind`, `GlobalEnvironment`
- **Functionality**:
  - Two-pass analysis (declaration registration, then body analysis)
  - Symbol resolution across scopes
  - Type checking and inference
  - Undefined variable/function detection
  - Duplicate declaration detection
  - Scope management (global, class, method, block)
  - Class hierarchy tracking
  - Cross-file resolution via `GlobalEnvironment` (globals, class hierarchy, inherited members)
  - Member existence validation for known static types (fields/methods, inheritance,
    `modded class`, implicit `Class` root); unknown/dynamic types are skipped
  - Conservative type checking for initializers/assignments, call arguments and `return`
    (`Incompatible parameter`, `Incompatible type`, `Incompatible return type`); `void` native
    parameters act as a wildcard; unknown/unindexed types, non-instantiated template parameters
    and overloaded callables are skipped
  - Operator/type/context rules calibrated against DayZServer 1.30 (matrix:
    `docs/research/operator-matrix-2026-12-22/README.md`, mini-calibration K1–K3:
    `w5-contexts-summary.md`):
    - operand validation (`binary_operand_info` / `binary_operand_error_message` in
      `analyze_expression`): `%` only `int`/`bool`; `& | ^ << >>` only `int`/`bool`; comparisons
      only `{int,float,bool}` / vector-vector / string-string; `+ - * /` per matrix (`bool` as
      numeric, `vector ± vector`, `vector * vector`, `vector * float`, `vector * intLiteral`
      — an int **variable** with `vector *` is an error — `string + X`; `&&`/`||` any types);
    - context rules (`expression_context_outcome` + `context_allows_generic` at all 5 context
      sites: field/local initializer, `=`, `return`, call argument): `%` float context,
      numeric/bool arithmetic `IFBV`, `string+X` `VS`, `vector ± vector` `IBV` (`VectorLiteral`
      operand only `V`), `vector * vector` `IFBV`, `vector * float/intLiteral` `IBV`, bitwise
      `IBV` (`float` → `Unknown operator`), bool-result expressions (`comparisons`, `&&/||`,
      `!`) `IFB` (`vector`/`string` → `Can't condition to non numeric type`), scalar vector
      component `v[i]` only `float` context, `~` illegal in `float`/`vector`/`string` contexts
      (any primitive operand, `int`/`bool` contexts OK), `-string` → `Bad type`; unknown /
      non-primitive types stay silent; specific operand errors suppress duplicate context errors;
    - compound assignments (`compound_assignment_error`, only simple `Identifier`/`MemberAccess`
      lvalues; `array`/`map` index LHS skipped, scalar vector index handled by W2 checks):
      `float` LHS with `&= |= ^= <<= >>=` and `vector`/`string` LHS with `*= /= &= |= ^= <<= >>=`
      → `Engine Internal compiler error ... enf_scriptcompiler.cpp:11363`; bad RHS →
      `Incompatible type in compound assignment`; `vector +=/-= vector`, `string += string` OK;
      `int`/`bool` LHS bitwise-compound accepts float/bool RHS;
    - scalar vector components (`expr_type_ref(Index)` for scalar `vector` → `float`; `TypeRef::Array`
      and `array`/`set`/`map` templates are matched first; `rule_type_name` maps `TypeRef::Array`
      to `"array"` so `vector arr[4]` is not a scalar vector): compound/`++`/`--` on `v[i]` →
      `not supported with array accessor []` / `not supported on temporary values`, constant
      index `< 0`/`>= 3` → `Subscript out of range`, dynamic index left silent;
    - `%=` and unary `+` are parser errors (not in lexer/parser); message texts live in helper
      functions (`percent_*_msg`, `bitwise_*_msg`, `compound_*_msg`, etc.);
    - unit-test helper `analyze_errors` asserts `parser.get_errors().is_empty()` (no vacuous
      syntax-error tests).
  - `out`/`inout` arguments must be assignable lvalues (`Identifier`/`MemberAccess`/`Index`,
    plus `this`/`null` accepted by Enforce); `out`/`inout` compatibility uses the same
    direction as regular arguments (`out Class to` accepts any class-derived lvalue, so
    `Class.CastTo(var, obj)` is valid); `out`/`inout` into an `auto` variable infers its type
  - Type inference: `auto` locals/fields from initializers; container generic inference
    `T`/`TKey`/`TValue` for `array<T>`/`set<T>`/`map<K,V>` index/`.Get()`; user-defined generic
    class substitution (`class Box<Class T>` — fields, methods, returns, parameters including
    `out`, nested containers, static generic calls `Box<Player>.Load(...)`, cross-file via
    `GlobalEnvironment.class_template_params`); typedef alias resolution in compatibility
    (`type_aliases` from the document + `GlobalEnvironment`)
  - Cross-file layout checks: `CreateWidgets(path)` against indexed layouts and
    `FindAnyWidget("Name")` against widgets of the bound layout; bindings follow
    declarations/assignments, `Cast`/`CastTo`, `FindAnyWidget` chains, string constants and
    string-returning helpers; unresolved templates/bindings are skipped
  - Redundant up-cast warning: `Target.Cast(expr)` when `expr_type_ref(expr)` is known and
    equals/is a subclass of `Target` (`No need to use 'Cast' for up-casting ...`); down-casts and
    unknown types stay silent (warning, not error)
  - Unknown type validation (`check_type_ref`): all `TypeRef` positions (fields, params/returns,
    locals, `foreach`, `typedef`, `extends`, `New`/`Cast`/generic args) are checked against
    `is_known_type` + template params (`Class.template_params` stored in `SemanticAnalyzer`) +
    builtins; `Unknown type 'X' at line N (did you mean 'Y'?)` (case-insensitive/exact edit
    distance); severity via `UnknownTypeSeverity` (`warning` default, `error`, `off`), gated on
    configured dependency roots (`set_check_unknown_types`)
  - `Expression::Super` resolution uses `current_class_super_target_is_self` (saved/restored
    in `analyze_class`, true for `modded class X` without explicit `extends`) instead of
    `symbol_table.lookup(current)`: a constructor named like the class lives in the class
    scope and would shadow the class symbol, misclassifying `modded` and resolving `super`
    to the parent (`ManBase`) instead of the origin class. Use the same rule as
    `index.rs::resolve_object_type("super")` (modded without `extends` → origin X; modded
    with explicit `extends` / normal class → parent).
  - non-moddable engine classes (`src/non_moddable.rs`, 274 calibrated names; LSP merges
    `DEFAULT_NON_MODDABLE_CLASSES` + `nonModdableClasses` and passes them to `Parser`):
    `Parser::parse_class` pushes a recoverable critical error
    `Engine class 'X' cannot be modded at line N` (AST still built; published as
    `DiagnosticSeverity::ERROR`); not lint;
  - `modded class` module mismatch (`modded_class_diagnostics` in `lsp.rs`):
    script module inferred from path segment (`1_Core`/`2_GameLib`/`3_Game`/`4_World`/`5_Mission`)
    and compared with non-modded class declaration module → ERROR `modded class 'X' is declared in module ...`
    (module mismatch causes compiler `Unknown type 'X'`)
  - Duplicate declaration diagnostics (method-scoped, including `foreach` variables)

### 4. Workspace (`src/workspace.rs`)
Discovers every `config.cpp` under the project root, parses `dir`/`files[]`/`defines[]`, and
builds:
- `prefix_map`: `files[]` prefix (`my_mod`) → directory of the declaring `config.cpp`
  (updated to the resolved parent for nested layouts).
- `compiled_dirs` resolution: each root `files[]` entry is tried as an existing directory
  relative to `config_dir.parent()` (standard `src/mods/<Mod>/config.cpp` with
  `"<Mod>/.../4_World"`), then `config_dir`, then `root`, falling back to the legacy
  `prefix_map[prefix] + "/" + sub` mapping for synthetic layouts.
- `compiled_dirs`: absolute paths that actually enter compilation.
- `dependency_roots`: extra roots (e.g. the vanilla engine scripts) indexed "lightly".
- `dependency_defines`: union of `defines[]` from dependency-root `config.cpp` files (including
  nested `*/Scripts/config.cpp`); merged into every file by `defines_for`.
- `module_dependencies`: config path → config paths of its `requiredAddons[]` (mapped via
  `ModuleConfig.addon_names` / config directory name).
- Visibility scope API (M1): `ModuleScope { modules, all_dependency_roots }`;
  `module_closure(M)` (transitive `requiredAddons`),
  `reverse_dependent_modules(M)` (modules whose closure contains `M`),
  `input_scope_for_path(path)` (module of nearest `config.cpp` + closure + dep roots;
  fallback `global_scope()` for files outside config), `reverse_scope_for_module(M)`
  (dependents + dep roots), `reverse_scope_for_dependency_root()` (all project modules +
  dep roots), `symbol_query_scope_for_module(M)` (closure ∪ dependent modules, used for
  references/implementation/call hierarchy/rename), `global_scope()` (all modules + dep
  roots; no-file symbol search), `scope_contains_path/uri/module`, `is_dependency_path`,
  `module_display_name` (mod dir name under `mods/<Mod>` / dep-relative config dir /
  addon name) and `module_matches_name` (case-insensitive aliases for `--module`).
- `defines_for(path)`: walk up to the nearest `config.cpp` (including configs found under
  `dependencyRoots`), return its `defines[]` merged with `default_defines` and preload
  `#define`s (`*_Defines.c` / `*Preload*` files).
- `style_names` / `style_locations`: collects `<Style Name="...">` from `.styles` files
  (workspace, dependency roots and vanilla sibling `gui/looknfeel`), with source locations
  for layout goto-definition.
- `layout_index` (`Arc<LayoutIndex>`): `.layout` files from workspace/dependency roots
  (including sibling `gui`) parsed for widget names/positions and `layout "..."` templates;
  `prefix_aliases` maps `config.cpp` `files[]` prefixes to filesystem directories so runtime
  paths like `dm_pcot/GUI/...` resolve to `pcot/GUI/...`; template widget sets are unioned
  recursively.
- `is_compiled(path)`: is the file under a compiled directory?
- `build_with_overrides(..., overrides)`: same as `build`, but uses in-memory texts for open
  `config.cpp` files (unsaved editor edits) during a hot rebuild.

Handles **two config.cpp styles**: prefix (`my_mod/3_Game`) and full-path
(`SomeMod/Core/Scripts/3_Game`).

### 5. Symbol Index (`src/index.rs`)
`name → Vec<IndexedSymbol{uri, symbol, profiles}>` (definitions with client/server profile
masks `PROFILE_CLIENT`/`PROFILE_SERVER`/`PROFILE_BOTH`) + per-profile/global `class_parents`,
generic `class_template_params` and typedef `type_aliases`. Per-file `local_types` are keyed
by `"{method_line}:{name}"`; dotted field chains resolve through field types. Dependency
cache format **v7** (stores profile masks for symbols/usages/class-parent ops/class decls/
templates/aliases).

Built by walking
compiled dirs + dependency roots, parsing each `.c`, and extracting **signatures straight from
the AST** (no `SemanticAnalyzer` pass) — fast and error-tolerant on engine code. It also collects
identifier *usages* (`by_usage`) and, in a second pass after the whole index is built, resolves
each usage to a scope-aware identity (`g:`/`m:`/`l:`) into `by_identity` (powers find-references).
`environment()` derives a `GlobalEnvironment` used to resolve cross-file identifiers (including
member/return types and parameter lists for type checking). `build_lenient_with_options(&[Workspace], index_dependency_usages, cache_enabled)`
builds an index union over the client and server define profiles: each file is parsed once per
distinct defines set, so navigation sees symbols from both `#ifdef SERVER` branches while every
parse remains syntactically valid. `find_declaring_class`/member identity also fall back to the
implicit `Class` root (in `ctx.class_members["Class"]`) when no explicit ancestor declares the
member, so `Cast`/`CastTo`/`ToString` resolve to `m:Class:<member>`; references include the
`m:Class:<member>` declaration from dependency roots (`enscript.c`), rename keeps its strict
same-module filter. Files whose preprocessor directives do not mention defines
from the client/server symmetric difference are parsed once (conservative text scan); per-file
parse/collect runs in parallel (scoped threads) and is deduplicated before a deterministic
sorted merge. `Workspace::derive_with_default_defines` reuses the discovered configs/styles for
the second profile (only preload defines are re-collected). Usages (`by_usage`) are collected
for project files always, for dependency roots only when `indexDependencyUsages=true` (default
false; find-references then lists project usages only). Open files are reindexed with
`index_text_multi_profiles` across **both** profile define sets with per-set masks
(`defines_sets_with_profiles_*`); `index_text_with_options` preserves the owning module key
and marks single-set parses `PROFILE_BOTH`. References/rename/call hierarchy resolve
occurrences in the query scope+profile via `*_in_scope_with_view` (`identity_occurrences_in_scope_with_view`,
`usages_for_identity_in_scope_with_view`, `call_hierarchy_family_identities_with_view`): scan
`by_usage[name]` + reusable `ScopeView::resolve_usage_identity`; global `by_identity`,
`resolve_identities`/`ensure_identities` are legacy/test-only and not called from build/LSP. `file_env_signatures` includes profile masks so visibility changes invalidate the
env cache. Scope/profile API: `uri_visible_in_scope`, `symbol_visible`,
`usage_visible`, `lookup_in_scope`, `class_parent_in_scope`,
`class_decl_parents_in_scope`, `class_decl_is_modded_in_profile`, `ScopeView`
(lookup/class_exists/class_parent/ancestry_chain/find_member_in_hierarchy/derived_classes/
scoped `resolve_usage_identity`), layered env: `environment_base(profile)` (shared dependency-root base per profile, cached
`Arc`) + `environment_overlay_for_scope(preferred, scope, profile, base)` built only from
`project_occurrences_by_name` (non-dependency occurrences visible in scope+profile) with
`base: Option<Arc<GlobalEnvironment>>`, `masked_classes`/`excluded_all_members`; semantic uses
accessor methods (`contains_global/type`, `class_parent`, `class_has_member`/`has_member`,
`member_type/params`, `template_params_of`, `type_alias_of`, global function/ambiguous helpers,
`collect_type_candidates`) while the pub maps remain the overlay layer (synthetic/test envs
without `base` behave as before); `environment_for_scope` combines base+overlay; masked project-over-dep classes still surface
allowed dependency `modded class` contributions (mirrors full env); base resolves dep-vs-dep
duplicate plain classes deterministically by URI (documented rule; dependency duplicates across
active profiles do not occur in current repos);
`identity_occurrences_in_scope`, `usages_for_identity_in_scope`,
`declaration_for_identity_in_scope`, call-hierarchy `*_in_scope`, and class hierarchy
resolver: `resolve_class_name_in_scope`, `class_chain_in_scope`,
`class_member_hierarchy_hits` (`origin|parent` × `inherit|modded`, `Class` standalone,
no descendants), `class_member_hierarchy_hits_by_name`, `class_declaring_modules`.
`resolve_object_type("super")`: inside a `modded class X` declared in the same file, `super`
resolves to the origin class `X` (or to the explicit `extends` parent if the modded declaration
has one); otherwise it resolves to `class_parents[X]`, as before. Declaration name spans
(`symbol_name_spans` / `name_span_for_symbol`) are stored for project files (rename); workspace
symbols use them for name positions with a full-span fallback for dependency roots.

Call hierarchy helpers: `usages_for_identity` (matches `by_identity` occurrences back to
`by_usage` metadata), `declaration_for_identity` / `declaration_for_identity_with_preference`
(Method/Function only; `prefer_plain` ranks base/plain declarations above modded overrides for
`super` calls), `call_hierarchy_family_identities` (base + override classes declaring the same
method; used only for call hierarchy, references/rename keep lexical identities),
`callable_declaration_at_line`, `incoming_calls_for` (override-family usages grouped by caller
declaration with `from_ranges` spans; caller lookups grouped per `(uri, line)`),
`outgoing_calls_for` (usages inside a caller method resolved to callee declarations; uses the
in-memory `usage_names_by_method` map, `super.Method` → base/plain declaration). Known
limitation: usages whose receiver has no resolved `object_name` (chained calls like
`GetGame().GetWorkspace().CreateWidgets(...)`, casts on literals) are not in the index
usages/call hierarchy.

`remove_file`/`apply_file_data` keep in-memory per-name declaration maps
(`class_ops_by_name`, `template_params_by_name`, `type_aliases_by_name` with URI reverse
indexes) built from `FileIndexData.class_parent_ops`/`class_template_params`/`type_aliases`
(no cache format change): removing or reindexing one file recomputes effective
`class_parents`/`class_template_params`/`type_aliases` from the remaining declarations in
deterministic URI order (`recompute_class_parent`: `modded` without `extends` only inserts
`None` if absent; plain classes and explicit `extends` overwrite; aliases insert if absent).
This prevents a reindexed `modded class X` from erasing `class X : Parent` declared in
another file (startup pending-edit path). `apply_file_data` replaces the same URI's
contributions idempotently.

### 5.1 Persistent dependency cache (`src/cache.rs`)
Only dependency roots are cached (`vec<FileIndexData>` — definitions/class parents/params,
class template params, typedef aliases; no AST `Parameter.default_value`, signature is already
preformatted; rename-only declaration name spans/local defs are skipped for dependencies
because rename refuses them). On a cache miss `DependencySnapshotBuilder` serializes each
dependency file while it is merged into the index (no cloned `Vec<FileIndexData>` kept for the
save). Fingerprint (FNV-1a 64)
covers format version, `indexDependencyUsages`, workspace root/dependency roots, both profiles'
`defaultDefines`/`preloadDefines`, all parsed `config.cpp` fields and `(path, size, mtime_ns)`
of every dependency file. Content-addressed file
`$XDG_CACHE_HOME/enforce-script-lsp/<workspace-hash>/dep-<fingerprint>.bin`; binary format
(MAGIC, format version, FNV checksum over body); atomic `.tmp-<pid>-<ts>` → rename; evicts old
snapshots beyond 5 per workspace; corrupt/version mismatch/fingerprint mismatch/IO error logs
`cache.miss` reason and silently falls back to a full dependency rebuild. Project files are
always parsed fresh. Deterministic edit-during-load order in `initialized`: build/load index →
drain pending dirty edits → install index → reanalyze open documents.

**Environment cache** (`Backend::env_cache` / `cached_global_environment`): `GlobalEnvironment`
is immutable, cached as `Arc` per index generation; key is normalized (`None` unless the index
has duplicate plain classes and the module owns one; only then module key), LRU limit 2,
synchronous single-flight under the cache mutex (lock order env_cache → symbol_index read;
index mutations only bump `index_generation` after releasing the write lock). The cache is
cleared before a workspace rebuild and when the last open document closes; invalidation also
via `index_generation`, bumped on new index/workspace rebuild or when `file_env_signature`
changes (declaration/class-parent/module changes); body-only edits keep the cache.
`SemanticAnalyzer` holds `Arc<GlobalEnvironment>` (`set_global_environment_shared`).
**Memory trimming** (`perf_log::trim_memory`): on glibc targets calls `malloc_trim(0)` and logs
`memory.trim` (before/after RSS) after startup index build, workspace rebuilds (before/after),
env-changed reindex and when the last document closes — freed arenas are returned to the OS
instead of keeping RSS high.

**Performance logging** (`src/perf_log.rs`): enabled from `lsp::start_server()` only. Writes
JSONL per run to `/var/logs/enforce-script-lsp/` (env `ENFORCE_LSP_LOG_DIR` overrides; fallback
`/tmp/enforce-script-lsp/logs/`): workspace build/derive, index parse stats (files, attempts,
duplicate/skipped parses, directive-scan skips, wall/sum ms, slowest 5 files), identity
resolution, per-document analysis (`env_ms`/`env_cache_hit`/`semantic_ms`/`lint_ms`/…),
`env.build`/`env.hit`/`env.cache_clear`/`env.invalidate`, `dep_close_reindex`, debounced re-index,
profile switch, `config.cpp` rebuild, `cache.lookup`/`hit`/`miss`(reason)/`save`/`evict`/`disabled`
(with `format_version`/fingerprint), `did.open`/`did.change`, `generation.bump` (`kind`/`reason`/
`old_generation`/`new_generation` for workspace/index), `request` (latency + state snapshot:
`index_ready`, `index_generation`, `workspace_generation`, `doc_open`/`doc_bytes`/
`doc_generation`/`doc_program_ok`/`doc_symbol_table_ok`; hover adds `line`/`character`/`result`/
`branch`/`reason`/`symbol`/`resolved_type` and `line_text` on miss), `doc.analyze` (adds
`doc_generation`, `program_ok`, `defines_count`/`defines_hash`, index/workspace generations),
`startup.ready` (index/workspace generations, env_builds/env_hits/pending_edits/rss_mb),
`process.start` (exe path/size/mtime). `lsp_query --verbose` logs binary sha256/mtime, server pid,
log dir, open-file bytes/sha256, index-ready time, raw request/response. Unit tests do not
initialize the logger, so they write nothing. `tools/perf_report.py` aggregates the JSONL files.

### 6. Lint (`src/lint.rs`)
Enforce-specific checks with thresholds in `LintConfig` (tuned to Enforce engine limits): long
`+` chain (>15), long `||`/`&&` chain (>8), a `&&`/`||` nested inside a string `+` expression
(a native engine crash — a nesting trigger, distinct from chain length), ternary (forbidden),
line break after `.` (forbidden), `||`/`&&` on a line boundary (`line-break-around-logical-operator`,
error: Enforce terminates the expression at a newline, even inside parentheses; multiline calls
breaking after `(`/`,` are allowed), field/variable shadowing a built-in class name, and
`ToLower()`/`ToUpper()` used as an operand of `+` (warning: they mutate the string and return
`int`), and array-remove order (`array-swap-remove-order`, warning): `recv.Remove(0)` is a
swap-remove that loses order (suggest `RemoveOrdered(0)`), and `recv.Remove(...)` inside
`foreach` over `recv` or a `for` loop whose condition references `recv.Count()`/`recv.Size()`
is reported as removal while iterating (iteration message only — no duplicate head warning).
Receivers are identifiers/member chains with `this.` normalized (normalization can collide
when a local shadows the field); non-chain receivers (`GetQueue()`) and `super.arr` are
skipped. Limitations: `for` only tracks `Count()`/`Size()` calls in the loop condition (a
cached `n = arr.Count()` is not detected); `while` loops are not tracked (only `Remove(0)`
head warning). Lint findings expose a stable rule id in `Diagnostic.code` (e.g.
`array-swap-remove-order`); the same exact id is used by inline suppression. Inline
suppression: after `lint:allow` a rule list (space/`,`/`;` separated, parsing stops on any
other char) must contain the exact id `array-swap-remove-order`; it suppresses only this rule
on the comment's ending line or the line directly below it (`//` comment line; for block
comments the closing line and the following line).
Missing-member diagnostics include a derived-class hint when the member exists on a subclass
(e.g. `Object.IsSetForDeletion()` → `EntityAI`). Duplicate
variable declarations are reported by the semantic analyzer (Enforce has no block scope, and
`foreach` loop variables are method-scoped). Each lint finding is a
`LintIssue { message, line, is_error, rule }` (stable `rule` id).

Note: **bitwise operators (`&` `|` `~` `<<` `>>`) ARE supported in Enforce** — there is no
bitwise lint.

### 6.1 Layout parser/validator (`src/layout.rs`)
- **Purpose**: standalone parser + diagnostics for DayZ `.layout` GUI files (not Enforce code).
- **Format**: one root widget, `WidgetClass [Name] { attributes; { children }; ScriptParamsClass {...} }`,
  attributes one per line, `//` comments tolerated, quoted values/names, optional `Name "..."` attr.
- **Checks**: braces/quotes balance, single root, known `*WidgetClass` (missing `Class` hint),
  numeric/color/boolean/enum attribute shapes, negative `size`, unquoted multi-word attributes,
  unknown attributes/duplicate widget names, `Margin`/`Padding` arity, exact-text dependency,
  `style` names against `.styles` files (`Workspace.style_names`), `scriptclass` class existence
  in the symbol index, `ScriptParamsClass` keys against the class's `reference` fields and
  `layout "..."` template existence against `Workspace.layout_index` (provided via
  `LayoutContext` closures from `lsp.rs`).
- **Summary/index**: `extract_layout_summary` yields widget names/positions and template refs;
  `LayoutIndex` resolves layout references by case-insensitive suffix and `config.cpp` prefix
  aliases, unions widgets through templates (unresolved templates make absence unknown), and
  exposes widget locations/names. Used by semantic `CreateWidgets`/`FindAnyWidget` checks;
  resolved literal references (`WidgetReference`) are stored in `DocumentData` for LSP goto.
- **Integration**: `lsp.rs` routes `.layout` URIs to `layout::validate_layout` and publishes
  diagnostics; completion offers styles/`scriptclass` classes; go-to-definition resolves
  `scriptclass` → class, `style` → declaration in `.styles`, `layout` → template file.
  `didOpen`/`didChange` skip Enforce re-indexing for layouts; `.styles` changes trigger a
  workspace rebuild. VS Code associates `.layout` with `enforcescript`; `lsp_query.py` works
  with `.layout` files directly.

### 7. LSP Server (`src/lsp.rs`)
- **Purpose**: Implements Language Server Protocol for editor integration
- **Key Types**: `Backend`, `DocumentData`
- **Functionality**:
  - Document synchronization (open, change, close)
  - Real-time diagnostics with accurate position tracking
  - Completions for keywords and symbols
  - Hover information showing symbol types and definitions
  - Go-to-definition navigation (cross-file via the index)
  - Find-references, scope-aware and cross-file (global / class member / local identity)
  - Hover shows method/function signatures (parameters, `out`/`inout`/`ref`, defaults)
  - Hover appends the doc comment directly above the declaration (`/* ... */` block or
    consecutive `//` lines; attribute/`#...` lines skipped, blank line breaks) after a `---`
    separator, capped at 20 lines / 2 KB; declaration source is read lazily for index/dependency
    symbols (comments are not part of the index/cache); if an override has no own comment,
    the nearest ancestor member's comment is shown with `_(from Class)_`
  - Call-chain type resolution through function/method return types (`GetGame().GetPlayers(...)`)
  - Signature help for functions/methods
  - Document symbols (hierarchical outline)
  - Folding ranges for classes
  - Define profiles (`client`/`server`) with `workspace/executeCommand`
    `enforceScriptLsp.setDefinesProfile` switching active diagnostics in a running session
  - Debounced workspace/index rebuild on `config.cpp` changes (`didChange`/watched files)
  - `workspaceFolders` fallback when `rootUri` is absent
  - Inlay hints: parameter names/modifiers at call sites and inferred types for `auto`
  - Code actions: Quick Fix to insert a missing `;` for `Missing ';'` parser warnings
  - Layout attribute completion (`style`, `scriptclass`) and go-to-definition (`style`,
    `scriptclass`, `layout`); `.c` widget-reference go-to-definition from semantic
    `WidgetReference`s (`CreateWidgets("path")` → layout, `FindAnyWidget("Name")` → widget)
  - Generic member type substitution in hover/inlay/type resolution

## Data flow

```
initialize(rootUri | workspaceFolders, dependencyRoots, defaultDefines, serverDefines, clientDefines, activeProfile, lint*)
  └─ Workspace::build_with_overrides(...)   → configs (project + deps), preload defines, compiled_dirs
initialized
  └─ build_workspace_and_index(launch) → SymbolIndex::build_lenient([client ws, server ws])
     (union of #ifdef branches for navigation; active profile used for diagnostics)
did_open/did_change(file)
  ├─ .layout → layout::validate_layout (styles/classes/layout_index from Workspace) → publishDiagnostics
  └─ .c → lex (with active profile + module/preload defines) → parse → semantic (env + layout index) → lint → publishDiagnostics
     └─ if `alternate_profile_needed(text, active, alt)` (preprocessor directives + mention of a
        define in active Δ alt) and another profile set exists: also parse/analyze that set into
        DocumentData.alternate (navigation only; diagnostics discarded)
config.cpp changed
  └─ debounced rebuild workspace+index → re-analyze open documents
executeCommand(enforceScriptLsp.setDefinesProfile)
  └─ rebuild active workspace (cheap) → re-analyze open docs (index stays lenient union)
```

## LSP Features

### Core Features (Implemented)
- **Diagnostics** - Real-time error and warning detection with accurate line/column positions
- **Completion** - IntelliSense for classes, methods, variables, and Enforce Script keywords;
  `obj.`/`this.`/`super.` resolves the type and offers its members (fields/methods, incl.
  inherited); resolves template element types (`arr[i].`, `map[k].`) and literal/primitive
  static members (`vector.Zero`)
- **Hover Information** - Display symbol types, kinds, and definitions with Markdown formatting;
  appends the declaration's doc comment (contiguous `/* ... */` or consecutive `//` lines directly
  above; attributes/preprocessor skipped; blank line breaks; capped 20 lines / 2 KB; `---`
  separator; lazily read from source for index/dependency symbols; falls back to the nearest
  ancestor member's comment with `_(from Class)_` when an override has none)
- **Go to Definition** - Navigate to symbol definitions using symbol table lookups (cross-file)
- **Find References** - Find all usages of a symbol, scope-aware and cross-file (resolves a
  global / class-member / local identity; member access resolves through the object's type).
  `super.Member` in a `modded class` resolves to the origin class member; references include
  `modded`-chain declarations across modules while rename keeps the strict same-module filter.
- **Symbol positions** - `textDocument/documentSymbol` returns full declaration `range` and
  `selectionRange` at the name (`name_span`); `workspace/symbol` locations use the indexed
  name span (fallback to the full span for dependency roots), so CLI `file:line:col` output is
  directly usable with hover/references/implementation.
- **Call Hierarchy** - `textDocument/prepareCallHierarchy`, `callHierarchy/incomingCalls`,
  `callHierarchy/outgoingCalls` for methods/functions (`method`/`function` only; dependency
  usages only when `indexDependencyUsages`; override families aggregated; `super.Method` points
  to the base/plain declaration; `modded` declarations share an identity); items carry `range`
  (full declaration), `selection_range` (name span) and `data` `{identity, line}`; CLI commands
  `incoming-calls`/`outgoing-calls`.
- **Go to Implementation** - Overrides/implementations in derived classes for methods
  (and derived classes for a class); uses `class_parents`, excludes the declaration under cursor
- **Go to Type Definition** - Class/enum definition of a variable/field/parameter/member
  expression type (`array<Foo>` → `Foo`; skips primitives)
- **Workspace Symbols** - `workspace/symbol` search over `by_name` (substring/prefix/exact
  ranking with project-first tie-break, active profile, global scope = all project modules +
  dependency roots, capped at 200 after filtering/ranking); `Class.Method` query performs
  hierarchy-aware member lookup (`origin|parent × inherit|modded`, class + ancestors incl.
  implicit `Class`, no descendants; per-module scope for duplicate class names). Custom
  `workspace/executeCommand` `enforceScriptLsp.workspaceSymbols` accepts
  `{query, scope: all|root|deps, class, container, module, exact, kind, limit (max 1000)}`
  and returns `{symbols: [SymbolInformation + origin/module/relation/declaration], hint}`;
  standard `workspace/symbol` returns plain `SymbolInformation[]` (no extra fields/hint).
  `--container` is exact `containerName` (no hierarchy); `class`+`container` together is an
  error; validation errors are JSON-RPC `invalid_params`.
- **Rename** (`prepareRename` + `rename`) - Scope-aware edits from `by_identity` +
  exact declaration name spans; uses parser `name_span`/`member_span`/`type_span`, expands
  method overrides in derived classes, edits across the declaration module's closure +
  dependent modules (base `OneShotDevaliada` ↔ dependent `tR_Custom`; unrelated sibling
  modules excluded via query scope), refuses keywords/primitives/builtins/dependency-root
  symbols and collisions in the target scope; edits sorted backwards per file. Works on
  the active profile's AST (navigation uses `DocumentData.alternate` via `nav_doc_variants`
  with innermost-declaration rank (`coverage_rank`), rename stays active-only).
- **Input scope**: hover/goto/type-definition/completion/signature-help/inlay-hints resolve
  only declarations visible in the document's `input_scope_for_path` + active profile (or
  alt profile for `DocumentData.alternate`); env cache keyed by `(module, profile)`;
  duplicate plain classes produce ERROR on all visible declarations in the active profile
  using the module's query scope (closure ∪ dependents): project/project both (including one-way
  `A requires B`), project/dependency project only, dependency suppressed; `modded` and
  `#ifdef`-exclusive branches excluded; uncompiled files skipped. Env cache stores base envs
  (once per profile) + overlay LRU `ENV_CACHE_LIMIT=16` keyed `(module, profile)`; open-document
  reanalysis is sorted by module and debounced reindex aborts stale generation.
- **Signature Help** - Basic parameter hints for functions and methods
- **Document Symbols** - Hierarchical outline view of classes, methods, enums, and fields
- **Folding Ranges** - Support for collapsing/expanding classes
- **Layout diagnostics** - Validation of `.layout` GUI files: structure, widget classes,
  attributes, styles, duplicate names, `scriptclass`/`ScriptParamsClass`, template paths;
  completion/goto for `style`/`scriptclass`/`layout` attributes (VS Code associates `.layout`
  with the server)

### Implemented Extras
- **Inlay Hints** - Parameter names/modifiers at call sites and inferred types for `auto`
  locals (`document_inlay_hints`, range-filtered)
- **CLI (`tools/lsp_query.py`)** - headless LSP client: diagnostics/navigation/symbols/rename/
  code actions; `--json` (single JSON object, includes `hint`/`warning`), `--batch-jsonl`
  (JSONL requests in one LSP session, per-request `profile`/`enclosing`/`scope`/`class`/
  `container`/`module`/`exact`/`kind`), `--files`/`--count` aggregation,
  `--enclosing` (`[Class.Method]` context for references/implementation), declaration-signature
  hint + `--follow-declaration`, `references` prints a `resolved:` hover summary; call hierarchy
  commands `incoming-calls`/`outgoing-calls`. `symbols` flags: `--scope {all,root,deps}`,
  `--class` (hierarchy), `--container` (exact container), `--module`, `--exact`,
  `--kind {class,enum,function,method,field,variable,enumvariant}`, `--limit` (0=200,
  max 1000). Any extended flag or dotted `Class.Method` query uses custom command
  `enforceScriptLsp.workspaceSymbols`; bare query uses standard `workspace/symbol`; fallback
  to standard query with client-side filtering emits `warning` when the command is unsupported.
- **Code Actions** - Quick Fix `Add missing ';'` for parser `Missing ';'` warnings
  (`missing_semicolon_edit`; inserts `;` before trailing whitespace/comment)

## Dependencies (`Cargo.toml`)

- **tower-lsp** 0.20 - LSP framework providing JSON-RPC communication
- **tokio** 1.35 (full features) - Async runtime for LSP server
- **dashmap** 5.5 - Concurrent hash map for thread-safe document storage
- **serde** 1.0 + **serde_json** - JSON serialization for LSP protocol
- **regex** 1.10 - Pattern matching support
- **url** 2 - URL encoding of indexed file paths (so they match the client's `Url` form)

## Enforce Script Syntax Reference

- `/ENFORCE-SCRIPT-SYNTAX.md` - Comprehensive reference for Enforce Script syntax and constructs that MUST be followed when implementing features

## Testing

**Location**: Tests are co-located with modules using `#[cfg(test)]` sections and cover
lexer, parser, semantic, index, workspace, cache, layout, lint and LSP helpers.

**Running Tests**: 
```bash
cargo test                # Run all tests
cargo test --release      # Run tests in release mode
cargo test lexer::tests   # Run only lexer tests
```

**Test Requirements**:
- You must write thorough tests for any new features or bug fixes
- Tests should cover various scenarios and edge cases
- Use descriptive test names and include comments explaining test purpose
- Test both success cases and error conditions
- For parser tests, verify AST structure matches expected output
- For semantic tests, verify symbol tables are built correctly and errors are detected

## Building and Running

```bash
# Development build
cargo build

# Release build (optimized)
cargo build --release

# Run the LSP server (connects via stdin/stdout)
cargo run

# Run with logging
RUST_LOG=debug cargo run

# Check code without building
cargo check
```

## Conventions

- **No `eprintln!` in parser/semantic error recovery.** On engine code the parser produces
  thousands of recoverable errors; `eprintln!` floods stderr and **blocks** the pipe, hanging
  indexing. Collect errors into `self.errors`, never print them.
- `Symbol` carries `parent: Option<String>`: `None` = global, `Some(class)` = member. The
  `environment()` split relies on this.
- Config is read from `initializationOptions` in `initialize` (`dependencyRoots`,
  `defaultDefines`, `serverDefines`, `clientDefines`, `activeProfile`, `lintMaxConcat`,
  `lintMaxLogical`, `lenientMemberScope`, `indexDependencyUsages`, `cacheEnabled`,
  `diagnoseDependencyRoots`, `nonModdableClasses`, `unknownTypeSeverity`). `diagnoseDependencyRoots`
  defaults to `false`: dependency-root files are analyzed/indexed for navigation but their
  diagnostics are cleared before publish unless explicitly enabled. `nonModdableClasses` extends
  the calibrated engine-class list (`DEFAULT_NON_MODDABLE_CLASSES` = `src/non_moddable.rs`). `unknownTypeSeverity` is
  `warning`/`error`/`off` (unknown `TypeRef` diagnostics; off when no dependency roots).
- Type checks/member validation are intentionally conservative: skip unknown/unindexed types,
  non-instantiated generic template parameters and overloaded callables to avoid false
  positives. Instantiated generic classes and typedef aliases are substituted/resolved;
  `out`/`inout` into `auto` infers the parameter type.
- The parser is validated against real-world DayZ codebases; new syntax must not regress
  `cargo test` nor re-introduce parse errors on real code.

## Architecture Notes

- **Lexer → Parser → Semantic → LSP**: Pipeline architecture with clear separation of concerns
- **Position Tracking**: All tokens, AST nodes, and symbols track source positions (line, column, offset) for accurate diagnostics and navigation
- **Concurrent Document Storage**: `DashMap` allows thread-safe access to parsed documents
- **Two-Pass Semantic Analysis**: First pass registers all declarations, second pass analyzes bodies (allows forward references)
- **Error Recovery**: Parser includes basic error recovery to continue parsing after errors
- **Span Tracking**: `Span` struct tracks start/end positions for all AST nodes (useful for folding, selection, etc.)

## Code Quality

### Documentation Standards
- All public APIs have comprehensive doc comments with examples
- Module-level documentation explains purpose and structure
- Complex algorithms include inline explanatory comments
- All utility functions are documented

### Maintainability
- Code is organized into focused modules (lexer, parser, semantic, workspace, index, lint, lsp, utils)
- Common utilities extracted into reusable components
- Consistent error handling with custom error types
- Position tracking throughout the pipeline for accurate diagnostics

### Test Quality
- Unit tests cover all major features and edge cases
- Both success and failure scenarios tested

### Best Practices
- Follows Rust idioms and conventions
- Uses type-safe abstractions (Position, Span, Diagnostic)
- Efficient data structures (HashMap, DashMap)
- Proper separation of concerns

## Operational notes

- **After deploying the binary (`cp … .new && mv`), restart the running server process.** `mv`
  swaps the path to a new inode, but an already-running process keeps the old inode in memory.
  `pkill -f 'enforce-script-lsp --stdio'` — the editor relaunches it lazily. Verify with
  `ls -li /proc/<PID>/exe`: a `(deleted)` suffix means stale.

## Notes

You must update the `AGENTS.md` and `README.md` files to reflect any changes made to the implementation or architecture.
