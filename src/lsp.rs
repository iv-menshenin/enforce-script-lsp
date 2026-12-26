use dashmap::DashMap;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};
/// LSP Server implementation for Enforce Script
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer, LspService, Server};

use crate::lexer::Lexer;
use crate::index::{
    has_preprocessor_directives, identity_for_callable, mentions_any_define, same_uri,
    DeclarationKind, IndexedSymbol, IndexedUsage, MemberRelation, ScopeView, SymbolIndex,
    UsageRole, PROFILE_BOTH, PROFILE_CLIENT, PROFILE_SERVER,
};
use crate::lint::{lint, LintConfig, LintIssue};
use crate::perf_log::{event, ms, trim_memory};
use crate::parser::{
    format_parameters, type_ref_base_name, type_ref_display, Class, Declaration, Expression,
    Parameter, Parser, Program, Span, Statement, TypeRef,
};
use crate::semantic::{
    GlobalEnvironment, SemanticAnalyzer, Symbol, SymbolKind, SymbolTable, UnknownTypeSeverity,
    WidgetRefKind, WidgetReference,
};
use crate::workspace::{ModuleScope, Workspace};

/// Options needed to rebuild the workspace when the defines profile or a
/// `config.cpp` changes.
#[derive(Debug, Clone)]
struct LaunchConfig {
    root: PathBuf,
    dependency_roots: Vec<PathBuf>,
    default_defines: Vec<String>,
    server_defines: Vec<String>,
    client_defines: Vec<String>,
    active_profile: String,
    /// Collect identifier usages (find-references) inside dependency roots.
    /// Default false: usages there are ~80-90% of all usages and are only
    /// needed for find-references, not hover/goto/diagnostics.
    index_dependency_usages: bool,
    /// Persistent dependency-index snapshot cache.
    cache_enabled: bool,
}

impl LaunchConfig {
    fn effective_defaults_for(&self, profile: &str) -> Vec<String> {
        let mut defines = self.default_defines.clone();
        if profile == "server" && self.server_defines.is_empty() {
            // A server profile always implies the engine `SERVER` define unless
            // the project supplied its own explicit server define set.
            if !defines.contains(&"SERVER".to_string()) {
                defines.push("SERVER".to_string());
            }
            return defines;
        }
        let extra = if profile == "server" {
            &self.server_defines
        } else {
            &self.client_defines
        };
        for name in extra {
            if !defines.contains(name) {
                defines.push(name.clone());
            }
        }
        defines
    }

    fn effective_defaults(&self) -> Vec<String> {
        self.effective_defaults_for(&self.active_profile)
    }
}

/// Whether dependency-root files should collect identifier usages. Used by
/// `did_close` reindexing so closing an open dependency file keeps usages when
/// `indexDependencyUsages` is enabled (instead of reverting to `false`).
fn dependency_usages_enabled(launch: &Option<LaunchConfig>) -> bool {
    launch
        .as_ref()
        .is_some_and(|config| config.index_dependency_usages)
}

/// Build the workspace/index across the client and server define profiles.
/// Returns the workspace for the active profile plus a union index built from
/// both profiles (so navigation sees symbols from both `#ifdef` branches while
/// each individual parse remains syntactically valid).
fn build_workspace_and_index(
    launch: &LaunchConfig,
    overrides: &HashMap<PathBuf, String>,
    seed: Option<Workspace>,
) -> (Workspace, Vec<Workspace>, SymbolIndex) {
    let total_start = Instant::now();
    let client_defaults = launch.effective_defaults_for("client");
    let server_defaults = launch.effective_defaults_for("server");
    let client_set: HashSet<String> = client_defaults.iter().cloned().collect();
    let server_set: HashSet<String> = server_defaults.iter().cloned().collect();
    let seed = if overrides.is_empty() { seed } else { None };

    let reused_client = seed
        .as_ref()
        .is_some_and(|ws| ws.default_defines == client_set);
    let mut derived_client = false;
    let mut full_workspace_builds = 0usize;
    let t = Instant::now();
    let client_ws = if reused_client {
        seed.clone().expect("checked above")
    } else if let Some(seed) = seed.as_ref() {
        // Seed is the active server-profile workspace; reuse its scanned
        // configs/styles and only recompute preload defines for the client set.
        derived_client = true;
        seed.derive_with_default_defines(client_defaults.clone())
    } else {
        full_workspace_builds += 1;
        Workspace::build_with_overrides(
            &launch.root,
            launch.dependency_roots.clone(),
            client_defaults.clone(),
            overrides,
        )
    };
    let client_ws_ms = ms(t);
    let mut workspaces = vec![client_ws];

    let mut reused_server = false;
    let mut derived_server = false;
    let mut server_ws_ms = 0.0;
    if server_set != client_set {
        reused_server = seed
            .as_ref()
            .is_some_and(|ws| ws.default_defines == server_set);
        let t = Instant::now();
        if reused_server {
            workspaces.push(seed.clone().expect("checked above"));
        } else {
            // Derive from the client workspace instead of re-discovering all
            // config.cpp files/preloads/styles from disk.
            derived_server = true;
            let client_ws = &workspaces[0];
            let server_ws = client_ws.derive_with_default_defines(server_defaults.clone());
            workspaces.push(server_ws);
        }
        server_ws_ms = ms(t);
    }

    let active_set: HashSet<String> = if launch.active_profile == "server" {
        server_set
    } else {
        client_set
    };
    let active_workspace = workspaces
        .iter()
        .find(|ws| ws.default_defines == active_set)
        .cloned()
        .unwrap_or_else(|| {
            Workspace::build_with_overrides(
                &launch.root,
                launch.dependency_roots.clone(),
                active_set.into_iter().collect(),
                overrides,
            )
        });
    event(
        "idx.workspaces",
        serde_json::json!({
            "client_ws_ms": client_ws_ms,
            "server_ws_ms": server_ws_ms,
            "reused_client": reused_client,
            "reused_server": reused_server,
            "derived_client": derived_client,
            "derived_server": derived_server,
            "full_workspace_builds": full_workspace_builds,
            "workspace_count": workspaces.len(),
            "profiles_differ": server_defaults != client_defaults,
            "total_ms": ms(total_start),
        }),
    );
    let index = SymbolIndex::build_lenient_with_options(
        &workspaces,
        launch.index_dependency_usages,
        launch.cache_enabled,
    );
    (active_workspace, workspaces, index)
}

const PROFILE_COMMAND: &str = "enforceScriptLsp.setDefinesProfile";
const WORKSPACE_SYMBOLS_COMMAND: &str = "enforceScriptLsp.workspaceSymbols";

/// RAII timer for interactive LSP requests (`request` event on drop).
/// Carries a snapshot of document/index state and optional trace fields
/// (result/reason/position) so misses can be diagnosed from JSONL logs.
struct RequestLogGuard {
    method: &'static str,
    uri: String,
    start: Instant,
    fields: serde_json::Map<String, serde_json::Value>,
}

impl RequestLogGuard {
    fn new(method: &'static str, uri: String) -> Self {
        RequestLogGuard {
            method,
            uri,
            start: Instant::now(),
            fields: serde_json::Map::new(),
        }
    }

    fn insert(&mut self, key: &str, value: serde_json::Value) {
        self.fields.insert(key.to_string(), value);
    }
}

impl Drop for RequestLogGuard {
    fn drop(&mut self) {
        let mut map = serde_json::Map::new();
        map.insert("method".to_string(), serde_json::Value::String(self.method.to_string()));
        map.insert("uri".to_string(), serde_json::Value::String(self.uri.clone()));
        map.insert("ms".to_string(), serde_json::json!(ms(self.start)));
        for (key, value) in std::mem::take(&mut self.fields) {
            map.insert(key, value);
        }
        event("request", serde_json::Value::Object(map));
    }
}

/// Increment a generation counter and log an explicit old→new transition with
/// a reason (used to correlate cache/index invalidation with requests).
fn bump_generation(
    counter: &Arc<AtomicU64>,
    kind: &str,
    reason: &str,
    extra: serde_json::Value,
) -> u64 {
    let old = counter.fetch_add(1, Ordering::SeqCst);
    let new = old + 1;
    let mut map = serde_json::Map::new();
    map.insert("kind".to_string(), serde_json::json!(kind));
    map.insert("old_generation".to_string(), serde_json::json!(old));
    map.insert("new_generation".to_string(), serde_json::json!(new));
    map.insert("reason".to_string(), serde_json::json!(reason));
    if let serde_json::Value::Object(extra) = extra {
        for (k, v) in extra {
            map.insert(k, v);
        }
    }
    event("generation.bump", serde_json::Value::Object(map));
    new
}

/// Stable short fingerprint of the active defines set (sorted FNV-1a) for logs.
fn defines_fingerprint(defines: &HashSet<String>) -> String {
    let mut items: Vec<&str> = defines.iter().map(String::as_str).collect();
    items.sort_unstable();
    let mut hash: u64 = 0xcbf29ce484222325;
    for item in items {
        for byte in item.bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

const ENV_CACHE_LIMIT: usize = 16;

fn profile_mask_for_name(profile: &str) -> u8 {
    if profile == "server" {
        PROFILE_SERVER
    } else {
        PROFILE_CLIENT
    }
}

fn opposite_profile_mask(profile: u8) -> u8 {
    match profile {
        PROFILE_CLIENT => PROFILE_SERVER,
        PROFILE_SERVER => PROFILE_CLIENT,
        _ => PROFILE_BOTH,
    }
}

fn profile_label(profile: u8) -> &'static str {
    if profile == PROFILE_CLIENT {
        "client"
    } else if profile == PROFILE_SERVER {
        "server"
    } else {
        "both"
    }
}

struct EnvCacheState {
    generation: u64,
    /// Scope-overlay environments keyed by `(module, profile)`.
    entries: HashMap<(Option<String>, u8), (Arc<GlobalEnvironment>, u64)>,
    /// Dependency-root base environments keyed by profile.
    base_entries: HashMap<u8, Arc<GlobalEnvironment>>,
    tick: u64,
    builds: u64,
    base_builds: u64,
    hits: u64,
}

impl Default for EnvCacheState {
    fn default() -> Self {
        EnvCacheState {
            generation: u64::MAX,
            entries: HashMap::new(),
            base_entries: HashMap::new(),
            tick: 0,
            builds: 0,
            base_builds: 0,
            hits: 0,
        }
    }
}

/// Drop every cached `GlobalEnvironment` variant (keeps the generation so the
/// next analysis rebuilds the needed variant on demand). Logs when entries
/// were actually released.
fn clear_env_cache(env_cache: &Arc<Mutex<EnvCacheState>>, reason: &str) -> usize {
    let mut state = env_cache.lock().unwrap();
    let entries_cleared = state.entries.len();
    let base_entries_cleared = state.base_entries.len();
    let cleared = entries_cleared + base_entries_cleared;
    if cleared > 0 {
        state.entries.clear();
        state.base_entries.clear();
        event(
            "env.cache_clear",
            serde_json::json!({
                "reason": reason,
                "entries_cleared": entries_cleared,
                "base_entries_cleared": base_entries_cleared,
                "generation": state.generation,
            }),
        );
    }
    cleared
}

/// Return the cached `GlobalEnvironment` for the document's input visibility
/// scope (`Workspace::input_scope_for_path`) and active profile. Blocking
/// single-flight: the first miss for a generation/scope/profile builds the
/// environment while holding the cache mutex, so concurrent analyses wait
/// instead of building several copies. Lock order is always env_cache ->
/// symbol_index read; index mutations only bump `index_generation` (never lock
/// env_cache while holding the symbol index write lock), so this cannot
/// deadlock.
fn cached_global_environment(
    uri: &str,
    workspace: &Arc<RwLock<Option<Workspace>>>,
    symbol_index: &Arc<RwLock<Option<SymbolIndex>>>,
    env_cache: &Arc<Mutex<EnvCacheState>>,
    index_generation: &Arc<AtomicU64>,
    profile: u8,
) -> (Option<Arc<GlobalEnvironment>>, bool, f64) {
    let start = Instant::now();
    let path = Url::parse(uri).ok().and_then(|u| u.to_file_path().ok());
    let (workspace_scope, workspace_module) = {
        let guard = workspace.read().unwrap();
        match (guard.as_ref(), path.as_ref()) {
            (Some(ws), Some(path)) => (
                Some(ws.input_scope_for_path(path)),
                ws.module_key_for(path),
            ),
            (Some(ws), None) => (Some(ws.global_scope()), None),
            (None, _) => (None, None),
        }
    };
    let has_workspace_scope = workspace_scope.is_some();
    let generation = index_generation.load(Ordering::SeqCst);
    let mut state = env_cache.lock().unwrap();
    if state.generation != generation {
        let old_generation = state.generation;
        let entries_cleared = state.entries.len();
        let base_entries_cleared = state.base_entries.len();
        state.generation = generation;
        state.entries.clear();
        state.base_entries.clear();
        if old_generation != u64::MAX {
            event(
                "env.cache_clear",
                serde_json::json!({
                    "reason": "index_generation_changed",
                    "old_generation": old_generation,
                    "new_generation": generation,
                    "entries_cleared": entries_cleared,
                    "base_entries_cleared": base_entries_cleared,
                }),
            );
        }
    }
    let index_guard = symbol_index.read().unwrap();
    let Some(index) = index_guard.as_ref() else {
        return (None, false, ms(start));
    };
    let scope = match workspace_scope {
        Some(scope) => scope,
        None => index.global_scope(),
    };
    let base = if scope.all_dependency_roots && !index.dependency_roots().is_empty() {
        let existing_base = state.base_entries.get(&profile).cloned();
        Some(if let Some(base) = existing_base {
            base
        } else {
            let build_start = Instant::now();
            let built = index.environment_base(profile);
            let build_ms = ms(build_start);
            state.base_builds += 1;
            state.base_entries.insert(profile, built.clone());
            event(
                "env.build",
                serde_json::json!({
                    "ms": build_ms,
                    "base": true,
                    "key": format!("base|{}", profile_label(profile)),
                    "generation": state.generation,
                    "entries": state.entries.len(),
                    "base_entries": state.base_entries.len(),
                    "builds": state.builds,
                    "base_builds": state.base_builds,
                    "hits": state.hits,
                    "rss_mb": crate::perf_log::rss_mb(),
                }),
            );
            built
        })
    } else {
        None
    };
    let module_key = if has_workspace_scope {
        workspace_module
    } else {
        workspace_module.or_else(|| index.preferred_module_for_uri(uri))
    };
    let key = (module_key, profile);
    let key_label = format!(
        "{}|{}",
        key.0.as_deref().unwrap_or("shared"),
        profile_label(profile)
    );
    state.tick += 1;
    let tick = state.tick;
    let hit_env = state.entries.get_mut(&key).map(|(env, last_used)| {
        *last_used = tick;
        env.clone()
    });
    if let Some(env) = hit_env {
        state.hits += 1;
        event(
            "env.hit",
            serde_json::json!({
                "key": key_label,
                "generation": state.generation,
                "entries": state.entries.len(),
                "builds": state.builds,
                "hits": state.hits,
                "ms": ms(start),
            }),
        );
        return (Some(env), true, ms(start));
    }
    let build_start = Instant::now();
    let env = index.environment_overlay_for_scope(key.0.as_deref(), &scope, profile, base);
    let build_ms = ms(build_start);
    state.builds += 1;
    if state.entries.len() >= ENV_CACHE_LIMIT
        && let Some(evict_key) = state
            .entries
            .iter()
            .min_by_key(|(_, (_, last_used))| *last_used)
            .map(|(k, _)| k.clone())
    {
        state.entries.remove(&evict_key);
    }
    state.entries.insert(key, (env.clone(), tick));
    event(
        "env.build",
        serde_json::json!({
            "ms": build_ms,
            "base": false,
            "key": key_label,
            "generation": state.generation,
            "entries": state.entries.len(),
            "base_entries": state.base_entries.len(),
            "builds": state.builds,
            "base_builds": state.base_builds,
            "hits": state.hits,
            "rss_mb": crate::perf_log::rss_mb(),
        }),
    );
    (Some(env), false, ms(start))
}

/// Build a `SemanticAnalyzer` configured identically for the active and the
/// alternate `#ifdef`-profile document analyses.
/// Returns `(analyzer, env_cache_hit, env_lookup_or_build_ms)`.
fn analyzer_for_document(
    uri: &str,
    workspace: &Arc<RwLock<Option<Workspace>>>,
    symbol_index: &Arc<RwLock<Option<SymbolIndex>>>,
    env_cache: &Arc<Mutex<EnvCacheState>>,
    index_generation: &Arc<AtomicU64>,
    lenient_member_scope: &Arc<AtomicBool>,
    unknown_type_severity: &Arc<RwLock<UnknownTypeSeverity>>,
    profile: u8,
) -> (SemanticAnalyzer, bool, f64) {
    let mut analyzer = SemanticAnalyzer::new();
    // Resolve cross-file identifiers (globals, inherited members). The
    // environment is immutable and cached across documents (keyed by the
    // index generation, document input scope and active profile). While the
    // index is still building, suppress "undefined identifier" warnings.
    let (env, hit, ems) = cached_global_environment(
        uri,
        workspace,
        symbol_index,
        env_cache,
        index_generation,
        profile,
    );
    let index_ready = env.is_some();
    if let Some(env) = env {
        analyzer.set_global_environment_shared(env);
    }
    analyzer.set_lenient_member_scope(lenient_member_scope.load(Ordering::Relaxed));
    analyzer.set_suppress_undefined(!index_ready);
    let layout_index = workspace
        .read()
        .unwrap()
        .as_ref()
        .map(|ws| ws.layout_index.clone());
    if let Some(layout_index) = layout_index {
        analyzer.set_layout_index(layout_index);
    }
    let has_dependency_roots = workspace
        .read()
        .unwrap()
        .as_ref()
        .is_some_and(|ws| !ws.dependency_roots.is_empty());
    analyzer.set_check_unknown_types(has_dependency_roots);
    analyzer.set_unknown_type_severity(*unknown_type_severity.read().unwrap());
    (analyzer, hit, ems)
}

/// Sort open documents by owning module (`config.cpp`) so scope-overlay cache
/// entries stay hot for all files of the same module during a re-analysis
/// pass (DashMap iteration order is otherwise arbitrary).
fn sort_document_pairs_by_module(
    mut docs: Vec<(String, String)>,
    workspace: &Arc<RwLock<Option<Workspace>>>,
) -> Vec<(String, String)> {
    let guard = workspace.read().unwrap();
    let ws_ref = guard.as_ref();
    docs.sort_by_cached_key(|(uri, _)| {
        let module = ws_ref
            .and_then(|ws| {
                Url::parse(uri)
                    .ok()
                    .and_then(|url| url.to_file_path().ok())
                    .and_then(|path| ws.module_key_for(&path))
            })
            .unwrap_or_default();
        (module, uri.clone())
    });
    docs
}

fn sorted_open_document_pairs(
    documents: &Arc<DashMap<String, DocumentData>>,
    workspace: &Arc<RwLock<Option<Workspace>>>,
) -> Vec<(String, String)> {
    let docs: Vec<(String, String)> = documents
        .iter()
        .map(|d| (d.key().clone(), d.value().text.clone()))
        .collect();
    sort_document_pairs_by_module(docs, workspace)
}

/// Whether the file must be parsed a second time for the alternate profile:
/// it has preprocessor directives and mentions at least one define from the
/// symmetric difference of the two define sets.
fn alternate_profile_needed(
    text: &str,
    active: &HashSet<String>,
    alt: &HashSet<String>,
) -> bool {
    if active == alt || !has_preprocessor_directives(text) {
        return false;
    }
    let diff: HashSet<String> = active.symmetric_difference(alt).cloned().collect();
    mentions_any_define(text, &diff)
}

/// Parse and analyze `text` with the alternate define set for navigation.
/// Parser/semantic errors are discarded and no diagnostics are stored: the
/// active profile remains the sole source of published diagnostics.
fn build_alternate_document<F>(
    text: &str,
    alt_defines: &HashSet<String>,
    doc_generation: u64,
    make_analyzer: F,
) -> Box<DocumentData>
where
    F: FnOnce() -> SemanticAnalyzer,
{
    let mut lexer = Lexer::new(text);
    lexer.set_active_defines(alt_defines);
    let mut parser = Parser::new(lexer.tokenize());
    let program = parser.parse().ok();
    let (symbol_table, widget_refs) = if let Some(ref prog) = program {
        let mut analyzer = make_analyzer();
        let _ = analyzer.analyze(prog);
        (
            Some(analyzer.get_symbol_table().clone()),
            analyzer.get_widget_refs().to_vec(),
        )
    } else {
        (None, Vec::new())
    };
    Box::new(DocumentData {
        text: text.to_string(),
        program,
        symbol_table,
        diagnostics: Vec::new(),
        generation: doc_generation,
        widget_refs,
        alternate: None,
    })
}

pub struct Backend {
    client: Client,
    documents: Arc<DashMap<String, DocumentData>>,
    workspace: Arc<RwLock<Option<Workspace>>>,
    /// Both define-profile workspaces (client + server), kept to parse open
    /// files leniently across both `#ifdef` branches during reindex.
    all_workspaces: Arc<RwLock<Vec<Workspace>>>,
    symbol_index: Arc<RwLock<Option<SymbolIndex>>>,
    launch: Arc<RwLock<Option<LaunchConfig>>>,
    lint_config: Arc<RwLock<LintConfig>>,
    lenient_member_scope: Arc<AtomicBool>,
    /// Active profile mask (`PROFILE_CLIENT`/`PROFILE_SERVER`, or
    /// `PROFILE_BOTH` before initialization): selects which `#ifdef` branch of
    /// the lenient index is visible to diagnostics/environment resolution.
    active_profile_mask: Arc<AtomicU8>,
    /// Publish diagnostics for files inside dependency roots (default false:
    /// vanilla/Expansion scripts are parsed for navigation but kept quiet).
    diagnose_dependency_roots: Arc<AtomicBool>,
    /// Engine classes that cannot be extended with `modded class` (defaults
    /// plus `nonModdableClasses` from initializationOptions).
    non_moddable_classes: Arc<RwLock<HashSet<String>>>,
    /// Severity of unknown type-reference diagnostics (warning/error/off).
    unknown_type_severity: Arc<RwLock<UnknownTypeSeverity>>,
    /// Files edited but not yet re-indexed (uri → latest text), drained by the
    /// debounced re-index task.
    dirty: Arc<DashMap<String, String>>,
    /// Debounce generation: only the latest didChange triggers a re-index.
    reindex_gen: Arc<AtomicU64>,
    /// Separate debounce generation for workspace/index rebuilds (config.cpp
    /// changes can invalidate compiled dirs and defines for every file).
    workspace_rebuild_gen: Arc<AtomicU64>,
    /// Monotonic generation of the symbol index; bumped on every index mutation
    /// (new index, reindex, workspace rebuild). Env cache invalidates lazily
    /// when it sees a different generation.
    index_generation: Arc<AtomicU64>,
    /// Monotonic generation of the workspace model (configs/defines/styles).
    workspace_generation: Arc<AtomicU64>,
    /// Monotonic id assigned to each analyzed document generation.
    document_generation: Arc<AtomicU64>,
    /// Cached immutable `GlobalEnvironment` variants (see cached_global_environment).
    env_cache: Arc<Mutex<EnvCacheState>>,
}

struct DocumentData {
    text: String,
    program: Option<Program>,
    symbol_table: Option<SymbolTable>,
    #[allow(dead_code)] // Will be used for diagnostic caching in LSP
    diagnostics: Vec<Diagnostic>,
    /// Monotonic id of the analysis that produced this document snapshot.
    generation: u64,
    /// Resolved `CreateWidgets`/`FindAnyWidget` references for layout navigation.
    widget_refs: Vec<WidgetReference>,
    /// Alternative `#ifdef` profile representation for navigation (parsed with
    /// the other define set; diagnostics are never published from it).
    alternate: Option<Box<DocumentData>>,
}

/// Structured outcome of a hover lookup for JSONL diagnostics.
#[derive(Default)]
struct HoverTrace {
    branch: &'static str,
    reason: &'static str,
    symbol: Option<String>,
    resolved_type: Option<String>,
}

impl HoverTrace {
    fn hit(branch: &'static str, symbol: &str) -> Self {
        HoverTrace {
            branch,
            reason: "",
            symbol: Some(symbol.to_string()),
            resolved_type: None,
        }
    }

    fn miss(branch: &'static str, reason: &'static str, symbol: Option<&str>) -> Self {
        HoverTrace {
            branch,
            reason,
            symbol: symbol.map(str::to_string),
            resolved_type: None,
        }
    }

    fn with_type(mut self, ty: &str) -> Self {
        self.resolved_type = Some(ty.to_string());
        self
    }

    fn apply(&self, log: &mut RequestLogGuard) {
        if !self.branch.is_empty() {
            log.insert("branch", serde_json::json!(self.branch));
        }
        if !self.reason.is_empty() {
            log.insert("reason", serde_json::json!(self.reason));
        }
        if let Some(symbol) = &self.symbol {
            log.insert("symbol", serde_json::json!(symbol));
        }
        if let Some(ty) = &self.resolved_type {
            log.insert("resolved_type", serde_json::json!(ty));
        }
    }
}

impl Backend {
    fn new(client: Client) -> Self {
        Backend {
            client,
            documents: Arc::new(DashMap::new()),
            workspace: Arc::new(RwLock::new(None)),
            all_workspaces: Arc::new(RwLock::new(Vec::new())),
            symbol_index: Arc::new(RwLock::new(None)),
            launch: Arc::new(RwLock::new(None)),
            lint_config: Arc::new(RwLock::new(LintConfig::default())),
            lenient_member_scope: Arc::new(AtomicBool::new(false)),
            active_profile_mask: Arc::new(AtomicU8::new(PROFILE_BOTH)),
            diagnose_dependency_roots: Arc::new(AtomicBool::new(false)),
            non_moddable_classes: Arc::new(RwLock::new(
                DEFAULT_NON_MODDABLE_CLASSES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
            )),
            unknown_type_severity: Arc::new(RwLock::new(UnknownTypeSeverity::default())),
            dirty: Arc::new(DashMap::new()),
            reindex_gen: Arc::new(AtomicU64::new(0)),
            workspace_rebuild_gen: Arc::new(AtomicU64::new(0)),
            index_generation: Arc::new(AtomicU64::new(0)),
            workspace_generation: Arc::new(AtomicU64::new(0)),
            document_generation: Arc::new(AtomicU64::new(0)),
            env_cache: Arc::new(Mutex::new(EnvCacheState::default())),
        }
    }

    /// Create a request log guard pre-populated with the current index/doc
    /// state snapshot (generation, document presence/size/AST status).
    fn request_log(&self, method: &'static str, uri: String) -> RequestLogGuard {
        let index_ready = self.symbol_index.read().unwrap().is_some();
        let index_generation = self.index_generation.load(Ordering::SeqCst);
        let workspace_generation = self.workspace_generation.load(Ordering::SeqCst);
        let doc = self.documents.get(&uri).map(|d| {
            (
                true,
                d.text.len(),
                d.generation,
                d.program.is_some(),
                d.symbol_table.is_some(),
            )
        });
        let mut log = RequestLogGuard::new(method, uri);
        log.insert("index_ready", serde_json::json!(index_ready));
        log.insert("index_generation", serde_json::json!(index_generation));
        log.insert("workspace_generation", serde_json::json!(workspace_generation));
        if let Some((open, bytes, generation, program_ok, symbol_table_ok)) = doc {
            log.insert("doc_open", serde_json::json!(open));
            log.insert("doc_bytes", serde_json::json!(bytes));
            log.insert("doc_generation", serde_json::json!(generation));
            log.insert("doc_program_ok", serde_json::json!(program_ok));
            log.insert("doc_symbol_table_ok", serde_json::json!(symbol_table_ok));
        } else {
            log.insert("doc_open", serde_json::json!(false));
        }
        log
    }

    async fn reanalyze_open_documents(&self) {
        let start = Instant::now();
        let docs = sorted_open_document_pairs(&self.documents, &self.workspace);
        let count = docs.len();
        for (uri, text) in docs {
            self.analyze_document(&uri, &text).await;
        }
        event(
            "reanalyze_open",
            serde_json::json!({
                "docs": count,
                "ms": ms(start),
            }),
        );
    }

    /// Switch the active defines profile (`client` or `server`) and rebuild the
    /// cheap workspace model + re-analyze open documents. The symbol index is
    /// built in lenient mode (both `#ifdef` branches), so it does not need a
    /// full rebuild here.
    async fn set_defines_profile(&self, profile: &str) -> bool {
        if profile != "client" && profile != "server" {
            return false;
        }
        let Some(mut launch) = self.launch.read().unwrap().clone() else {
            return false;
        };
        if launch.active_profile == profile {
            self.active_profile_mask
                .store(profile_mask_for_name(profile), Ordering::SeqCst);
            return true;
        }
        let start = Instant::now();
        let old_profile = launch.active_profile.clone();
        launch.active_profile = profile.to_string();
        let build_launch = launch.clone();
        let overrides = collect_config_overrides(&self.documents);
        let current_workspace = self.workspace.read().unwrap().clone();
        let t = Instant::now();
        let Ok(workspace) = tokio::task::spawn_blocking(move || {
            let defaults = build_launch.effective_defaults();
            let defaults_set: HashSet<String> = defaults.iter().cloned().collect();
            if overrides.is_empty()
                && let Some(ws) = current_workspace
                && ws.default_defines != defaults_set
            {
                return ws.derive_with_default_defines(defaults);
            }
            Workspace::build_with_overrides(
                &build_launch.root,
                build_launch.dependency_roots.clone(),
                defaults,
                &overrides,
            )
        })
        .await
        else {
            return false;
        };
        let ws_build_ms = ms(t);
        *self.workspace.write().unwrap() = Some(workspace);
        *self.launch.write().unwrap() = Some(launch);
        self.active_profile_mask
            .store(profile_mask_for_name(profile), Ordering::SeqCst);
        let ws_gen = bump_generation(
            &self.workspace_generation,
            "workspace",
            "profile_switch",
            serde_json::json!({"from": old_profile, "to": profile}),
        );
        clear_env_cache(&self.env_cache, "profile_switch");
        let t = Instant::now();
        self.reanalyze_open_documents().await;
        event(
            "profile.switch",
            serde_json::json!({
                "from": old_profile,
                "to": profile,
                "ws_build_ms": ws_build_ms,
                "reanalyze_ms": ms(t),
                "total_ms": ms(start),
                "workspace_generation": ws_gen,
            }),
        );
        true
    }

    /// Rebuild both workspace and symbol index after `config.cpp` changes
    /// (debounced), then re-analyze open documents.
    fn schedule_workspace_rebuild(&self) {
        let generation = self.workspace_rebuild_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let gen_counter = self.workspace_rebuild_gen.clone();
        let launch = self.launch.clone();
        let workspace = self.workspace.clone();
        let all_workspaces = self.all_workspaces.clone();
        let symbol_index = self.symbol_index.clone();
        let lenient_member_scope = self.lenient_member_scope.clone();
        let active_profile_mask = self.active_profile_mask.clone();
        let diagnose_dependency_roots = self.diagnose_dependency_roots.clone();
        let non_moddable_classes = self.non_moddable_classes.clone();
        let unknown_type_severity = self.unknown_type_severity.clone();
        let lint_config = self.lint_config.clone();
        let documents = self.documents.clone();
        let client = self.client.clone();
        let index_generation = self.index_generation.clone();
        let workspace_generation = self.workspace_generation.clone();
        let document_generation = self.document_generation.clone();
        let env_cache = self.env_cache.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            if generation != gen_counter.load(Ordering::SeqCst) {
                return;
            }
            let total_start = Instant::now();
            let launch_cfg = launch.read().unwrap().clone();
            let Some(launch_cfg) = launch_cfg else {
                return;
            };
            let overrides = collect_config_overrides(&documents);
            // Release cached environments before building the new index: they
            // belong to the old index generation and would otherwise stay alive
            // together with both the old and the new symbol index.
            clear_env_cache(&env_cache, "workspace_rebuild");
            trim_memory("workspace_rebuild_before_build");
            let t = Instant::now();
            let built = tokio::task::spawn_blocking(move || {
                build_workspace_and_index(&launch_cfg, &overrides, None)
            })
            .await
            .ok();
            let build_ms = ms(t);
            let Some((new_ws, new_workspaces, new_index)) = built else {
                return;
            };
            *workspace.write().unwrap() = Some(new_ws);
            *all_workspaces.write().unwrap() = new_workspaces;
            *symbol_index.write().unwrap() = Some(new_index);
            let new_index_gen = bump_generation(
                &index_generation,
                "index",
                "workspace_rebuild",
                serde_json::json!({}),
            );
            let new_ws_gen = bump_generation(
                &workspace_generation,
                "workspace",
                "config_change_rebuild",
                serde_json::json!({}),
            );
            let open = sorted_open_document_pairs(&documents, &workspace);
            let docs_count = open.len();
            let t = Instant::now();
            for (uri, text) in open {
                Backend::analyze_document_impl(
                    &uri,
                    &text,
                    &workspace,
                    &all_workspaces,
                    &symbol_index,
                    &lenient_member_scope,
                    &active_profile_mask,
                    &diagnose_dependency_roots,
                    &non_moddable_classes,
                    &unknown_type_severity,
                    &lint_config,
                    &documents,
                    &client,
                    &env_cache,
                    &index_generation,
                    &workspace_generation,
                    &document_generation,
                )
                .await;
            }
            // The old index and its environments are dropped now; return freed
            // allocator arenas before logging the steady-state RSS.
            trim_memory("workspace_rebuild");
            event(
                "ws.rebuild",
                serde_json::json!({
                    "ws_index_ms": build_ms,
                    "reanalyze_ms": ms(t),
                    "docs": docs_count,
                    "index_generation": new_index_gen,
                    "workspace_generation": new_ws_gen,
                    "total_ms": ms(total_start),
                    "rss_mb": crate::perf_log::rss_mb(),
                }),
            );
        });
    }

    async fn analyze_document(&self, uri: &str, text: &str) {
        Self::analyze_document_impl(
            uri,
            text,
            &self.workspace,
            &self.all_workspaces,
            &self.symbol_index,
            &self.lenient_member_scope,
            &self.active_profile_mask,
            &self.diagnose_dependency_roots,
            &self.non_moddable_classes,
            &self.unknown_type_severity,
            &self.lint_config,
            &self.documents,
            &self.client,
            &self.env_cache,
            &self.index_generation,
            &self.workspace_generation,
            &self.document_generation,
        )
        .await;
    }

    /// Determine active defines for a document uri (from its module `config.cpp`).
    fn defines_for_uri(uri: &str, workspace: &Arc<RwLock<Option<Workspace>>>) -> HashSet<String> {
        Url::parse(uri)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .and_then(|path| {
                workspace
                    .read()
                    .unwrap()
                    .as_ref()
                    .map(|ws| ws.defines_for(&path))
            })
            .unwrap_or_default()
    }

    /// Active defines sets across all profiles for a document path, paired
    /// with their profile visibility mask. `workspaces` is ordered
    /// `[client, server]` when the profiles differ; identical define sets are
    /// merged (OR-ing masks, yielding `PROFILE_BOTH` when both profiles share
    /// the same defines for this file).
    fn defines_sets_with_profiles_for_path(
        path: &std::path::Path,
        workspaces: &[Workspace],
    ) -> Vec<(HashSet<String>, u8)> {
        let multiple_profiles = workspaces.len() > 1;
        let mut sets: Vec<(HashSet<String>, u8)> = Vec::new();
        for (idx, ws) in workspaces.iter().enumerate() {
            let profile_mask = if !multiple_profiles {
                PROFILE_BOTH
            } else if idx == 0 {
                PROFILE_CLIENT
            } else {
                PROFILE_SERVER
            };
            let defines = ws.defines_for(path);
            if let Some(pos) = sets.iter().position(|entry| entry.0 == defines) {
                sets[pos].1 |= profile_mask;
            } else {
                sets.push((defines, profile_mask));
            }
        }
        sets
    }

    fn defines_sets_with_profiles_for_uri(
        uri: &str,
        workspaces: &Arc<RwLock<Vec<Workspace>>>,
    ) -> Vec<(HashSet<String>, u8)> {
        let Some(path) = Url::parse(uri).ok().and_then(|u| u.to_file_path().ok()) else {
            return Vec::new();
        };
        let guard = workspaces.read().unwrap();
        Self::defines_sets_with_profiles_for_path(&path, &guard)
    }

    /// Active defines sets across all profiles for a document uri (deduplicated).
    fn defines_sets_for_uri(
        uri: &str,
        workspaces: &Arc<RwLock<Vec<Workspace>>>,
    ) -> Vec<HashSet<String>> {
        Self::defines_sets_with_profiles_for_uri(uri, workspaces)
            .into_iter()
            .map(|(defines, _)| defines)
            .collect()
    }

    /// Determine the owning module (`config.cpp` path) for a document uri.
    fn module_for_uri(
        uri: &str,
        workspace: &Arc<RwLock<Option<Workspace>>>,
    ) -> Option<String> {
        let path = Url::parse(uri).ok()?.to_file_path().ok()?;
        let guard = workspace.read().unwrap();
        guard.as_ref().and_then(|ws| ws.module_key_for(&path))
    }

    /// Debounce the re-index: after the last change, re-index the dirty files and
    /// re-analyze open documents so cross-file symbols (and diagnostics) settle.
    fn schedule_reindex(&self) {
        let generation = self.reindex_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let dirty = self.dirty.clone();
        let gen_counter = self.reindex_gen.clone();
        let workspace = self.workspace.clone();
        let all_workspaces = self.all_workspaces.clone();
        let symbol_index = self.symbol_index.clone();
        let lenient_member_scope = self.lenient_member_scope.clone();
        let active_profile_mask = self.active_profile_mask.clone();
        let diagnose_dependency_roots = self.diagnose_dependency_roots.clone();
        let non_moddable_classes = self.non_moddable_classes.clone();
        let unknown_type_severity = self.unknown_type_severity.clone();
        let lint_config = self.lint_config.clone();
        let documents = self.documents.clone();
        let client = self.client.clone();
        let index_generation = self.index_generation.clone();
        let workspace_generation = self.workspace_generation.clone();
        let document_generation = self.document_generation.clone();
        let env_cache = self.env_cache.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            if generation != gen_counter.load(Ordering::SeqCst) {
                return; // a newer change superseded this one
            }
            let total_start = Instant::now();
            let changed: Vec<(String, String)> = dirty
                .iter()
                .map(|d| (d.key().clone(), d.value().clone()))
                .collect();
            let changed_count = changed.len();
            let t = Instant::now();
            let mut defines_ms = 0.0f64;
            let mut env_changed = false;
            {
                let mut guard = symbol_index.write().unwrap();
                let Some(index) = guard.as_mut() else {
                    // Index is still loading/building: keep `dirty` entries for
                    // initialized() to drain and apply on top of the new index
                    // (deterministic ordering: load/build -> pending edits ->
                    // install -> reanalyze open documents).
                    return;
                };
                dirty.clear();
                for (uri, text) in &changed {
                    let td = Instant::now();
                    let defines_sets =
                        Backend::defines_sets_with_profiles_for_uri(uri, &all_workspaces);
                    let module = Backend::module_for_uri(uri, &workspace);
                    defines_ms += ms(td);
                    let old_sig = index.file_env_signature(uri);
                    index.remove_file(uri);
                    // Dirty files come from didOpen/didChange: collect
                    // usages while they are open (even dependency files),
                    // and parse both client/server branches leniently.
                    index.index_text_multi_profiles(uri, text, &defines_sets, true, module);
                    let new_sig = index.file_env_signature(uri);
                    if old_sig != new_sig {
                        env_changed = true;
                    }
                }
            }
            if env_changed {
                // Body-only edits do not change GlobalEnvironment; keep the env
                // cache valid (otherwise every debounced reindex would rebuild
                // it for all open documents).
                let old_gen = index_generation.load(Ordering::SeqCst);
                let new_gen = bump_generation(
                    &index_generation,
                    "index",
                    "reindex_env_changed",
                    serde_json::json!({"changed_files": changed_count}),
                );
                event(
                    "env.invalidate",
                    serde_json::json!({
                        "reason": "file_env_signature_changed",
                        "changed_files": changed_count,
                        "old_generation": old_gen,
                        "new_generation": new_gen,
                        "generation": new_gen,
                    }),
                );
            }
            let index_ms = ms(t);
            // Re-analyze open documents so their diagnostics reflect the new index.
            let open = sorted_open_document_pairs(&documents, &workspace);
            let docs_count = open.len();
            let t = Instant::now();
            let mut aborted = false;
            for (uri, text) in open {
                if generation != gen_counter.load(Ordering::SeqCst) {
                    aborted = true;
                    break;
                }
                Backend::analyze_document_impl(
                    &uri,
                    &text,
                    &workspace,
                    &all_workspaces,
                    &symbol_index,
                    &lenient_member_scope,
                    &active_profile_mask,
                    &diagnose_dependency_roots,
                    &non_moddable_classes,
                    &unknown_type_severity,
                    &lint_config,
                    &documents,
                    &client,
                    &env_cache,
                    &index_generation,
                    &workspace_generation,
                    &document_generation,
                )
                .await;
            }
            if env_changed {
                trim_memory("reindex_env_changed");
            }
            event(
                "reindex",
                serde_json::json!({
                    "changed_files": changed_count,
                    "defines_ms": defines_ms,
                    "index_ms": index_ms,
                    "reanalyze_docs": docs_count,
                    "reanalyze_ms": ms(t),
                    "aborted": aborted,
                    "total_ms": ms(total_start),
                    "env_changed": env_changed,
                    "index_generation": index_generation.load(Ordering::SeqCst),
                    "rss_mb": crate::perf_log::rss_mb(),
                }),
            );
        });
    }

    async fn analyze_document_impl(
    uri: &str,
    text: &str,
    workspace: &Arc<RwLock<Option<Workspace>>>,
    all_workspaces: &Arc<RwLock<Vec<Workspace>>>,
    symbol_index: &Arc<RwLock<Option<SymbolIndex>>>,
    lenient_member_scope: &Arc<AtomicBool>,
    active_profile_mask: &Arc<AtomicU8>,
    diagnose_dependency_roots: &Arc<AtomicBool>,
    non_moddable_classes: &Arc<RwLock<HashSet<String>>>,
    unknown_type_severity: &Arc<RwLock<UnknownTypeSeverity>>,
    lint_config: &Arc<RwLock<LintConfig>>,
    documents: &Arc<DashMap<String, DocumentData>>,
    client: &Client,
    env_cache: &Arc<Mutex<EnvCacheState>>,
    index_generation: &Arc<AtomicU64>,
    workspace_generation: &Arc<AtomicU64>,
    document_generation: &Arc<AtomicU64>,
) {
    let analyze_start = Instant::now();
    let doc_generation = document_generation.fetch_add(1, Ordering::SeqCst) + 1;
    let active_profile = active_profile_mask.load(Ordering::Relaxed);
    let suppress_dependency_diagnostics =
        !diagnose_dependency_roots.load(Ordering::Relaxed)
            && uri_is_in_dependency(uri, workspace);
    if is_layout_uri(uri) {
        let style_names = {
            let guard = workspace.read().unwrap();
            guard.as_ref().map(|ws| ws.style_names.clone())
        };
        let layout_index = {
            let guard = workspace.read().unwrap();
            guard.as_ref().map(|ws| ws.layout_index.clone())
        };
        let layout_input_scope = {
            let guard = workspace.read().unwrap();
            match (guard.as_ref(), uri_path_buf(uri)) {
                (Some(ws), Some(path)) => Some(ws.input_scope_for_path(&path)),
                _ => None,
            }
        };
        let t = Instant::now();
        let mut diagnostics: Vec<Diagnostic> = {
            let index_guard = symbol_index.read().unwrap();
            let index = index_guard.as_ref();
            let view = index.map(|idx| {
                let scope = layout_input_scope
                    .unwrap_or_else(|| idx.global_scope());
                ScopeView::new(idx, scope, active_profile)
            });
            let class_exists = |name: &str| view.as_ref().map_or(true, |v| v.class_exists(name));
            let reference_fields = |name: &str| {
                index
                    .map(|idx| idx.reference_field_names(name))
                    .unwrap_or_default()
            };
            let reference_fields_opt: Option<&dyn Fn(&str) -> HashSet<String>> =
                if index.is_some() { Some(&reference_fields) } else { None };
            let layout_exists = |name: &str| {
                layout_index
                    .as_ref()
                    .map_or(true, |idx| idx.has_file(name))
            };
            let layout_exists_opt: Option<&dyn Fn(&str) -> bool> =
                if layout_index.is_some() { Some(&layout_exists) } else { None };
            let ctx = crate::layout::LayoutContext {
                style_names: style_names.as_ref(),
                class_exists: Some(&class_exists),
                reference_fields: reference_fields_opt,
                layout_exists: layout_exists_opt,
            };
            crate::layout::validate_layout(text, &ctx)
                .into_iter()
                .map(layout_diagnostic_to_lsp)
                .collect()
        };
        if suppress_dependency_diagnostics {
            diagnostics.clear();
        }
        let layout_ms = ms(t);
        let errors = diagnostics
            .iter()
            .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
            .count();
        let warnings = diagnostics
            .iter()
            .filter(|d| d.severity == Some(DiagnosticSeverity::WARNING))
            .count();
        documents.insert(
            uri.to_string(),
            DocumentData {
                text: text.to_string(),
                program: None,
                symbol_table: None,
                diagnostics: diagnostics.clone(),
                generation: doc_generation,
                widget_refs: Vec::new(),
                alternate: None,
            },
        );
        let uri_parsed = Url::parse(uri).unwrap_or_else(|_| Url::parse("file:///unknown").unwrap());
        let t = Instant::now();
        client
            .publish_diagnostics(uri_parsed, diagnostics, None)
            .await;
        let publish_ms = ms(t);
        event(
            "doc.analyze",
            serde_json::json!({
                "uri": uri,
                "layout": true,
                "doc_generation": doc_generation,
                "bytes": text.len(),
                "index_generation": index_generation.load(Ordering::SeqCst),
                "workspace_generation": workspace_generation.load(Ordering::SeqCst),
                "index_ready": symbol_index.read().unwrap().is_some(),
                "layout_ms": layout_ms,
                "publish_ms": publish_ms,
                "total_ms": ms(analyze_start),
                "errors": errors,
                "warnings": warnings,
            }),
        );
        return;
    }

    let t = Instant::now();
    let defines = Self::defines_for_uri(uri, workspace);
    let defines_count = defines.len();
    let defines_hash = defines_fingerprint(&defines);
    let defines_ms = ms(t);

    let t = Instant::now();
    let mut lexer = Lexer::new(text);
    lexer.set_active_defines(&defines);
    let tokens = lexer.tokenize();
    let tokens_for_lint = tokens.clone();
    let lex_ms = ms(t);

    let mut diagnostics = Vec::new();
    let t = Instant::now();
    let mut parser = Parser::new(tokens);
    {
        let non_moddable_guard = non_moddable_classes.read().unwrap();
        parser.set_non_moddable_classes(&non_moddable_guard);
    }
    let program = match parser.parse() {
        Ok(prog) => {
            // Collect parser errors even when parse succeeds (due to error recovery)
            for error in parser.get_errors() {
                diagnostics.push(create_diagnostic(error.clone(), DiagnosticSeverity::ERROR));
            }
            // Missing-`;` automatic-semicolon-insertion warnings.
            for warning in parser.get_warnings() {
                diagnostics.push(create_diagnostic(warning.clone(), DiagnosticSeverity::WARNING));
            }
            Some(prog)
        }
        Err(e) => {
            let message = format!("Parse error: {}", e);
            diagnostics.push(create_diagnostic(message, DiagnosticSeverity::ERROR));
            // Also collect any accumulated errors
            for error in parser.get_errors() {
                diagnostics.push(create_diagnostic(error.clone(), DiagnosticSeverity::ERROR));
            }
            for warning in parser.get_warnings() {
                diagnostics.push(create_diagnostic(warning.clone(), DiagnosticSeverity::WARNING));
            }
            None
        }
    };
    let parse_ms = ms(t);

    let mut env_ms = 0.0f64;
    let mut env_cache_hit = false;
    let mut semantic_ms = 0.0f64;
    let mut widget_refs: Vec<WidgetReference> = Vec::new();
    let symbol_table = if let Some(ref prog) = program {
        let (mut analyzer, hit, ems) = analyzer_for_document(
            uri,
            workspace,
            symbol_index,
            env_cache,
            index_generation,
            lenient_member_scope,
            unknown_type_severity,
            active_profile,
        );
        env_cache_hit = hit;
        env_ms = ems;
        let t = Instant::now();
        let result = match analyzer.analyze(prog) {
            Ok(_) => {
                // Add warnings as diagnostics
                for warning in analyzer.get_warnings() {
                    diagnostics.push(create_diagnostic(
                        warning.clone(),
                        DiagnosticSeverity::WARNING,
                    ));
                }
                Some(analyzer.get_symbol_table().clone())
            }
            Err(errors) => {
                for error in errors {
                    diagnostics.push(create_diagnostic(error, DiagnosticSeverity::ERROR));
                }
                Some(analyzer.get_symbol_table().clone())
            }
        };
        widget_refs = analyzer.get_widget_refs().to_vec();
        semantic_ms = ms(t);
        result
    } else {
        None
    };

    // Alternative `#ifdef` profile for navigation only: same text parsed with
    // the other define set. Diagnostics are discarded; the active profile
    // remains the sole source of published diagnostics.
    let t = Instant::now();
    let alternate = Self::defines_sets_for_uri(uri, all_workspaces)
        .into_iter()
        .find(|alt_defines| alternate_profile_needed(text, &defines, alt_defines))
        .map(|alt_defines| {
            let alt_profile = opposite_profile_mask(active_profile);
            build_alternate_document(text, &alt_defines, doc_generation, || {
                let (analyzer, _, _) = analyzer_for_document(
                    uri,
                    workspace,
                    symbol_index,
                    env_cache,
                    index_generation,
                    lenient_member_scope,
                    unknown_type_severity,
                    alt_profile,
                );
                analyzer
            })
        });
    let alternate_ms = ms(t);
    let has_alternate = alternate.is_some();

    // Enforce-specific lint checks (chained operators, line break after '.', ...).
    let t = Instant::now();
    if let Some(ref prog) = program {
        let lint_cfg = lint_config.read().unwrap();
        for issue in lint(prog, &tokens_for_lint, &lint_cfg) {
            diagnostics.push(lint_issue_to_diagnostic(issue));
        }
    }
    let lint_ms = ms(t);

    if let Some(ref prog) = program {
        let modded_diags = {
            let index_guard = symbol_index.read().unwrap();
            let non_moddable = non_moddable_classes.read().unwrap();
            modded_class_diagnostics(prog, index_guard.as_ref(), uri, &non_moddable)
        };
        diagnostics.extend(modded_diags);
        let duplicate_diags = {
            let workspace_guard = workspace.read().unwrap();
            let index_guard = symbol_index.read().unwrap();
            match (index_guard.as_ref(), workspace_guard.as_ref()) {
                (Some(index), Some(ws)) => duplicate_class_diagnostics(
                    prog,
                    uri,
                    ws,
                    index,
                    active_profile,
                    suppress_dependency_diagnostics,
                ),
                _ => Vec::new(),
            }
        };
        diagnostics.extend(duplicate_diags);
    }
    let program_ok = program.is_some();

    documents.insert(
        uri.to_string(),
        DocumentData {
            text: text.to_string(),
            program,
            symbol_table,
            diagnostics: diagnostics.clone(),
            generation: doc_generation,
            widget_refs,
            alternate,
        },
    );

    // Warn when a script file is not under any compiled directory (config.cpp files[]).
    if let Some(ws) = workspace.read().unwrap().as_ref() {
        if let Ok(url) = Url::parse(uri) {
            if let Ok(path) = url.to_file_path() {
                let is_config =
                    path.file_name().and_then(|n| n.to_str()) == Some("config.cpp");
                let is_script = path.extension().and_then(|e| e.to_str()) == Some("c");
                // Only flag the project's own files: dependency roots
                // (vanilla/Expansion) have no config.cpp in our workspace, so
                // every one of their files would otherwise be flagged.
                let in_dependency = ws
                    .dependency_roots
                    .iter()
                    .any(|d| path.starts_with(d));
                if is_script && !is_config && !ws.is_compiled(&path) && !in_dependency {
                    diagnostics.push(create_diagnostic(
                        "File is not included in any module's files[] — excluded from compilation"
                            .to_string(),
                        DiagnosticSeverity::WARNING,
                    ));
                }
            }
        }
    }

    // Dependency roots (vanilla/Expansion/COT/CF): parsed and indexed for
    // navigation, but their diagnostics are suppressed by default (the engine
    // code contains C++-only members, ASI style and native quirks). Opt in with
    // `diagnoseDependencyRoots: true`.
    if suppress_dependency_diagnostics {
        diagnostics.clear();
    }
    let errors = diagnostics
        .iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::ERROR))
        .count();
    let warnings = diagnostics
        .iter()
        .filter(|d| d.severity == Some(DiagnosticSeverity::WARNING))
        .count();
    // Publish diagnostics
    let t = Instant::now();
    let uri_parsed = Url::parse(uri).unwrap_or_else(|_| Url::parse("file:///unknown").unwrap());
    client
        .publish_diagnostics(uri_parsed, diagnostics, None)
        .await;
    let publish_ms = ms(t);
    event(
        "doc.analyze",
        serde_json::json!({
            "uri": uri,
            "layout": false,
            "bytes": text.len(),
            "doc_generation": doc_generation,
            "program_ok": program_ok,
            "defines_count": defines_count,
            "defines_hash": defines_hash,
            "index_ready": symbol_index.read().unwrap().is_some(),
            "index_generation": index_generation.load(Ordering::SeqCst),
            "workspace_generation": workspace_generation.load(Ordering::SeqCst),
            "defines_ms": defines_ms,
            "lex_ms": lex_ms,
            "parse_ms": parse_ms,
            "env_ms": env_ms,
            "env_cache_hit": env_cache_hit,
            "semantic_ms": semantic_ms,
            "lint_ms": lint_ms,
            "alternate": has_alternate,
            "alternate_ms": alternate_ms,
            "publish_ms": publish_ms,
            "total_ms": ms(analyze_start),
            "errors": errors,
            "warnings": warnings,
        }),
    );
}

    fn get_completions(&self, uri: &str, position: Position) -> Vec<CompletionItem> {
        if is_layout_uri(uri) {
            let layout_items = self.layout_completions(uri, position);
            if !layout_items.is_empty() {
                return layout_items;
            }
        }
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let index_ref = index_guard.as_ref();
        let doc_guard = self.documents.get(uri);
        let doc_ref: Option<&DocumentData> = doc_guard.as_deref();
        // Member access: `obj.` → offer the members of `obj`'s type (not everything).
        if let Some(doc) = doc_ref {
            for candidate in nav_doc_variants(doc, position) {
                let profile = nav_candidate_profile(doc, candidate, active_profile);
                let member_items = self.member_completions(
                    uri,
                    candidate,
                    index_ref,
                    workspace_ref,
                    profile,
                    position,
                );
                if !member_items.is_empty() {
                    return member_items;
                }
            }
        }

        let mut items = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        // Add keywords
        for keyword in &[
            "class",
            "extends",
            "modded",
            "enum",
            "typedef",
            "void",
            "int",
            "float",
            "bool",
            "string",
            "vector",
            "typename",
            "auto",
            "autoptr",
            "ref",
            "const",
            "static",
            "private",
            "protected",
            "override",
            "proto",
            "native",
            "out",
            "inout",
            "new",
            "delete",
            "this",
            "super",
            "return",
            "null",
            "true",
            "false",
            "thread",
            "if",
            "else",
            "switch",
            "case",
            "default",
            "for",
            "foreach",
            "while",
            "break",
            "continue",
        ] {
            seen.insert(keyword.to_string());
            items.push(CompletionItem {
                label: keyword.to_string(),
                kind: Some(CompletionItemKind::KEYWORD),
                detail: Some("Keyword".to_string()),
                ..Default::default()
            });
        }

        // Determine the enclosing class and its inheritance chain. Completion
        // shows the current class's members first, then its ancestors', then
        // globals — members of unrelated classes are excluded (strict namespace).
        let selected = doc_ref.map(|doc| preferred_nav_doc(doc, position));
        let selected_profile = doc_ref
            .map(|doc| {
                let selected = preferred_nav_doc(doc, position);
                nav_candidate_profile(doc, selected, active_profile)
            })
            .unwrap_or(active_profile);
        let view = index_ref.map(|index| {
            let scope = input_scope_for_uri(index, workspace_ref, uri);
            ScopeView::new(index, scope, selected_profile)
        });
        let chain: Vec<String> = {
            let class = selected
                .and_then(|doc| doc.program.as_ref())
                .and_then(|program| enclosing_class(program, position));
            match class {
                Some(c) => match view.as_ref() {
                    Some(view) => view.ancestry_chain(&c),
                    None => vec![c],
                },
                None => Vec::new(),
            }
        };

        // 1. Class members: the current class, then each ancestor, in order.
        for class in &chain {
            if let Some(view) = view.as_ref() {
                for occs in view.index().by_name.values() {
                    if let Some(occ) = occs
                        .iter()
                        .find(|o| view.is_visible(o) && is_class_member_of(&o.symbol, class))
                        && seen.insert(occ.symbol.name.clone())
                    {
                        items.push(symbol_to_completion(&occ.symbol));
                    }
                }
            }
            if let Some(st) = selected.and_then(|doc| doc.symbol_table.as_ref()) {
                for s in st.get_all_symbols() {
                    if is_class_member_of(s, class) && seen.insert(s.name.clone()) {
                        items.push(symbol_to_completion(s));
                    }
                }
            }
        }

        // 2. Globals (classes, enums, typedefs, functions, globals, enum variants).
        if let Some(view) = view.as_ref() {
            for (name, occs) in &view.index().by_name {
                if let Some(occ) = occs
                    .iter()
                    .find(|o| view.is_visible(o) && o.symbol.parent.is_none())
                    && seen.insert(name.clone())
                {
                    items.push(symbol_to_completion(&occ.symbol));
                }
            }
        }
        if let Some(st) = selected.and_then(|doc| doc.symbol_table.as_ref()) {
            for s in st.get_all_symbols() {
                if s.parent.is_none() && seen.insert(s.name.clone()) {
                    items.push(symbol_to_completion(s));
                }
            }
        }

        // 3. Local variables/parameters of the enclosing method (span-scoped).
        if let Some(doc) = selected {
            for s in local_completion_symbols(doc, position) {
                if seen.insert(s.name.clone()) {
                    items.push(symbol_to_completion(s));
                }
            }
        }

        items
    }

    /// Completion inside `.layout` attributes: `style <partial>` offers style
    /// names from workspace `.styles` files; `scriptclass "<partial>` offers
    /// indexed classes.
    fn layout_completions(&self, uri: &str, position: Position) -> Vec<CompletionItem> {
        let Some(doc) = self.documents.get(uri) else {
            return Vec::new();
        };
        let Some(line) = doc.text.lines().nth(position.line as usize) else {
            return Vec::new();
        };
        let prefix: String = line.chars().take(position.character as usize).collect();
        let trimmed = prefix.trim_start();
        let mut split = trimmed.splitn(2, char::is_whitespace);
        let key = split.next().unwrap_or("");
        let rest = split.next().unwrap_or("").trim_start();
        if !matches!(key, "style" | "scriptclass") {
            return Vec::new();
        }
        let partial = rest.trim_start_matches('"');
        let partial_lower = partial.to_ascii_lowercase();
        let mut items = Vec::new();
        if key == "style" {
            let styles: Vec<String> = {
                let guard = self.workspace.read().unwrap();
                guard
                    .as_ref()
                    .map(|ws| ws.style_names.iter().cloned().collect())
                    .unwrap_or_default()
            };
            let mut styles = styles;
            styles.sort();
            for name in styles {
                if name.to_ascii_lowercase().starts_with(&partial_lower) {
                    items.push(CompletionItem {
                        label: name.clone(),
                        kind: Some(CompletionItemKind::ENUM_MEMBER),
                        detail: Some("style".to_string()),
                        ..Default::default()
                    });
                }
            }
        } else {
            let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
            let workspace_guard = self.workspace.read().unwrap();
            let workspace_ref = workspace_guard.as_ref();
            let index_guard = self.symbol_index.read().unwrap();
            if let Some(index) = index_guard.as_ref() {
                let scope = input_scope_for_uri(index, workspace_ref, uri);
                let view = ScopeView::new(index, scope, active_profile);
                let mut names: Vec<String> = Vec::new();
                for (name, occs) in &index.by_name {
                    if occs
                        .iter()
                        .any(|o| o.symbol.kind == SymbolKind::Class && view.is_visible(o))
                        && name.to_ascii_lowercase().starts_with(&partial_lower)
                    {
                        names.push(name.clone());
                    }
                }
                names.sort();
                names.dedup();
                for name in names {
                    items.push(CompletionItem {
                        label: name,
                        kind: Some(CompletionItemKind::CLASS),
                        detail: Some("scriptclass".to_string()),
                        ..Default::default()
                    });
                }
            }
        }
        items
    }

    /// Go-to-definition on a resolved `CreateWidgets("...")` path (→ layout
    /// file) or `FindAnyWidget("...")` widget name (→ widget in the bound layout).
    fn widget_reference_location(
        &self,
        doc: &DocumentData,
        position: Position,
        ws: Option<&Workspace>,
    ) -> Option<Location> {
        let line = position.line as usize + 1;
        let column = position.character as usize + 1;
        let reference = doc
            .widget_refs
            .iter()
            .find(|r| span_contains(&r.span, line, column))?;
        let ws = ws?;
        match reference.kind {
            WidgetRefKind::LayoutPath => {
                let path = ws.layout_index.file_path(&reference.value)?;
                let url = Url::from_file_path(path).ok()?;
                Some(Location {
                    uri: url,
                    range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                })
            }
            WidgetRefKind::WidgetName => {
                let layout = reference.layout.as_ref()?;
                let (path, info) = ws.layout_index.widget_location(layout, &reference.value)?;
                let url = Url::from_file_path(path).ok()?;
                Some(Location {
                    uri: url,
                    range: Range::new(
                        Position::new(info.line, info.start_col),
                        Position::new(info.line, info.end_col),
                    ),
                })
            }
        }
    }

    /// Go-to-definition inside `.layout` string/word attribute values:
    /// `scriptclass "X"` → class definition, `layout "..."` → template file,
    /// `style Name` → style declaration in `.styles`.
    fn layout_goto_definition(&self, uri: &str, position: Position) -> Option<Location> {
        let doc = self.documents.get(uri)?;
        let (key, value) = layout_attribute_value_at(&doc.text, position)?;
        match key.as_str() {
            "scriptclass" => {
                let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
                let workspace_guard = self.workspace.read().unwrap();
                let workspace_ref = workspace_guard.as_ref();
                let index_guard = self.symbol_index.read().unwrap();
                let index = index_guard.as_ref()?;
                let scope = input_scope_for_uri(index, workspace_ref, uri);
                let view = ScopeView::new(index, scope, active_profile);
                find_type_definition_location(&value, uri, &view)
            }
            "layout" => {
                let guard = self.workspace.read().unwrap();
                let ws = guard.as_ref()?;
                let path = ws.layout_index.file_path(&value)?;
                let url = Url::from_file_path(path).ok()?;
                Some(Location {
                    uri: url,
                    range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                })
            }
            "style" => {
                let guard = self.workspace.read().unwrap();
                let ws = guard.as_ref()?;
                let loc = ws.style_locations.get(&value)?;
                let url = Url::from_file_path(&loc.path).ok()?;
                let end_col = loc.col + value.chars().count() as u32;
                Some(Location {
                    uri: url,
                    range: Range::new(
                        Position::new(loc.line, loc.col),
                        Position::new(loc.line, end_col),
                    ),
                })
            }
            _ => None,
        }
    }

    /// Member access completion: `obj.` resolves `obj`'s type and offers its
    /// fields/methods (including inherited), instead of returning everything.
    fn member_completions(
        &self,
        uri: &str,
        doc: &DocumentData,
        index: Option<&SymbolIndex>,
        workspace: Option<&Workspace>,
        profile: u8,
        position: Position,
    ) -> Vec<CompletionItem> {
        let Some(program) = doc.program.as_ref() else {
            return Vec::new();
        };
        let Some((object_expr, partial)) = find_member_access_at(program, position) else {
            return Vec::new();
        };
        let Some(index) = index else {
            return Vec::new();
        };

        let scope = input_scope_for_uri(index, workspace, uri);
        let view = ScopeView::new(index, scope, profile);
        // Resolve the object expression's type (handles `obj.method().` chains).
        let enclosing = enclosing_class(program, position);
        let Some(type_name) = resolve_expr_type(object_expr, doc, &view, enclosing.as_deref())
        else {
            return Vec::new();
        };

        collect_members(&type_name, &view, doc, partial)
    }

    fn get_hover_traced(
        &self,
        uri: &str,
        position: Position,
    ) -> (Option<Hover>, HoverTrace) {
        let Some(doc) = self.documents.get(uri) else {
            return (None, HoverTrace::miss("document", "document_not_open", None));
        };
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let mut preferred_trace: Option<HoverTrace> = None;
        let lenient = self.lenient_member_scope.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let index_ref = index_guard.as_ref();
        for candidate in nav_doc_variants(&doc, position) {
            let profile = nav_candidate_profile(&doc, candidate, active_profile);
            let (hover, trace) = Self::get_hover_traced_in_doc(
                uri,
                candidate,
                position,
                index_ref,
                workspace_ref,
                profile,
                lenient,
            );
            if hover.is_some() {
                return (hover, trace);
            }
            if preferred_trace.is_none() {
                preferred_trace = Some(trace);
            }
        }
        (
            None,
            preferred_trace
                .unwrap_or_else(|| HoverTrace::miss("document", "document_not_open", None)),
        )
    }

    fn get_hover_traced_in_doc(
        uri: &str,
        doc: &DocumentData,
        position: Position,
        index: Option<&SymbolIndex>,
        workspace: Option<&Workspace>,
        profile: u8,
        lenient: bool,
    ) -> (Option<Hover>, HoverTrace) {
        let Some(symbol_name) = find_symbol_at_position(&doc.text, position) else {
            return (
                None,
                HoverTrace::miss("symbol", "position_out_of_bounds_or_not_identifier", None),
            );
        };
        let view = index.map(|idx| {
            let scope = input_scope_for_uri(idx, workspace, uri);
            ScopeView::new(idx, scope, profile)
        });

        // 1. Member access (`obj.name`): resolve via the OBJECT's type.
        if let Some(program) = doc.program.as_ref()
            && let Some((object_expr, member)) = find_member_access_at(program, position)
        {
            let Some(view) = view.as_ref() else {
                return (None, HoverTrace::miss("member_access", "index_not_ready", Some(&member)));
            };
            let enclosing = enclosing_class(program, position);
            let is_super = matches!(object_expr, Expression::Super(_));
            let Some(type_name) =
                resolve_expr_type(object_expr, &doc, view, enclosing.as_deref())
            else {
                return (
                    None,
                    HoverTrace::miss("member_access", "member_object_type_unresolved", Some(&member)),
                );
            };
            if is_super {
                if let Some(occ) =
                    find_member_in_hierarchy_skip_uri(&type_name, member, view, uri)
                {
                    return (
                        Some(hover_for_indexed_symbol(
                            occ,
                            Some(&type_name),
                            Some(view),
                            uri,
                            &doc.text,
                        )),
                        HoverTrace::hit("member_access_super", member).with_type(&type_name),
                    );
                }
                return (
                    None,
                    HoverTrace::miss("member_access_super", "super_member_not_found", Some(member))
                        .with_type(&type_name),
                );
            }
            let object_type =
                resolve_expr_type_ref(object_expr, &doc, view, enclosing.as_deref());
            if let Some(symbol_table) = doc.symbol_table.as_ref()
                && let Some(symbol) = symbol_table.lookup_in_class(&type_name, member)
            {
                let display = match object_type.as_ref() {
                    Some(receiver) => substituted_member_symbol(symbol, receiver, &doc, view),
                    None => symbol.clone(),
                };
                return (
                    Some(hover_for_current_doc_symbol(
                        &display,
                        Some(&type_name),
                        Some(view),
                        uri,
                        &doc.text,
                    )),
                    HoverTrace::hit("member_access_doc", member).with_type(&type_name),
                );
            }
            if let Some(occ) = find_member_in_hierarchy(&type_name, member, view) {
                let display = match object_type.as_ref() {
                    Some(receiver) => {
                        substituted_member_symbol(&occ.symbol, receiver, &doc, view)
                    }
                    None => occ.symbol.clone(),
                };
                return (
                    Some(hover_for_symbol_source(
                        &display,
                        &occ.uri,
                        Some(&type_name),
                        Some(view),
                        uri,
                        &doc.text,
                    )),
                    HoverTrace::hit("member_access_index", member).with_type(&type_name),
                );
            }
            return (
                None,
                HoverTrace::miss("member_access", "member_not_found", Some(member))
                    .with_type(&type_name),
            );
        }

        // Syntactically a member access (`obj.member`) but the AST walk found
        // nothing — typically the line is inside an inactive `#ifdef` branch.
        // Do not fall back to a same-named global symbol (misleading hover).
        if find_member_context(&doc.text, position).is_some() {
            return (
                None,
                HoverTrace::miss(
                    "syntactic_member",
                    "inactive_ifdef_or_no_member_ast",
                    Some(&symbol_name),
                ),
            );
        }

        // 1.5. Cursor on a `modded class X` declaration name: hover the origin.
        if let Some(program) = doc.program.as_ref()
            && let Some(name) = class_name_at(program, position, &symbol_name)
            && is_modded_class_doc(&name, &doc)
        {
            let Some(view) = view.as_ref() else {
                return (None, HoverTrace::miss("modded_class_origin", "index_not_ready", Some(&name)));
            };
            let best = view
                .lookup(&name)
                .into_iter()
                .find(|m| m.symbol.kind == SymbolKind::Class && !is_modded(&m.symbol));
            if let Some(m) = best {
                return (
                    Some(hover_for_indexed_symbol(m, None, None, uri, &doc.text)),
                    HoverTrace::hit("modded_class_origin", &name),
                );
            }
            return (
                None,
                HoverTrace::miss("modded_class_origin", "origin_not_found", Some(&name)),
            );
        }

        // 2. Bare identifier: the enclosing class (and ancestors), then globals.
        if let Some(class) = doc
            .program
            .as_ref()
            .and_then(|p| enclosing_class(p, position))
        {
            if let Some(symbol_table) = doc.symbol_table.as_ref()
                && let Some(symbol) = symbol_table.lookup_in_class(&class, &symbol_name)
            {
                return (
                    Some(hover_for_current_doc_symbol(
                        symbol,
                        Some(&class),
                        view.as_ref(),
                        uri,
                        &doc.text,
                    )),
                    HoverTrace::hit("class_member_doc", &symbol_name),
                );
            }
            if let Some(view) = view.as_ref()
                && let Some(occ) = find_member_in_hierarchy(&class, &symbol_name, view)
            {
                return (
                    Some(hover_for_indexed_symbol(
                        occ,
                        Some(&class),
                        Some(view),
                        uri,
                        &doc.text,
                    )),
                    HoverTrace::hit("class_member_index", &symbol_name),
                );
            }
        }

        // 3. Local symbol table.
        if let Some(symbol_table) = doc.symbol_table.as_ref()
            && let Some(symbol) = symbol_table.lookup(&symbol_name)
        {
            return (
                Some(hover_for_current_doc_symbol(
                    symbol,
                    None,
                    None,
                    uri,
                    &doc.text,
                )),
                HoverTrace::hit("local", &symbol_name),
            );
        }

        // 4. Cross-file: a global symbol; in lenient mode, also a same-named
        //    member of another class.
        let Some(view) = view.as_ref() else {
            return (None, HoverTrace::miss("global", "index_not_ready", Some(&symbol_name)));
        };
        let matches = view.lookup(&symbol_name);
        let best = matches
            .iter()
            .copied()
            .find(|m| is_definition_kind(&m.symbol.kind))
            .or_else(|| if lenient { matches.first().copied() } else { None });
        if let Some(m) = best {
            return (
                Some(hover_for_indexed_symbol(m, None, None, uri, &doc.text)),
                HoverTrace::hit("global", &symbol_name),
            );
        }
        (
            None,
            HoverTrace::miss("global", "global_not_found", Some(&symbol_name)),
        )
    }

    fn get_document_symbols(&self, uri: &str) -> Vec<DocumentSymbol> {
        let Some(doc) = self.documents.get(uri) else {
            return Vec::new();
        };
        document_symbols_for_doc(&doc)
    }
}

fn symbol_range_key(symbol: &DocumentSymbol) -> (u32, u32, u32, u32) {
    (
        symbol.range.start.line,
        symbol.range.start.character,
        symbol.range.end.line,
        symbol.range.end.character,
    )
}

fn merge_child_document_symbols(target: &mut Vec<DocumentSymbol>, extra: &[DocumentSymbol]) {
    for child in extra {
        if let Some(existing) = target.iter_mut().find(|sym| {
            sym.name == child.name && symbol_range_key(sym) == symbol_range_key(child)
        }) {
            if let Some(children) = &child.children {
                let mut combined = existing.children.clone().unwrap_or_default();
                merge_child_document_symbols(&mut combined, children);
                existing.children = Some(combined);
            }
        } else {
            target.push(child.clone());
        }
    }
}

/// Document outline symbols merged from the active and alternate-profile ASTs
/// (common declarations deduplicated; branch-only ones appended after active).
fn document_symbols_for_doc(doc: &DocumentData) -> Vec<DocumentSymbol> {
    let mut symbols = doc
        .program
        .as_ref()
        .map(document_symbols_from_program)
        .unwrap_or_default();
    let Some(alt) = doc.alternate.as_deref() else {
        return symbols;
    };
    let Some(program) = alt.program.as_ref() else {
        return symbols;
    };
    for alt_symbol in document_symbols_from_program(program) {
        let existing = symbols.iter_mut().find(|sym| {
            sym.name == alt_symbol.name
                && sym.kind == alt_symbol.kind
                && (symbol_range_key(sym) == symbol_range_key(&alt_symbol)
                    || sym.kind == tower_lsp::lsp_types::SymbolKind::CLASS)
        });
        if let Some(existing) = existing {
            if let Some(alt_children) = &alt_symbol.children {
                let mut combined = existing.children.clone().unwrap_or_default();
                merge_child_document_symbols(&mut combined, alt_children);
                existing.children = Some(combined);
            }
        } else {
            symbols.push(alt_symbol);
        }
    }
    symbols
}

/// Folding ranges for class declarations in `program`.
fn class_folding_ranges(program: &Program) -> Vec<FoldingRange> {
    let mut ranges = Vec::new();
    for declaration in &program.declarations {
        if let Declaration::Class(class) = declaration {
            ranges.push(FoldingRange {
                start_line: (class.span.start.line - 1) as u32,
                start_character: Some((class.span.start.column - 1) as u32),
                end_line: (class.span.end.line - 1) as u32,
                end_character: Some((class.span.end.column - 1) as u32),
                kind: Some(FoldingRangeKind::Region),
                collapsed_text: None,
            });
        }
    }
    ranges
}

/// Folding ranges merged from active and alternate-profile class declarations
/// (deduplicated by start/end coordinates).
fn folding_ranges_for_doc(doc: &DocumentData) -> Vec<FoldingRange> {
    let mut ranges: Vec<FoldingRange> = Vec::new();
    let mut seen: HashSet<(u32, Option<u32>, u32, Option<u32>)> = HashSet::new();
    let programs = doc
        .program
        .as_ref()
        .into_iter()
        .chain(doc.alternate.as_deref().and_then(|alt| alt.program.as_ref()));
    for program in programs {
        for range in class_folding_ranges(program) {
            let key = (
                range.start_line,
                range.start_character,
                range.end_line,
                range.end_character,
            );
            if seen.insert(key) {
                ranges.push(range);
            }
        }
    }
    ranges
}

/// Raw semantic tokens `(line, col, len, type_index)` merged from the active
/// and alternate-profile symbol tables (deduplicated and sorted).
fn raw_semantic_tokens_for_doc(doc: &DocumentData) -> Option<Vec<(u32, u32, u32, u32)>> {
    let alt = doc.alternate.as_deref();
    let alt_has_table = alt.is_some_and(|alt| alt.symbol_table.is_some());
    if doc.symbol_table.is_none() && !alt_has_table {
        return None;
    }
    let mut raw: Vec<(u32, u32, u32, u32)> = Vec::new();
    let mut seen: HashSet<(u32, u32, u32, u32)> = HashSet::new();
    for source in std::iter::once(doc).chain(alt.into_iter()) {
        let Some(st) = source.symbol_table.as_ref() else {
            continue;
        };
        for s in st.get_all_symbols() {
            let type_index = match s.kind {
                SymbolKind::Class => 0,
                SymbolKind::Enum => 1,
                SymbolKind::Function => 2,
                SymbolKind::Method => 3,
                SymbolKind::Field => 4,
                SymbolKind::Variable => 5,
                SymbolKind::Parameter => 6,
                SymbolKind::EnumVariant => 7,
            };
            let Some((line, col)) = find_name_position(&source.text, &s.span, &s.name) else {
                continue;
            };
            let token = (line, col, s.name.chars().count() as u32, type_index);
            if seen.insert(token) {
                raw.push(token);
            }
        }
    }
    raw.sort_by_key(|&(line, col, _, _)| (line, col));
    Some(raw)
}

fn inlay_hint_label_key(label: &InlayHintLabel) -> String {
    match label {
        InlayHintLabel::String(text) => text.clone(),
        InlayHintLabel::LabelParts(parts) => {
            let mut text = String::new();
            for part in parts {
                text.push_str(&part.value);
            }
            text
        }
    }
}

/// Inlay hints merged from active and alternate-profile ASTs (deduplicated by
/// position and label).
fn inlay_hints_for_doc(
    uri: &str,
    doc: &DocumentData,
    workspace: Option<&Workspace>,
    index: Option<&SymbolIndex>,
    range: Range,
    active_profile: u8,
) -> Option<Vec<InlayHint>> {
    let alt = doc.alternate.as_deref();
    let any_program = doc.program.is_some()
        || alt.is_some_and(|alt| alt.program.is_some());
    if !any_program {
        return None;
    }
    let mut hints: Vec<InlayHint> = Vec::new();
    let mut seen: HashSet<((u32, u32), String)> = HashSet::new();
    let sources: Vec<(&DocumentData, u8)> = std::iter::once((doc, active_profile))
        .chain(alt.map(|alt| (alt, opposite_profile_mask(active_profile))))
        .collect();
    for (source, profile) in sources {
        let Some(program) = source.program.as_ref() else {
            continue;
        };
        let view = index.map(|idx| {
            let scope = input_scope_for_uri(idx, workspace, uri);
            ScopeView::new(idx, scope, profile)
        });
        for hint in document_inlay_hints(source, program, view.as_ref(), range) {
            let key = (
                (hint.position.line, hint.position.character),
                inlay_hint_label_key(&hint.label),
            );
            if seen.insert(key) {
                hints.push(hint);
            }
        }
    }
    Some(hints)
}

fn document_symbols_from_program(program: &Program) -> Vec<DocumentSymbol> {
    let mut symbols = Vec::new();
    for declaration in &program.declarations {
        match declaration {
            Declaration::Class(class) => {
                symbols.push(class_to_document_symbol(class));
            }
            Declaration::Enum(enum_decl) => {
                #[allow(deprecated)]
                symbols.push(DocumentSymbol {
                    name: enum_decl.name.clone(),
                    detail: None,
                    kind: tower_lsp::lsp_types::SymbolKind::ENUM,
                    tags: None,
                    deprecated: None,
                    range: span_to_range(&enum_decl.span),
                    selection_range: span_to_range(&enum_decl.name_span),
                    children: Some(
                        enum_decl
                            .variants
                            .iter()
                            .map(|v| {
                                #[allow(deprecated)]
                                DocumentSymbol {
                                    name: v.name.clone(),
                                    detail: v.value.map(|val| val.to_string()),
                                    kind: tower_lsp::lsp_types::SymbolKind::ENUM_MEMBER,
                                    tags: None,
                                    deprecated: None,
                                    range: span_to_range(&v.span),
                                    selection_range: span_to_range(&v.name_span),
                                    children: None,
                                }
                            })
                            .collect(),
                    ),
                });
            }
            Declaration::Function(function) => {
                #[allow(deprecated)]
                symbols.push(DocumentSymbol {
                    name: function.name.clone(),
                    detail: Some(format!("{:?}", function.return_type)),
                    kind: tower_lsp::lsp_types::SymbolKind::FUNCTION,
                    tags: None,
                    deprecated: None,
                    range: span_to_range(&function.span),
                    selection_range: span_to_range(&function.name_span),
                    children: None,
                });
            }
            _ => {}
        }
    }
    symbols
}

fn class_to_document_symbol(class: &Class) -> DocumentSymbol {
    let mut children = Vec::new();

    // Add fields
    for field in &class.fields {
        #[allow(deprecated)]
        children.push(DocumentSymbol {
            name: field.name.clone(),
            detail: Some(format!("{:?}", field.type_ref)),
            kind: tower_lsp::lsp_types::SymbolKind::FIELD,
            tags: None,
            deprecated: None,
            range: span_to_range(&field.span),
            selection_range: span_to_range(&field.name_span),
            children: None,
        });
    }

    // Add methods
    for method in &class.methods {
        #[allow(deprecated)]
        children.push(DocumentSymbol {
            name: method.name.clone(),
            detail: Some(format!("{:?}", method.return_type)),
            kind: tower_lsp::lsp_types::SymbolKind::METHOD,
            tags: None,
            deprecated: None,
            range: span_to_range(&method.span),
            selection_range: span_to_range(&method.name_span),
            children: None,
        });
    }

    #[allow(deprecated)]
    DocumentSymbol {
        name: class.name.clone(),
        detail: class.extends.as_ref().map(|e| format!("extends {}", e)),
        kind: tower_lsp::lsp_types::SymbolKind::CLASS,
        tags: None,
        deprecated: None,
        range: span_to_range(&class.span),
        selection_range: span_to_range(&class.name_span),
        children: Some(children),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SymbolScopeFilter {
    All,
    Root,
    Deps,
}

#[derive(Debug, Clone)]
struct WorkspaceSymbolQuery {
    query: String,
    scope: SymbolScopeFilter,
    class: Option<String>,
    container: Option<String>,
    module: Option<String>,
    exact: bool,
    kind: Option<SymbolKind>,
    limit: usize,
}

impl WorkspaceSymbolQuery {
    fn default_search(query: impl Into<String>) -> Self {
        WorkspaceSymbolQuery {
            query: query.into(),
            scope: SymbolScopeFilter::All,
            class: None,
            container: None,
            module: None,
            exact: false,
            kind: None,
            limit: WORKSPACE_SYMBOL_LIMIT,
        }
    }
}

#[derive(Debug)]
struct WorkspaceSymbolEntry {
    info: SymbolInformation,
    origin: &'static str,
    module: String,
    relation: Option<&'static str>,
    declaration: Option<&'static str>,
    depth: usize,
}

struct WorkspaceSymbolResult {
    entries: Vec<WorkspaceSymbolEntry>,
    hint: Option<String>,
}

#[derive(Debug, Clone)]
struct WorkspaceSymbolSite {
    origin: &'static str,
    module: String,
    module_key: Option<String>,
}

struct WorkspaceSymbolClassifier<'a> {
    index: &'a SymbolIndex,
    workspace: Option<&'a Workspace>,
    sites: HashMap<String, WorkspaceSymbolSite>,
}

impl<'a> WorkspaceSymbolClassifier<'a> {
    fn new(index: &'a SymbolIndex, workspace: Option<&'a Workspace>) -> Self {
        WorkspaceSymbolClassifier {
            index,
            workspace,
            sites: HashMap::new(),
        }
    }

    fn site(&mut self, uri: &str) -> WorkspaceSymbolSite {
        if let Some(site) = self.sites.get(uri) {
            return site.clone();
        }
        let site = workspace_symbol_site(self.index, self.workspace, uri);
        self.sites.insert(uri.to_string(), site.clone());
        site
    }
}

fn workspace_symbol_dependency_roots<'a>(
    index: &'a SymbolIndex,
    workspace: Option<&'a Workspace>,
) -> &'a [PathBuf] {
    match workspace {
        Some(ws) => ws.dependency_roots.as_slice(),
        None => index.dependency_roots(),
    }
}

fn first_relative_dir_component(rel: &Path) -> Option<String> {
    let parent = rel.parent()?;
    parent.components().find_map(|component| match component {
        std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
        _ => None,
    })
}

fn dependency_fallback_module_name(
    roots: &[PathBuf],
    path: Option<&Path>,
    module_key: Option<&Path>,
) -> String {
    let base = module_key.or(path);
    if let Some(base) = base {
        for root in roots {
            if let Ok(rel) = base.strip_prefix(root) {
                if let Some(first) = first_relative_dir_component(&rel) {
                    return first;
                }
                if let Some(name) = root.file_name() {
                    return name.to_string_lossy().into_owned();
                }
            }
        }
        if let Some(name) = base.parent().and_then(|dir| dir.file_name()) {
            return name.to_string_lossy().into_owned();
        }
    }
    "unknown".to_string()
}

fn project_fallback_module_name(module_key: Option<&str>) -> String {
    module_key
        .and_then(|key| Path::new(key).parent())
        .and_then(|dir| dir.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".to_string())
}

fn workspace_symbol_site(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    uri: &str,
) -> WorkspaceSymbolSite {
    let path = uri_path_buf(uri);
    let module_key = module_key_for_uri(index, workspace, uri);
    let is_dep = match workspace {
        Some(ws) => {
            path.as_deref().is_some_and(|p| ws.is_dependency_path(p))
                || module_key
                    .as_deref()
                    .is_some_and(|key| ws.is_dependency_path(Path::new(key)))
        }
        None => index.is_dependency_uri(uri),
    };
    let roots = workspace_symbol_dependency_roots(index, workspace);
    let module = match workspace {
        Some(ws) => match module_key.as_deref() {
            Some(key) => ws.module_display_name(key),
            None if is_dep => dependency_fallback_module_name(roots, path.as_deref(), None),
            None => project_fallback_module_name(None),
        },
        None => match module_key.as_deref() {
            Some(key) if is_dep => {
                dependency_fallback_module_name(roots, path.as_deref(), Some(Path::new(key)))
            }
            Some(key) => project_fallback_module_name(Some(key)),
            None if is_dep => dependency_fallback_module_name(roots, path.as_deref(), None),
            None => project_fallback_module_name(None),
        },
    };
    let origin = if is_dep { "dep" } else { "project" };
    WorkspaceSymbolSite {
        origin,
        module,
        module_key,
    }
}

fn workspace_symbol_module_key_matches(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    module_key: &str,
    filter: &str,
) -> bool {
    let wanted = filter.trim();
    if wanted.is_empty() {
        return true;
    }
    if let Some(ws) = workspace
        && ws.module_matches_name(module_key, wanted)
    {
        return true;
    }
    let module_path = Path::new(module_key);
    let roots = workspace_symbol_dependency_roots(index, workspace);
    let is_dep = match workspace {
        Some(ws) => ws.is_dependency_path(module_path),
        None => roots.iter().any(|root| module_path.starts_with(root)),
    };
    let display = match workspace {
        Some(ws) => ws.module_display_name(module_key),
        None if is_dep => dependency_fallback_module_name(roots, None, Some(module_path)),
        None => project_fallback_module_name(Some(module_key)),
    };
    let wanted_lower = wanted.to_lowercase();
    if display.to_lowercase() == wanted_lower {
        return true;
    }
    module_path
        .parent()
        .and_then(|dir| dir.file_name())
        .is_some_and(|name| name.to_string_lossy().to_lowercase() == wanted_lower)
}

fn workspace_symbol_site_module_matches(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    site: &WorkspaceSymbolSite,
    uri: &str,
    filter: &str,
) -> bool {
    let wanted = filter.trim();
    if wanted.is_empty() {
        return true;
    }
    if let Some(key) = site.module_key.as_deref()
        && workspace_symbol_module_key_matches(index, workspace, key, wanted)
    {
        return true;
    }
    let wanted_lower = wanted.to_lowercase();
    if site.module.to_lowercase() == wanted_lower {
        return true;
    }
    if site.module_key.is_none()
        && let Some(path) = uri_path_buf(uri)
        && let Some(dir_name) = path.parent().and_then(|dir| dir.file_name())
        && dir_name.to_string_lossy().to_lowercase() == wanted_lower
    {
        return true;
    }
    false
}

fn workspace_symbol_match_quality(name_lower: &str, query_lower: &str) -> Option<u8> {
    if query_lower.is_empty() {
        return Some(2);
    }
    if name_lower == query_lower {
        Some(0)
    } else if name_lower.starts_with(query_lower) {
        Some(1)
    } else if name_lower.contains(query_lower) {
        Some(2)
    } else {
        None
    }
}

fn workspace_symbol_origin_rank(origin: &str) -> u8 {
    if origin == "project" { 0 } else { 1 }
}

fn workspace_symbol_scope_matches(scope: SymbolScopeFilter, origin_rank: u8) -> bool {
    match scope {
        SymbolScopeFilter::All => true,
        SymbolScopeFilter::Root => origin_rank == 0,
        SymbolScopeFilter::Deps => origin_rank == 1,
    }
}

fn build_workspace_symbol_entry(
    index: &SymbolIndex,
    occ: &IndexedSymbol,
    site: WorkspaceSymbolSite,
    relation: Option<&'static str>,
    declaration: Option<&'static str>,
    depth: usize,
) -> Option<(WorkspaceSymbolEntry, String)> {
    let sym = &occ.symbol;
    let Ok(url) = Url::parse(&occ.uri) else {
        return None;
    };
    let range_span = index
        .name_span_for_symbol(&occ.uri, sym)
        .unwrap_or_else(|| sym.span.clone());
    #[allow(deprecated)]
    let info = SymbolInformation {
        name: sym.name.clone(),
        kind: semantic_kind_to_lsp(&sym.kind),
        tags: None,
        deprecated: None,
        location: Location {
            uri: url,
            range: span_to_range(&range_span),
        },
        container_name: sym.parent.clone(),
    };
    let entry = WorkspaceSymbolEntry {
        info,
        origin: site.origin,
        module: site.module,
        relation,
        declaration,
        depth,
    };
    Some((entry, sym.name.to_lowercase()))
}

fn workspace_symbol_global_entries(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    scope: &ModuleScope,
    profile: u8,
    query: &WorkspaceSymbolQuery,
    classifier: &mut WorkspaceSymbolClassifier,
) -> Vec<WorkspaceSymbolEntry> {
    let query_lower = query.query.trim().to_lowercase();
    if query.exact && query_lower.is_empty() {
        return Vec::new();
    }
    let container_lower = query
        .container
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_lowercase);
    let module_filter = query
        .module
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let mut seen: HashSet<(String, usize, usize, String)> = HashSet::new();
    let mut ranked: Vec<(u8, u8, String, WorkspaceSymbolEntry)> = Vec::new();
    for (name, occs) in &index.by_name {
        let Some(quality) = workspace_symbol_match_quality(&name.to_lowercase(), &query_lower)
        else {
            continue;
        };
        if query.exact && quality != 0 {
            continue;
        }
        for occ in occs {
            let sym = &occ.symbol;
            if matches!(sym.kind, SymbolKind::Parameter) {
                continue;
            }
            // Enum variants are indexed both as `Enum.Variant` and as the
            // C++-style global `EnumVariant`; keep only the dotted form.
            if sym.kind == SymbolKind::EnumVariant && sym.parent.is_none() {
                continue;
            }
            if let Some(kind) = &query.kind
                && sym.kind != *kind
            {
                continue;
            }
            if let Some(container_lower) = container_lower.as_deref()
                && !sym
                    .parent
                    .as_deref()
                    .is_some_and(|parent| parent.to_lowercase() == container_lower)
            {
                continue;
            }
            if !index.symbol_visible(occ, scope, profile) {
                continue;
            }
            let site = classifier.site(&occ.uri);
            let origin_rank = workspace_symbol_origin_rank(site.origin);
            if !workspace_symbol_scope_matches(query.scope, origin_rank) {
                continue;
            }
            if let Some(filter) = module_filter
                && !workspace_symbol_site_module_matches(
                    index,
                    workspace,
                    &site,
                    &occ.uri,
                    filter,
                )
            {
                continue;
            }
            if !seen.insert((
                occ.uri.clone(),
                sym.span.start.offset,
                sym.span.end.offset,
                name.clone(),
            )) {
                continue;
            }
            let Some((entry, lower)) =
                build_workspace_symbol_entry(index, occ, site, None, None, 0)
            else {
                continue;
            };
            ranked.push((quality, origin_rank, lower, entry));
        }
    }
    ranked.sort_by(|a, b| {
        (
            a.0,
            a.1,
            a.2.as_str(),
            a.3.info.name.as_str(),
            a.3.info.location.uri.as_str(),
            a.3.info.location.range.start.line,
            a.3.info.location.range.start.character,
        )
            .cmp(&(
                b.0,
                b.1,
                b.2.as_str(),
                b.3.info.name.as_str(),
                b.3.info.location.uri.as_str(),
                b.3.info.location.range.start.line,
                b.3.info.location.range.start.character,
            ))
    });
    ranked
        .into_iter()
        .take(query.limit)
        .map(|row| row.3)
        .collect()
}

fn workspace_symbol_hierarchy_search(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    global_scope: &ModuleScope,
    profile: u8,
    query: &WorkspaceSymbolQuery,
    class_part: &str,
    member_query: &str,
    classifier: &mut WorkspaceSymbolClassifier,
) -> WorkspaceSymbolResult {
    if query.exact && member_query.trim().is_empty() {
        return WorkspaceSymbolResult {
            entries: Vec::new(),
            hint: None,
        };
    }
    let module_filter = query
        .module
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(canonical) = index.resolve_class_name_in_scope(class_part, global_scope, profile)
    else {
        return WorkspaceSymbolResult {
            entries: Vec::new(),
            hint: Some(workspace_symbol_class_not_found_hint(
                class_part.trim(),
                module_filter,
            )),
        };
    };
    let declaring_modules = index.class_declaring_modules(&canonical, global_scope, profile);
    let module_scopes: Vec<ModuleScope> = if declaring_modules.is_empty() {
        if module_filter.is_some() {
            return WorkspaceSymbolResult {
                entries: Vec::new(),
                hint: Some(workspace_symbol_class_not_found_hint(
                    &canonical,
                    module_filter,
                )),
            };
        }
        vec![global_scope.clone()]
    } else {
        let mut selected = Vec::new();
        for module in declaring_modules {
            if let Some(filter) = module_filter
                && !workspace_symbol_module_key_matches(index, workspace, &module, filter)
            {
                continue;
            }
            selected.push(module);
        }
        if selected.is_empty() {
            return WorkspaceSymbolResult {
                entries: Vec::new(),
                hint: Some(workspace_symbol_class_not_found_hint(
                    &canonical,
                    module_filter,
                )),
            };
        }
        selected
            .into_iter()
            .map(|module| match workspace {
                Some(ws) => ws.symbol_query_scope_for_module(&module),
                None => global_scope.clone(),
            })
            .collect()
    };
    let mut unique_scopes: Vec<ModuleScope> = Vec::new();
    for scope in module_scopes {
        if !unique_scopes.iter().any(|existing| existing == &scope) {
            unique_scopes.push(scope);
        }
    }
    let member_lower = member_query.trim().to_lowercase();
    let mut seen: HashSet<(String, usize, usize, String, Option<String>)> = HashSet::new();
    let mut ranked: Vec<(u8, usize, u8, u8, String, WorkspaceSymbolEntry)> = Vec::new();
    for scope in &unique_scopes {
        for hit in index.class_member_hierarchy_hits(&canonical, scope, profile) {
            let sym = &hit.occ.symbol;
            let Some(quality) = workspace_symbol_match_quality(&sym.name.to_lowercase(), &member_lower)
            else {
                continue;
            };
            if query.exact && !member_lower.is_empty() && quality != 0 {
                continue;
            }
            if let Some(kind) = &query.kind
                && sym.kind != *kind
            {
                continue;
            }
            let site = classifier.site(&hit.occ.uri);
            let origin_rank = workspace_symbol_origin_rank(site.origin);
            if !workspace_symbol_scope_matches(query.scope, origin_rank) {
                continue;
            }
            if let Some(filter) = module_filter
                && !workspace_symbol_site_module_matches(
                    index,
                    workspace,
                    &site,
                    &hit.occ.uri,
                    filter,
                )
            {
                continue;
            }
            if !seen.insert((
                hit.occ.uri.clone(),
                sym.span.start.offset,
                sym.span.end.offset,
                sym.name.clone(),
                sym.parent.clone(),
            )) {
                continue;
            }
            let relation = match hit.relation {
                MemberRelation::Origin => "origin",
                MemberRelation::Parent => "parent",
            };
            let declaration = match hit.declaration {
                DeclarationKind::Inherit => "inherit",
                DeclarationKind::Modded => "modded",
            };
            let declaration_rank = match hit.declaration {
                DeclarationKind::Inherit => 0u8,
                DeclarationKind::Modded => 1u8,
            };
            let Some((entry, lower)) =
                build_workspace_symbol_entry(
                    index,
                    &hit.occ,
                    site,
                    Some(relation),
                    Some(declaration),
                    hit.depth,
                )
            else {
                continue;
            };
            ranked.push((
                quality,
                hit.depth,
                declaration_rank,
                origin_rank,
                lower,
                entry,
            ));
        }
    }
    ranked.sort_by(|a, b| {
        (
            a.0,
            a.1,
            a.2,
            a.3,
            a.4.as_str(),
            a.5.info.name.as_str(),
            a.5.info.location.uri.as_str(),
            a.5.info.location.range.start.line,
            a.5.info.location.range.start.character,
        )
            .cmp(&(
                b.0,
                b.1,
                b.2,
                b.3,
                b.4.as_str(),
                b.5.info.name.as_str(),
                b.5.info.location.uri.as_str(),
                b.5.info.location.range.start.line,
                b.5.info.location.range.start.character,
            ))
    });
    let entries: Vec<WorkspaceSymbolEntry> = ranked
        .into_iter()
        .take(query.limit)
        .map(|row| row.5)
        .collect();
    let hint = if entries.is_empty() {
        Some(workspace_symbol_member_not_found_hint(
            &canonical,
            member_query,
        ))
    } else {
        None
    };
    WorkspaceSymbolResult { entries, hint }
}

fn workspace_symbol_search(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    profile: u8,
    query: &WorkspaceSymbolQuery,
) -> WorkspaceSymbolResult {
    let scope = match workspace {
        Some(ws) => ws.global_scope(),
        None => index.global_scope(),
    };
    let query_text = query.query.trim();
    if query.exact && query_text.is_empty() {
        return WorkspaceSymbolResult {
            entries: Vec::new(),
            hint: None,
        };
    }
    let class_field = query
        .class
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let container_field = query
        .container
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let mut classifier = WorkspaceSymbolClassifier::new(index, workspace);
    let class_qualified =
        class_field.is_some() || (container_field.is_none() && query_text.contains('.'));
    if !class_qualified {
        let entries = workspace_symbol_global_entries(
            index,
            workspace,
            &scope,
            profile,
            query,
            &mut classifier,
        );
        return WorkspaceSymbolResult {
            entries,
            hint: None,
        };
    }
    let (class_part, member_query) = if let Some(class_name) = class_field {
        match query_text.split_once('.') {
            Some((_, member_part)) => (class_name.to_string(), member_part.trim().to_string()),
            None => (class_name.to_string(), query_text.to_string()),
        }
    } else {
        match query_text.split_once('.') {
            Some((class_part, member_part)) => {
                (class_part.trim().to_string(), member_part.trim().to_string())
            }
            None => (String::new(), query_text.to_string()),
        }
    };
    // Dotted queries without an explicit `--class` may name an enum variant
    // (`Enum.Variant`). When the class-qualified resolver finds no class, fall
    // back to a global search on the full dotted string (standard + custom
    // commands); explicit `--class` never falls back.
    if class_field.is_none()
        && container_field.is_none()
        && index
            .resolve_class_name_in_scope(&class_part, &scope, profile)
            .is_none()
    {
        let entries = workspace_symbol_global_entries(
            index,
            workspace,
            &scope,
            profile,
            query,
            &mut classifier,
        );
        if !entries.is_empty() {
            return WorkspaceSymbolResult {
                entries,
                hint: None,
            };
        }
    }
    workspace_symbol_hierarchy_search(
        index,
        workspace,
        &scope,
        profile,
        query,
        &class_part,
        &member_query,
        &mut classifier,
    )
}

fn workspace_symbols(index: &SymbolIndex, query: &str) -> Vec<SymbolInformation> {
    let query = WorkspaceSymbolQuery::default_search(query);
    workspace_symbol_search(index, None, PROFILE_BOTH, &query)
        .entries
        .into_iter()
        .map(|entry| entry.info)
        .collect()
}

fn workspace_symbol_class_not_found_hint(
    class_name: &str,
    module_filter: Option<&str>,
) -> String {
    match module_filter {
        Some(module) => {
            format!("Класс '{class_name}' не найден в выбранном scope/module '{module}'.")
        }
        None => format!("Класс '{class_name}' не найден в выбранном scope/module."),
    }
}

fn workspace_symbol_member_not_found_hint(class_name: &str, member_query: &str) -> String {
    let member_trimmed = member_query.trim();
    let member = if member_trimmed.is_empty() {
        "<Member>"
    } else {
        member_trimmed
    };
    if class_name.eq_ignore_ascii_case("Class") {
        format!(
            "{member} не объявлен в Class (включая modded Class). Для глобального поиска: symbols {member} --exact [--scope root|deps]; для точного класса: symbols {member} --container <ClassName>; для override-семейства: implementation."
        )
    } else {
        format!(
            "{member} не объявлен в {class_name} (включая modded {class_name} и предков). Для глобального поиска: symbols {member} --exact [--scope root|deps]; для точного класса: symbols {member} --container {class_name}; для override-семейства: implementation."
        )
    }
}

fn parse_workspace_symbol_string_field(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> std::result::Result<Option<String>, String> {
    match object.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("'{key}' must be a string")),
    }
}

fn parse_workspace_symbol_optional_name(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> std::result::Result<Option<String>, String> {
    let Some(value) = parse_workspace_symbol_string_field(object, key)? else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("'{key}' must not be empty"));
    }
    Ok(Some(trimmed.to_string()))
}

fn parse_workspace_symbol_scope(raw: &str) -> std::result::Result<SymbolScopeFilter, String> {
    match raw.trim().to_lowercase().as_str() {
        "all" => Ok(SymbolScopeFilter::All),
        "root" => Ok(SymbolScopeFilter::Root),
        "deps" => Ok(SymbolScopeFilter::Deps),
        other => Err(format!(
            "unknown scope '{other}' (expected all, root or deps)"
        )),
    }
}

fn parse_workspace_symbol_kind(raw: &str) -> std::result::Result<SymbolKind, String> {
    match raw.trim().to_lowercase().as_str() {
        "class" => Ok(SymbolKind::Class),
        "enum" => Ok(SymbolKind::Enum),
        "function" => Ok(SymbolKind::Function),
        "method" => Ok(SymbolKind::Method),
        "field" => Ok(SymbolKind::Field),
        "variable" => Ok(SymbolKind::Variable),
        "enumvariant" => Ok(SymbolKind::EnumVariant),
        other => Err(format!(
            "unknown kind '{other}' (expected class, enum, function, method, field, variable or enumvariant)"
        )),
    }
}

fn parse_workspace_symbol_limit(
    object: &serde_json::Map<String, serde_json::Value>,
) -> std::result::Result<usize, String> {
    let Some(value) = object.get("limit") else {
        return Ok(WORKSPACE_SYMBOL_LIMIT);
    };
    if value.is_null() {
        return Ok(WORKSPACE_SYMBOL_LIMIT);
    }
    let Some(number) = value.as_i64() else {
        return Err("'limit' must be an integer".to_string());
    };
    if number < 0 {
        return Err("'limit' must not be negative".to_string());
    }
    if number == 0 {
        return Ok(WORKSPACE_SYMBOL_LIMIT);
    }
    if number > WORKSPACE_SYMBOL_MAX_LIMIT as i64 {
        return Err(format!(
            "'limit' must not exceed {WORKSPACE_SYMBOL_MAX_LIMIT}"
        ));
    }
    Ok(number as usize)
}

fn parse_workspace_symbol_query(
    value: Option<&serde_json::Value>,
) -> std::result::Result<WorkspaceSymbolQuery, String> {
    let empty = serde_json::Map::new();
    let object = match value {
        None | Some(serde_json::Value::Null) => &empty,
        Some(serde_json::Value::Object(map)) => map,
        Some(_) => return Err("workspaceSymbols argument must be a JSON object".to_string()),
    };
    let query = match object.get("query") {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(value)) => value.trim().to_string(),
        Some(_) => return Err("'query' must be a string".to_string()),
    };
    let scope = match parse_workspace_symbol_string_field(object, "scope")? {
        None => SymbolScopeFilter::All,
        Some(raw) => parse_workspace_symbol_scope(&raw)?,
    };
    let class = parse_workspace_symbol_optional_name(object, "class")?;
    let container = parse_workspace_symbol_optional_name(object, "container")?;
    let module = parse_workspace_symbol_optional_name(object, "module")?;
    if class.is_some() && container.is_some() {
        return Err("'class' and 'container' cannot be used together".to_string());
    }
    if let Some(class_name) = class.as_deref()
        && let Some((class_part, _)) = query.split_once('.')
        && !class_part.trim().eq_ignore_ascii_case(class_name)
    {
        return Err(format!(
            "query class '{}' does not match 'class' '{}'",
            class_part.trim(),
            class_name
        ));
    }
    let exact = match object.get("exact") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(value)) => *value,
        Some(_) => return Err("'exact' must be a boolean".to_string()),
    };
    let kind = match parse_workspace_symbol_string_field(object, "kind")? {
        None => None,
        Some(raw) => Some(parse_workspace_symbol_kind(&raw)?),
    };
    let limit = parse_workspace_symbol_limit(object)?;
    Ok(WorkspaceSymbolQuery {
        query,
        scope,
        class,
        container,
        module,
        exact,
        kind,
        limit,
    })
}

fn workspace_symbol_entry_json(entry: WorkspaceSymbolEntry) -> serde_json::Value {
    let uri = entry.info.location.uri.to_string();
    let range = entry.info.location.range;
    let name = entry.info.name.clone();
    let kind = entry.info.kind;
    let container_name = entry.info.container_name.clone();
    serde_json::json!({
        "name": name,
        "kind": kind,
        "containerName": container_name,
        "location": {
            "uri": uri,
            "range": range,
        },
        "origin": entry.origin,
        "module": entry.module,
        "relation": entry.relation,
        "declaration": entry.declaration,
    })
}

fn workspace_symbol_response_json(result: WorkspaceSymbolResult) -> serde_json::Value {
    let symbols: Vec<serde_json::Value> = result
        .entries
        .into_iter()
        .map(workspace_symbol_entry_json)
        .collect();
    serde_json::json!({
        "symbols": symbols,
        "hint": result.hint,
    })
}

fn span_to_range(span: &crate::parser::Span) -> Range {
    Range::new(
        Position::new((span.start.line - 1) as u32, (span.start.column - 1) as u32),
        Position::new((span.end.line - 1) as u32, (span.end.column - 1) as u32),
    )
}

/// Whether a symbol kind is a top-level "definition" (as opposed to a member).
fn is_definition_kind(kind: &SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class | SymbolKind::Enum | SymbolKind::Function | SymbolKind::Variable
    )
}

/// Convert a semantic symbol to a completion item.
fn symbol_to_completion(symbol: &crate::semantic::Symbol) -> CompletionItem {
    let kind = match symbol.kind {
        SymbolKind::Class => CompletionItemKind::CLASS,
        SymbolKind::Enum => CompletionItemKind::ENUM,
        SymbolKind::Function | SymbolKind::Method => CompletionItemKind::FUNCTION,
        SymbolKind::Field => CompletionItemKind::FIELD,
        SymbolKind::Variable => CompletionItemKind::VARIABLE,
        SymbolKind::Parameter => CompletionItemKind::VARIABLE,
        SymbolKind::EnumVariant => CompletionItemKind::ENUM_MEMBER,
    };
    CompletionItem {
        label: symbol.name.clone(),
        kind: Some(kind),
        detail: symbol.type_ref.as_ref().map(|t| format!("{:?}", t)),
        ..Default::default()
    }
}

/// Maximum number of doc-comment lines shown in hover.
const DOC_COMMENT_MAX_LINES: usize = 20;
/// Maximum size (bytes) of the doc-comment text shown in hover.
const DOC_COMMENT_MAX_BYTES: usize = 2048;

/// Whether a line between a doc comment and its declaration should be skipped:
/// attributes (`[Attribute(...)]`) and preprocessor directives (`#ifdef`, ...).
fn is_doc_comment_skip_line(trimmed: &str) -> bool {
    trimmed.starts_with('#') || (trimmed.starts_with('[') && trimmed.ends_with(']'))
}

/// A line consisting only of decorative separators (`// ---`, `***`, ...).
fn is_decorative_doc_line(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| matches!(c, '-' | '=' | '*' | '_' | '/' | '#' | '~' | '.' | '+'))
}

/// Extract the doc comment directly above the declaration at `decl_line`
/// (1-based, matching `Span::start.line`).
///
/// Heuristics:
/// - a contiguous `/* ... */` block, or consecutive `//` lines without a blank
///   line in between;
/// - attribute (`[...]`) and preprocessor (`#...`) lines immediately above the
///   declaration are skipped; a blank line breaks the attachment;
/// - comment markers / leading `*` are stripped, surrounding blank lines are
///   dropped, and a block of only decorative separators is ignored;
/// - the result is capped at 20 lines / 2 KB with a trailing `…`.
fn extract_doc_comment(text: &str, decl_line: usize) -> Option<String> {
    if decl_line == 0 {
        return None;
    }
    let lines: Vec<&str> = text.lines().collect();
    let decl_idx = decl_line - 1;
    if decl_idx > lines.len() {
        return None;
    }
    let mut idx = decl_idx.min(lines.len());
    while idx > 0 && is_doc_comment_skip_line(lines[idx - 1].trim()) {
        idx -= 1;
    }
    if idx == 0 {
        return None;
    }
    let last = idx - 1;
    let last_trimmed = lines[last].trim();
    if last_trimmed.is_empty() {
        return None;
    }

    let mut raw: Vec<String> = Vec::new();
    if last_trimmed.ends_with("*/") {
        let start = (0..=last).rev().find(|&j| lines[j].contains("/*"))?;
        for (j, &line) in lines.iter().enumerate().take(last + 1).skip(start) {
            if j == start {
                let pos = line.find("/*")?;
                if !line[..pos].trim().is_empty() {
                    return None;
                }
                let mut rest = &line[pos + 2..];
                if j == last
                    && let Some(end) = rest.rfind("*/")
                {
                    rest = &rest[..end];
                }
                if let Some(stripped) = rest.strip_prefix('*') {
                    rest = stripped;
                }
                raw.push(rest.trim().to_string());
            } else {
                let mut rest = line;
                if j == last
                    && let Some(end) = rest.rfind("*/")
                {
                    rest = &rest[..end];
                }
                let trimmed_start = rest.trim_start();
                let after_marker = trimmed_start.strip_prefix('*').unwrap_or(trimmed_start);
                raw.push(after_marker.trim().to_string());
            }
        }
    } else if last_trimmed.starts_with("//") {
        let mut start = last;
        while start > 0 && lines[start - 1].trim().starts_with("//") {
            start -= 1;
        }
        for &line in &lines[start..=last] {
            let trimmed = line.trim();
            let mut rest = &trimmed[2..];
            if let Some(r) = rest.strip_prefix('/').or_else(|| rest.strip_prefix('!')) {
                rest = r;
            }
            raw.push(rest.trim().to_string());
        }
    } else {
        return None;
    }

    while raw.first().is_some_and(|l| l.trim().is_empty()) {
        raw.remove(0);
    }
    while raw.last().is_some_and(|l| l.trim().is_empty()) {
        raw.pop();
    }
    if raw.is_empty() {
        return None;
    }
    let non_empty: Vec<&String> = raw.iter().filter(|l| !l.trim().is_empty()).collect();
    if non_empty.is_empty() || non_empty.iter().all(|l| is_decorative_doc_line(l)) {
        return None;
    }

    let mut truncated = raw.len() > DOC_COMMENT_MAX_LINES;
    if truncated {
        raw.truncate(DOC_COMMENT_MAX_LINES);
    }
    let mut result = raw.join("\n");
    if result.len() > DOC_COMMENT_MAX_BYTES {
        let mut cut = DOC_COMMENT_MAX_BYTES;
        while cut > 0 && !result.is_char_boundary(cut) {
            cut -= 1;
        }
        result.truncate(cut);
        let trimmed_len = result.trim_end().len();
        result.truncate(trimmed_len);
        truncated = true;
    }
    if truncated {
        result.push_str("\n…");
    }
    Some(result)
}

/// Read the doc comment at `decl_line` from the declaring file: uses the
/// current document text when `decl_uri` is the open document, otherwise reads
/// the source file lazily from disk (comments are not stored in the index).
fn doc_comment_for_uri(
    decl_uri: &str,
    current_uri: &str,
    current_text: &str,
    decl_line: usize,
) -> Option<String> {
    if same_file(decl_uri, current_uri) {
        return extract_doc_comment(current_text, decl_line);
    }
    let path = Url::parse(decl_uri).ok()?.to_file_path().ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    extract_doc_comment(&text, decl_line)
}

/// Doc comment for member `symbol` of `resolved_class`: first the declaration's
/// own comment, then ancestors (`resolved_class` → parent → ... → `Class`,
/// nearest first) for the same member name/kind. Returns `(comment, source)`
/// where `source` is the ancestor class name when the comment was inherited
/// (the member's own comment has no source marker).
fn doc_comment_with_hierarchy(
    symbol: &crate::semantic::Symbol,
    decl_uri: &str,
    resolved_class: &str,
    view: Option<&ScopeView>,
    current_uri: &str,
    current_text: &str,
) -> (Option<String>, Option<String>) {
    if let Some(comment) =
        doc_comment_for_uri(decl_uri, current_uri, current_text, symbol.span.start.line)
    {
        return (Some(comment), None);
    }
    let Some(view) = view else {
        return (None, None);
    };
    if !matches!(
        symbol.kind,
        SymbolKind::Method | SymbolKind::Field | SymbolKind::EnumVariant
    ) {
        return (None, None);
    }
    let chain = view.ancestry_chain(resolved_class);
    if chain.is_empty() {
        return (None, None);
    }
    let mut candidates: Vec<(usize, &IndexedSymbol)> = Vec::new();
    for occ in view.lookup(&symbol.name) {
        let Some(parent) = occ.symbol.parent.as_deref() else {
            continue;
        };
        let Some(depth) = chain.iter().position(|class| class == parent) else {
            continue;
        };
        if occ.symbol.kind != symbol.kind {
            continue;
        }
        candidates.push((depth, occ));
    }
    candidates.sort_by(|a, b| {
        (
            a.0,
            a.1.uri.as_str(),
            a.1.symbol.span.start.line,
            a.1.symbol.span.start.column,
        )
            .cmp(&(
                b.0,
                b.1.uri.as_str(),
                b.1.symbol.span.start.line,
                b.1.symbol.span.start.column,
            ))
    });
    for (depth, occ) in candidates {
        // The declaration under the cursor was already checked above.
        if same_uri(&occ.uri, decl_uri)
            && occ.symbol.span.start.line == symbol.span.start.line
            && occ.symbol.span.start.column == symbol.span.start.column
        {
            continue;
        }
        if let Some(comment) =
            doc_comment_for_uri(&occ.uri, current_uri, current_text, occ.symbol.span.start.line)
        {
            let source = if depth > 0 {
                occ.symbol.parent.clone()
            } else {
                None
            };
            return (Some(comment), source);
        }
    }
    (None, None)
}

/// Convert a semantic symbol to a hover.
fn symbol_to_hover(symbol: &crate::semantic::Symbol) -> Hover {
    symbol_to_hover_with_type(symbol, None)
}

/// Hover for a symbol declared in the currently open document. `resolved_class`
/// enables the ancestor doc-comment fallback (members only).
fn hover_for_current_doc_symbol(
    symbol: &crate::semantic::Symbol,
    resolved_class: Option<&str>,
    view: Option<&ScopeView>,
    current_uri: &str,
    current_text: &str,
) -> Hover {
    let (comment, source) = match resolved_class {
        Some(class) => doc_comment_with_hierarchy(
            symbol,
            current_uri,
            class,
            view,
            current_uri,
            current_text,
        ),
        None => (extract_doc_comment(current_text, symbol.span.start.line), None),
    };
    symbol_to_hover_with_type_and_doc(symbol, None, comment.as_deref(), source.as_deref())
}

/// Hover for a symbol whose declaration lives in `decl_uri` (possibly another
/// file / a dependency root). `resolved_class` enables the ancestor
/// doc-comment fallback (members only).
fn hover_for_symbol_source(
    symbol: &crate::semantic::Symbol,
    decl_uri: &str,
    resolved_class: Option<&str>,
    view: Option<&ScopeView>,
    current_uri: &str,
    current_text: &str,
) -> Hover {
    let (comment, source) = match resolved_class {
        Some(class) => {
            doc_comment_with_hierarchy(symbol, decl_uri, class, view, current_uri, current_text)
        }
        None => (
            doc_comment_for_uri(decl_uri, current_uri, current_text, symbol.span.start.line),
            None,
        ),
    };
    symbol_to_hover_with_type_and_doc(symbol, None, comment.as_deref(), source.as_deref())
}

/// Hover for an indexed symbol (global/member/inherited declaration).
fn hover_for_indexed_symbol(
    indexed: &IndexedSymbol,
    resolved_class: Option<&str>,
    view: Option<&ScopeView>,
    current_uri: &str,
    current_text: &str,
) -> Hover {
    hover_for_symbol_source(
        &indexed.symbol,
        &indexed.uri,
        resolved_class,
        view,
        current_uri,
        current_text,
    )
}

/// Basic signature help for a callable symbol.
fn signature_help_for_symbol(symbol: &Symbol) -> SignatureHelp {
    SignatureHelp {
        signatures: vec![SignatureInformation {
            label: format!("{}()", symbol.name),
            documentation: None,
            parameters: None,
            active_parameter: None,
        }],
        active_signature: Some(0),
        active_parameter: None,
    }
}

/// Like `symbol_to_hover`, but displays `type_override` when the expression's
/// type was resolved through a generic instantiation (e.g. field `T` on
/// `Config<Player>` shown as `Player`).
fn symbol_to_hover_with_type(
    symbol: &crate::semantic::Symbol,
    type_override: Option<&TypeRef>,
) -> Hover {
    symbol_to_hover_with_type_and_doc(symbol, type_override, None, None)
}

/// Like `symbol_to_hover_with_type`, optionally appending a doc comment below
/// the signature (`---` separator), godoc-style. `doc_source` marks a comment
/// inherited from an ancestor class (`_(from Class)_`).
fn symbol_to_hover_with_type_and_doc(
    symbol: &crate::semantic::Symbol,
    type_override: Option<&TypeRef>,
    doc_comment: Option<&str>,
    doc_source: Option<&str>,
) -> Hover {
    let kind_str = match symbol.kind {
        SymbolKind::Class => "class",
        SymbolKind::Enum => "enum",
        SymbolKind::Function => "function",
        SymbolKind::Method => "method",
        SymbolKind::Field => "field",
        SymbolKind::Variable => "variable",
        SymbolKind::Parameter => "parameter",
        SymbolKind::EnumVariant => "enum variant",
    };
    let type_str = match type_override.or(symbol.type_ref.as_ref()) {
        Some(t) => format!("{:?}", t),
        None => "unknown".to_string(),
    };
    let signature = symbol.signature.as_deref().unwrap_or("");
    // Show the literal value of a constant/field initializer (`= 50.0`) inline,
    // so it's visible without jumping to the definition.
    let mut value = match &symbol.value {
        Some(v) => format!(
            "```enforcescript\n({}) {}{}: {} = {}\n```",
            kind_str, symbol.name, signature, type_str, v
        ),
        None => format!(
            "```enforcescript\n({}) {}{}: {}\n```",
            kind_str, symbol.name, signature, type_str
        ),
    };
    if let Some(doc) = doc_comment.map(str::trim).filter(|d| !d.is_empty()) {
        value.push_str("\n\n---\n");
        value.push_str(doc);
        if let Some(source) = doc_source.filter(|s| !s.is_empty()) {
            value.push_str("\n\n_(from ");
            value.push_str(source);
            value.push_str(")_");
        }
    }
    Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value,
        }),
        range: Some(span_to_range(&symbol.span)),
    }
}

/// Convert a lint issue to an LSP diagnostic.
fn lint_issue_to_diagnostic(issue: LintIssue) -> Diagnostic {
    let line = issue.line.saturating_sub(1) as u32;
    Diagnostic {
        range: Range::new(Position::new(line, 0), Position::new(line, 100)),
        severity: Some(if issue.is_error {
            DiagnosticSeverity::ERROR
        } else {
            DiagnosticSeverity::WARNING
        }),
        code: Some(NumberOrString::String(issue.rule.to_string())),
        code_description: None,
        source: Some("enforce-script-lsp (lint)".to_string()),
        message: issue.message,
        related_information: None,
        tags: None,
        data: None,
    }
}

/// Extract dependency roots (vanilla/Expansion dirs) from initializationOptions.
fn extract_dependency_roots(opts: &Option<serde_json::Value>) -> Vec<std::path::PathBuf> {
    opts.as_ref()
        .and_then(|v| v.get("dependencyRoots"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.as_str())
                .map(std::path::PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Extract `lenientMemberScope` from initialization options (default `false`).
fn extract_lenient_member_scope(opts: &Option<serde_json::Value>) -> bool {
    opts.as_ref()
        .and_then(|v| v.get("lenientMemberScope"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Extract a string array option from initializationOptions (default empty).
fn extract_named_string_array(opts: &Option<serde_json::Value>, key: &str) -> Vec<String> {
    opts.as_ref()
        .and_then(|v| v.get(key))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.as_str())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// Extract `defaultDefines` (preprocessor defines applied to every file) from
/// initialization options (default empty).
fn extract_default_defines(opts: &Option<serde_json::Value>) -> Vec<String> {
    extract_named_string_array(opts, "defaultDefines")
}

/// Extract a boolean initializationOption (`key`, fallback `default`).
fn extract_bool_option(opts: &Option<serde_json::Value>, key: &str, default: bool) -> bool {
    opts.as_ref()
        .and_then(|value| value.get(key))
        .and_then(|value| value.as_bool())
        .unwrap_or(default)
}

/// Extract `activeProfile` (`client` or `server`; default `client`).
fn extract_active_profile(opts: &Option<serde_json::Value>) -> String {
    opts.as_ref()
        .and_then(|v| v.get("activeProfile"))
        .and_then(|v| v.as_str())
        .filter(|profile| *profile == "client" || *profile == "server")
        .unwrap_or("client")
        .to_string()
}

/// Extract lint thresholds (`lintMaxConcat`/`lintMaxLogical` or nested
/// `lint: { maxConcat, maxLogical }`), falling back to `LintConfig::default()`.
fn extract_lint_config(opts: &Option<serde_json::Value>) -> LintConfig {
    let mut config = LintConfig::default();
    let Some(root) = opts.as_ref() else {
        return config;
    };
    let number = |value: Option<&serde_json::Value>| value.and_then(|v| v.as_u64());
    if let Some(n) = number(root.get("lintMaxConcat")) {
        config.max_concat = n as usize;
    }
    if let Some(n) = number(root.get("lintMaxLogical")) {
        config.max_logical = n as usize;
    }
    if let Some(lint) = root.get("lint") {
        if let Some(n) = number(lint.get("maxConcat")) {
            config.max_concat = n as usize;
        }
        if let Some(n) = number(lint.get("maxLogical")) {
            config.max_logical = n as usize;
        }
    }
    config
}

/// Workspace root URI: `rootUri`, or the first `workspaceFolders` entry when
/// a client omits the deprecated `rootUri`.
fn root_uri_from_params(params: &InitializeParams) -> Option<Url> {
    params.root_uri.clone().or_else(|| {
        params
            .workspace_folders
            .as_ref()
            .and_then(|folders| folders.first().map(|f| f.uri.clone()))
    })
}

/// Collect in-memory texts of open `config.cpp` documents for workspace rebuild.
fn collect_config_overrides(
    documents: &Arc<DashMap<String, DocumentData>>,
) -> HashMap<PathBuf, String> {
    let mut overrides = HashMap::new();
    for doc in documents.iter() {
        if let Ok(url) = Url::parse(doc.key()) {
            if let Ok(path) = url.to_file_path() {
                if path.file_name().and_then(|n| n.to_str()) == Some("config.cpp") {
                    overrides.insert(path, doc.value().text.clone());
                }
            }
        }
    }
    overrides
}

/// Whether a document URI points to a `config.cpp` file.
fn is_config_cpp_uri(uri: &str) -> bool {
    Url::parse(uri)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .and_then(|path| path.file_name().and_then(|n| n.to_str()).map(str::to_string))
        .as_deref()
        == Some("config.cpp")
}

fn uri_has_extension(uri: &str, ext: &str) -> bool {
    Url::parse(uri)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .and_then(|path| path.extension().and_then(|e| e.to_str()).map(str::to_string))
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn is_layout_uri(uri: &str) -> bool {
    uri_has_extension(uri, "layout")
}

/// At `position` in a `.layout` line, return `(attribute key, value)` when the
/// cursor is inside the attribute's value (quoted or bare). Used for layout
/// go-to-definition (`scriptclass`, `layout`, `style`).
fn layout_attribute_value_at(text: &str, position: Position) -> Option<(String, String)> {
    let line = text.lines().nth(position.line as usize)?;
    let chars: Vec<char> = line.chars().collect();
    let cursor = (position.character as usize).min(chars.len());
    let mut i = 0usize;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    let key_start = i;
    while i < chars.len() && !chars[i].is_whitespace() {
        i += 1;
    }
    if i == key_start {
        return None;
    }
    let key: String = chars[key_start..i].iter().collect();
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    if i >= chars.len() {
        return None;
    }
    if chars[i] == '"' {
        let quote_start = i;
        i += 1;
        let value_start = i;
        while i < chars.len() && chars[i] != '"' {
            i += 1;
        }
        let value_end = i;
        if cursor < quote_start || cursor > value_end.saturating_add(1) {
            return None;
        }
        Some((key, chars[value_start..value_end].iter().collect()))
    } else {
        let value_start = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        if cursor < value_start || cursor > i {
            return None;
        }
        Some((key, chars[value_start..i].iter().collect()))
    }
}

fn is_style_uri(uri: &str) -> bool {
    uri_has_extension(uri, "styles")
}

fn layout_diagnostic_to_lsp(diag: crate::layout::LayoutDiagnostic) -> Diagnostic {
    use crate::layout::LayoutSeverity;
    let severity = match diag.severity {
        LayoutSeverity::Error => DiagnosticSeverity::ERROR,
        LayoutSeverity::Warning => DiagnosticSeverity::WARNING,
        LayoutSeverity::Info => DiagnosticSeverity::INFORMATION,
    };
    Diagnostic {
        range: Range::new(
            Position::new(diag.line, diag.start_col),
            Position::new(diag.line, diag.end_col.max(diag.start_col + 1)),
        ),
        severity: Some(severity),
        code: None,
        code_description: None,
        source: Some("enforce-script-lsp".to_string()),
        message: diag.message,
        related_information: None,
        tags: None,
        data: None,
    }
}

/// Extract line number from error message (format: "... at line N")
fn extract_line_from_error(message: &str) -> Option<usize> {
    if let Some(idx) = message.rfind("at line ") {
        let line_part = &message[idx + 8..];
        if let Some(end) = line_part.find(|c: char| !c.is_numeric()) {
            line_part[..end].parse().ok()
        } else {
            line_part.parse().ok()
        }
    } else {
        None
    }
}

/// Create diagnostic with proper position from error message
fn create_diagnostic(message: String, severity: DiagnosticSeverity) -> Diagnostic {
    let line = extract_line_from_error(&message).unwrap_or(1);
    // Lines are 1-indexed in error messages but 0-indexed in LSP
    let lsp_line = if line > 0 { line - 1 } else { 0 };

    Diagnostic {
        range: Range::new(
            Position::new(lsp_line as u32, 0),
            Position::new(lsp_line as u32, 100), // Highlight the whole line
        ),
        severity: Some(severity),
        code: None,
        code_description: None,
        source: Some("enforce-script-lsp".to_string()),
        message,
        related_information: None,
        tags: None,
        data: None,
    }
}

/// Find symbol name at given position in text
fn find_symbol_at_position(text: &str, position: Position) -> Option<String> {
    let line = text.lines().nth(position.line as usize)?;

    // Work in character space, not byte space: a byte-index slice into a line
    // containing multi-byte UTF-8 (e.g. Cyrillic comments) would panic on a
    // non-char boundary.
    let chars: Vec<char> = line.chars().collect();
    let col = position.character as usize;
    if col >= chars.len() {
        return None;
    }

    // Find the start of the identifier
    let mut start = col;
    while start > 0 {
        let ch = chars[start - 1];
        if ch.is_alphanumeric() || ch == '_' {
            start -= 1;
        } else {
            break;
        }
    }

    // Find the end of the identifier
    let mut end = col;
    while end < chars.len() {
        let ch = chars[end];
        if ch.is_alphanumeric() || ch == '_' {
            end += 1;
        } else {
            break;
        }
    }

    if start < end {
        Some(chars[start..end].iter().collect())
    } else {
        None
    }
}

/// Detect a member-access completion context `obj.<partial>` at `position`.
/// Returns `(object, partial_member)` where `object` is the trailing identifier
/// before the last `.` and `partial_member` is the (possibly empty) prefix after it.
fn find_member_context(text: &str, position: Position) -> Option<(String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let line = *lines.get(position.line as usize)?;
    let col = position.character as usize;
    let prefix: String = line.chars().take(col).collect();

    let dot = prefix.rfind('.')?;
    let partial = prefix[dot + 1..].trim().to_string();

    // The object is the trailing word (identifier / this / super) before the dot.
    let before = prefix[..dot].trim_end();
    let obj_start = before
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map(|i| i + 1)
        .unwrap_or(0);
    let object = &before[obj_start..];
    if object.is_empty() {
        return None;
    }

    // The partial must be empty or a valid identifier prefix.
    if !partial.is_empty() && !partial.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }

    Some((object.to_string(), partial))
}

/// Find the class whose span contains `position` (for `this`/`super` resolution).
/// Whether the 1-based `(line, column)` position lies within `span` (inclusive).
fn span_contains(span: &Span, line: usize, column: usize) -> bool {
    let after_start = line > span.start.line || (line == span.start.line && column >= span.start.column);
    let before_end = line < span.end.line || (line == span.end.line && column <= span.end.column);
    after_start && before_end
}

/// Whether `inner` lies entirely within `outer` (line-based; parser spans are 1-based).
fn span_within(outer: &Span, inner: &Span) -> bool {
    inner.start.line >= outer.start.line && inner.end.line <= outer.end.line
}

/// Find the (0-based line, 0-based char column) of `name` within `span`, by
/// searching the lines of `text` covered by the span for the first occurrence.
fn find_name_position(text: &str, span: &Span, name: &str) -> Option<(u32, u32)> {
    let lines: Vec<&str> = text.lines().collect();
    // Parser spans use 1-based lines; convert to 0-based.
    let start = span.start.line.saturating_sub(1);
    let end = span.end.line.min(lines.len());
    for idx in start..end {
        let line = lines[idx];
        if let Some(byte_col) = line.find(name) {
            let col = line[..byte_col].chars().count() as u32;
            return Some((idx as u32, col));
        }
    }
    None
}

fn enclosing_class(program: &Program, position: Position) -> Option<String> {
    // LSP lines/characters are 0-based; parser spans are 1-based.
    let line = position.line as usize + 1;
    let column = position.character as usize + 1;
    for decl in &program.declarations {
        if let Declaration::Class(class) = decl {
            if span_contains(&class.span, line, column) {
                return Some(class.name.clone());
            }
        }
    }
    None
}

/// Find the method (or module-level function) whose span contains `position`, so
/// local variables can be scoped to their enclosing method.
fn enclosing_method(program: &Program, position: Position) -> Option<Span> {
    let line = position.line as usize + 1;
    let column = position.character as usize + 1;
    for decl in &program.declarations {
        match decl {
            Declaration::Class(class) => {
                for method in &class.methods {
                    if span_contains(&method.span, line, column) {
                        return Some(method.span.clone());
                    }
                }
            }
            Declaration::Function(method) => {
                if span_contains(&method.span, line, column) {
                    return Some(method.span.clone());
                }
            }
            _ => {}
        }
    }
    None
}

/// How specifically the parsed AST of `doc` covers `position`: method/function/
/// field = 2, class/enum/typedef/top-level variable = 1 (a class span still
/// includes lines stripped by the preprocessor, so it is less specific than a
/// real method span from the other profile).
fn coverage_rank(doc: &DocumentData, position: Position) -> Option<u8> {
    let program = doc.program.as_ref()?;
    let line = position.line as usize + 1;
    let column = position.character as usize + 1;
    let mut best: Option<u8> = None;
    let mut bump = |rank: u8| {
        if best.is_none_or(|current| rank > current) {
            best = Some(rank);
        }
    };
    for decl in &program.declarations {
        match decl {
            Declaration::Class(class) => {
                let in_member = class
                    .methods
                    .iter()
                    .any(|method| span_contains(&method.span, line, column))
                    || class
                        .fields
                        .iter()
                        .any(|field| span_contains(&field.span, line, column));
                if in_member {
                    bump(2);
                } else if span_contains(&class.span, line, column) {
                    bump(1);
                }
            }
            Declaration::Enum(enum_decl) => {
                if span_contains(&enum_decl.span, line, column) {
                    bump(1);
                }
            }
            Declaration::Typedef(typedef) => {
                if span_contains(&typedef.span, line, column) {
                    bump(1);
                }
            }
            Declaration::Function(function) => {
                if span_contains(&function.span, line, column) {
                    bump(2);
                }
            }
            Declaration::Variable(field) => {
                if span_contains(&field.span, line, column) {
                    bump(1);
                }
            }
        }
    }
    best
}

/// Whether the alternate profile is a more specific match for `position`
/// (`alt_rank > active_rank`, with `None < Some`; ties keep active first).
fn alternate_preferred(doc: &DocumentData, position: Position) -> bool {
    let Some(alt) = doc.alternate.as_deref() else {
        return false;
    };
    let active_rank = coverage_rank(doc, position);
    let alt_rank = coverage_rank(alt, position);
    match (active_rank, alt_rank) {
        (None, Some(_)) => true,
        (Some(a), Some(b)) => b > a,
        _ => false,
    }
}

/// Navigation candidates for `position`: the alternate-profile document first
/// when it more specifically covers the position, otherwise active first. Both
/// variants are always included so callers can fall back.
fn nav_doc_variants<'a>(doc: &'a DocumentData, position: Position) -> Vec<&'a DocumentData> {
    let Some(alt) = doc.alternate.as_deref() else {
        return vec![doc];
    };
    if alternate_preferred(doc, position) {
        vec![alt, doc]
    } else {
        vec![doc, alt]
    }
}

/// Preferred navigation representation for `position` (first `nav_doc_variants`).
fn preferred_nav_doc<'a>(doc: &'a DocumentData, position: Position) -> &'a DocumentData {
    if alternate_preferred(doc, position)
        && let Some(alt) = doc.alternate.as_deref()
    {
        return alt;
    }
    doc
}

/// Active `#ifdef` profile of a navigation candidate: the document itself uses
/// the active profile, the alternate-profile AST uses the opposite profile.
fn nav_candidate_profile(doc: &DocumentData, candidate: &DocumentData, active_profile: u8) -> u8 {
    if std::ptr::eq(candidate, &*doc) {
        active_profile
    } else {
        opposite_profile_mask(active_profile)
    }
}

/// Owning module key (`config.cpp` path) of a file URI: workspace lookup first
/// (authoritative for open/unsaved configs), index assignment as fallback.
fn module_key_for_uri(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    uri: &str,
) -> Option<String> {
    if let Some(ws) = workspace
        && let Some(path) = uri_path_buf(uri)
        && let Some(module) = ws.module_key_for(&path)
    {
        return Some(module);
    }
    index
        .module_for_uri(uri)
        .map(str::to_string)
        .or_else(|| index.preferred_module_for_uri(uri))
}

/// Input visibility scope of a file URI (module + transitive requiredAddons +
/// dependency roots), falling back to the full index scope without a workspace.
fn input_scope_for_uri(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    uri: &str,
) -> ModuleScope {
    if let Some(ws) = workspace
        && let Some(path) = uri_path_buf(uri)
    {
        return ws.input_scope_for_path(&path);
    }
    index.global_scope()
}

/// Ranking tier of a declaration URI for identity declaration selection: the
/// context module wins, then modules visible in the context input scope
/// (dependencies + dependency roots), then everything else.
fn module_tier_for_uri(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    context_module: Option<&str>,
    input_scope: &ModuleScope,
    uri: &str,
) -> u8 {
    let module = module_key_for_uri(index, workspace, uri);
    if module.is_some() && module.as_deref() == context_module {
        return 0;
    }
    if module
        .as_deref()
        .is_some_and(|m| input_scope.modules.contains(m))
    {
        return 1;
    }
    if workspace.is_some_and(|ws| {
        uri_path_buf(uri).is_some_and(|path| ws.is_dependency_path(&path))
    }) {
        return 1;
    }
    2
}

/// Declaration URI of an identity visible in the query document's input scope
/// and profile: for `m:Class:member` the plain/base declaration is preferred
/// over `modded` overrides; for `g:name` the visible top-level definition.
fn visible_identity_declaration_uri(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    context_uri: &str,
    identity: &str,
    input_scope: &ModuleScope,
    profile: u8,
) -> Option<String> {
    let context_module = module_key_for_uri(index, workspace, context_uri);
    let mut candidates: Vec<(u8, &IndexedSymbol)> = Vec::new();
    if let Some(rest) = identity.strip_prefix("m:") {
        if let Some((class_name, member)) = rest.split_once(':') {
            for candidate_name in [member.to_string(), format!("{}.{}", class_name, member)] {
                for occ in index.lookup(&candidate_name) {
                    if occ.symbol.parent.as_deref() != Some(class_name) {
                        continue;
                    }
                    if !matches!(
                        occ.symbol.kind,
                        SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
                    ) {
                        continue;
                    }
                    if !index.symbol_visible(occ, input_scope, profile) {
                        continue;
                    }
                    let modded_only = index
                        .class_decl_is_modded_in_profile(class_name, &occ.uri, profile)
                        && !index.class_decl_is_plain_in_profile(
                            class_name,
                            &occ.uri,
                            profile,
                        );
                    candidates.push((modded_only as u8, occ));
                }
            }
        }
    } else if let Some(name) = identity.strip_prefix("g:") {
        for occ in index.lookup(name) {
            if occ.symbol.parent.is_none()
                && is_definition_kind(&occ.symbol.kind)
                && index.symbol_visible(occ, input_scope, profile)
            {
                let modded_only = occ.symbol.kind == SymbolKind::Class
                    && index.class_decl_is_modded_in_profile(name, &occ.uri, profile)
                    && !index.class_decl_is_plain_in_profile(name, &occ.uri, profile);
                candidates.push((modded_only as u8, occ));
            }
        }
    }
    candidates.sort_by(|(modded_a, a), (modded_b, b)| {
        (
            *modded_a,
            module_tier_for_uri(
                index,
                workspace,
                context_module.as_deref(),
                input_scope,
                &a.uri,
            ),
            a.uri.as_str(),
            a.symbol.span.start.line,
            a.symbol.span.start.column,
        )
            .cmp(&(
                *modded_b,
                module_tier_for_uri(
                    index,
                    workspace,
                    context_module.as_deref(),
                    input_scope,
                    &b.uri,
                ),
                b.uri.as_str(),
                b.symbol.span.start.line,
                b.symbol.span.start.column,
            ))
    });
    candidates.first().map(|(_, occ)| occ.uri.clone())
}

/// Query/reverse scope for a symbol declared in the file `decl_uri`: the
/// declaration module's closure plus dependent modules plus dependency roots.
/// Dependency-root declarations (and files without a workspace/config) keep
/// the previous behavior (all project modules + dependency roots, or the full
/// index scope when no workspace model exists).
fn query_scope_for_declaration_uri(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    decl_uri: &str,
    fallback: &ModuleScope,
) -> ModuleScope {
    let Some(ws) = workspace else {
        return index.global_scope();
    };
    let Some(path) = uri_path_buf(decl_uri) else {
        return ws.reverse_scope_for_dependency_root();
    };
    if ws.is_dependency_path(&path) {
        return ws.reverse_scope_for_dependency_root();
    }
    match module_key_for_uri(index, Some(ws), decl_uri) {
        Some(module) => ws.symbol_query_scope_for_module(&module),
        None => fallback.clone(),
    }
}

/// Query scope for a symbol identity referenced from `context_uri`: determine
/// the visible declaration module (input scope + profile) and derive its
/// union closure+dependents scope. Locals stay in the input scope.
fn query_scope_for_identity(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    context_uri: &str,
    identity: &str,
    input_scope: &ModuleScope,
    profile: u8,
) -> ModuleScope {
    if identity.starts_with("l:") {
        return input_scope.clone();
    }
    let Some(decl_uri) = visible_identity_declaration_uri(
        index,
        workspace,
        context_uri,
        identity,
        input_scope,
        profile,
    ) else {
        return input_scope.clone();
    };
    query_scope_for_declaration_uri(index, workspace, &decl_uri, input_scope)
}

/// Local variables/parameters of the method/function enclosing `position`
/// (span-scoped, like completion step 3).
fn local_completion_symbols<'a>(
    doc: &'a DocumentData,
    position: Position,
) -> Vec<&'a Symbol> {
    let Some(method_span) = doc
        .program
        .as_ref()
        .and_then(|program| enclosing_method(program, position))
    else {
        return Vec::new();
    };
    let Some(st) = doc.symbol_table.as_ref() else {
        return Vec::new();
    };
    st.get_all_symbols()
        .into_iter()
        .filter(|s| {
            matches!(s.kind, SymbolKind::Variable | SymbolKind::Parameter)
                && span_within(&method_span, &s.span)
        })
        .collect()
}

/// Find the `MemberAccess` expression under `position`, returning its object
/// expression and member name. Handles chained calls like `obj.method().member`
/// (the object is the full sub-expression, not just a trailing identifier).
fn find_member_access_at<'a>(
    program: &'a Program,
    position: Position,
) -> Option<(&'a Expression, &'a str)> {
    let line = position.line as usize + 1;
    let column = position.character as usize + 1;
    let mut found = None;
    for decl in &program.declarations {
        visit_decl_member(decl, line, column, &mut found);
    }
    found
}

fn visit_decl_member<'a>(
    decl: &'a Declaration,
    line: usize,
    column: usize,
    found: &mut Option<(&'a Expression, &'a str)>,
) {
    match decl {
        Declaration::Class(class) => {
            // Field initializers too (`Type m_X = obj.Member`), not just method
            // bodies — otherwise member access inside a field initializer is
            // invisible to go-to-definition/hover.
            for field in &class.fields {
                if let Some(init) = &field.initializer {
                    visit_expr_member(init, line, column, found);
                }
            }
            for method in &class.methods {
                if let Some(body) = &method.body {
                    visit_stmt_member(body, line, column, found);
                }
            }
        }
        Declaration::Function(method) => {
            if let Some(body) = &method.body {
                visit_stmt_member(body, line, column, found);
            }
        }
        Declaration::Variable(field) => {
            if let Some(init) = &field.initializer {
                visit_expr_member(init, line, column, found);
            }
        }
        _ => {}
    }
}

fn visit_stmt_member<'a>(
    stmt: &'a Statement,
    line: usize,
    column: usize,
    found: &mut Option<(&'a Expression, &'a str)>,
) {
    match stmt {
        Statement::VariableDeclaration { declarators, .. } => {
            for (_, init) in declarators {
                if let Some(e) = init {
                    visit_expr_member(e, line, column, found);
                }
            }
        }
        Statement::Expression { expression, .. } => visit_expr_member(expression, line, column, found),
        Statement::Block { statements, .. } => {
            for s in statements {
                visit_stmt_member(s, line, column, found);
            }
        }
        Statement::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            visit_expr_member(condition, line, column, found);
            visit_stmt_member(then_branch, line, column, found);
            if let Some(e) = else_branch {
                visit_stmt_member(e, line, column, found);
            }
        }
        Statement::Switch {
            expression,
            pre_case_statements,
            cases,
            ..
        } => {
            visit_expr_member(expression, line, column, found);
            for stmt in pre_case_statements {
                visit_stmt_member(stmt, line, column, found);
            }
            for (case_expr, case_stmts) in cases {
                if let Some(e) = case_expr {
                    visit_expr_member(e, line, column, found);
                }
                for s in case_stmts {
                    visit_stmt_member(s, line, column, found);
                }
            }
        }
        Statement::For {
            initializer,
            condition,
            increment,
            body,
            ..
        } => {
            if let Some(i) = initializer {
                visit_stmt_member(i, line, column, found);
            }
            if let Some(c) = condition {
                visit_expr_member(c, line, column, found);
            }
            if let Some(inc) = increment {
                visit_expr_member(inc, line, column, found);
            }
            visit_stmt_member(body, line, column, found);
        }
        Statement::Foreach { iterable, body, .. } => {
            visit_expr_member(iterable, line, column, found);
            visit_stmt_member(body, line, column, found);
        }
        Statement::While { condition, body, .. } => {
            visit_expr_member(condition, line, column, found);
            visit_stmt_member(body, line, column, found);
        }
        Statement::Return { value, .. } => {
            if let Some(e) = value {
                visit_expr_member(e, line, column, found);
            }
        }
        Statement::Delete { expression, .. } => visit_expr_member(expression, line, column, found),
        Statement::Break(_) | Statement::Continue(_) => {}
    }
}

fn visit_expr_member<'a>(
    expr: &'a Expression,
    line: usize,
    column: usize,
    found: &mut Option<(&'a Expression, &'a str)>,
) {
    match expr {
        Expression::MemberAccess {
            object, member, span, ..
        } => {
            // The cursor must be on the member (the trailing identifier), not the
            // object; a deeper MemberAccess whose member is under the cursor
            // overrides a shallower one.
            let member_start_col = span.end.column.saturating_sub(member.chars().count());
            if span_contains(span, line, column)
                && line == span.end.line
                && column >= member_start_col
            {
                *found = Some((object, member));
            }
            visit_expr_member(object, line, column, found);
        }
        Expression::Call {
            callee, arguments, ..
        } => {
            visit_expr_member(callee, line, column, found);
            for a in arguments {
                visit_expr_member(a, line, column, found);
            }
        }
        Expression::Binary { left, right, .. } => {
            visit_expr_member(left, line, column, found);
            visit_expr_member(right, line, column, found);
        }
        Expression::Unary { operand, .. } => visit_expr_member(operand, line, column, found),
        Expression::Index { object, index, .. } => {
            visit_expr_member(object, line, column, found);
            visit_expr_member(index, line, column, found);
        }
        Expression::ArrayLiteral { elements, .. } => {
            for e in elements {
                visit_expr_member(e, line, column, found);
            }
        }
        Expression::New { arguments, .. } => {
            for a in arguments {
                visit_expr_member(a, line, column, found);
            }
        }
        Expression::Cast { expression, .. } => visit_expr_member(expression, line, column, found),
        Expression::Ternary {
            condition,
            then_expr,
            else_expr,
            ..
        } => {
            visit_expr_member(condition, line, column, found);
            visit_expr_member(then_expr, line, column, found);
            visit_expr_member(else_expr, line, column, found);
        }
        _ => {}
    }
}

/// Whether `name` is a known class type (has a parent entry or a Class symbol).
fn is_class_type(name: &str, view: &ScopeView) -> bool {
    view.is_class_type(name)
}

/// Whether `name` is a known enum type (has an Enum symbol).
fn is_enum_type(name: &str, view: &ScopeView) -> bool {
    view.is_enum_type(name)
}

fn is_primitive_type_name(name: &str) -> bool {
    matches!(
        name,
        "int" | "float" | "bool" | "string" | "vector" | "void" | "typename" | "func"
    )
}

/// Resolve the full `TypeRef` of an identifier: a local/field/parameter (with
/// its declared type, preserving template arguments), a class/enum/enum name,
/// or an inherited field from an ancestor class.
fn resolve_identifier_type_ref(
    object: &str,
    doc: &DocumentData,
    view: &ScopeView,
    enclosing: Option<&str>,
) -> Option<TypeRef> {
    // 1. Local variable / parameter / field declared in this document.
    if let Some(st) = &doc.symbol_table {
        for s in st.get_all_symbols() {
            if s.name == object
                && matches!(
                    s.kind,
                    SymbolKind::Field | SymbolKind::Variable | SymbolKind::Parameter
                )
                && let Some(t) = &s.type_ref
            {
                let name = type_ref_base_name(t);
                if is_class_type(&name, view)
                    || is_enum_type(&name, view)
                    || is_primitive_type_name(&name)
                    || matches!(t, TypeRef::Template(..) | TypeRef::Array(..))
                {
                    return Some(t.clone());
                }
            }
        }
    }

    // 2. Object is a class or enum name (static member access).
    if is_class_type(object, view) || is_enum_type(object, view) {
        return Some(TypeRef::Class(object.to_string()));
    }

    // 3. Field/variable/parameter inherited from an ancestor class (declared in
    //    another file, so absent from this document's symbol table).
    if let Some(class) = enclosing {
        for ancestor in view.ancestry_chain(class) {
            if let Some(occ) = view.lookup(object).into_iter().find(|occ| {
                matches!(
                    occ.symbol.kind,
                    SymbolKind::Field | SymbolKind::Variable | SymbolKind::Parameter
                ) && occ.symbol.parent.as_deref() == Some(ancestor.as_str())
            }) && let Some(t) = &occ.symbol.type_ref
            {
                let name = type_ref_base_name(t);
                if is_class_type(&name, view)
                    || is_enum_type(&name, view)
                    || is_primitive_type_name(&name)
                    || matches!(t, TypeRef::Template(..) | TypeRef::Array(..))
                {
                    return Some(t.clone());
                }
            }
        }
    }

    None
}

/// Resolve the return `TypeRef` of a callable (`GetGame()` or a method in the
/// enclosing class). Used for chained expressions like
/// `GetGame().GetCallQueue(...).CallLater(...)`.
fn resolve_callable_return_type_ref(
    name: &str,
    doc: &DocumentData,
    view: &ScopeView,
    enclosing: Option<&str>,
) -> Option<TypeRef> {
    if let Some(st) = &doc.symbol_table {
        for s in st.get_all_symbols() {
            if s.name != name || !matches!(s.kind, SymbolKind::Function | SymbolKind::Method) {
                continue;
            }
            let is_global_function = s.kind == SymbolKind::Function && s.parent.is_none();
            let matches_enclosing = s.kind == SymbolKind::Method
                && (s.parent.is_none() || s.parent.as_deref() == enclosing);
            if is_global_function || matches_enclosing {
                if let Some(t) = &s.type_ref {
                    return Some(t.clone());
                }
            }
        }
    }

    let matches = view.lookup(name);
    if let Some(occ) = matches
        .iter()
        .copied()
        .find(|m| m.symbol.kind == SymbolKind::Function && m.symbol.parent.is_none())
        && let Some(t) = &occ.symbol.type_ref
    {
        return Some(t.clone());
    }
    if let Some(enclosing_class) = enclosing {
        for ancestor in view.ancestry_chain(enclosing_class) {
            if let Some(occ) = matches.iter().copied().find(|m| {
                m.symbol.kind == SymbolKind::Method
                    && m.symbol.parent.as_deref() == Some(ancestor.as_str())
            }) && let Some(t) = &occ.symbol.type_ref
            {
                return Some(t.clone());
            }
        }
    }
    None
}

/// Resolve the declared `TypeRef` of a member (field/method return/enum
/// variant) in the document symbol table or cross-file index.
fn resolve_member_type_ref(
    class_name: &str,
    member: &str,
    doc: &DocumentData,
    view: &ScopeView,
) -> Option<TypeRef> {
    if let Some(st) = &doc.symbol_table {
        if let Some(sym) = st.lookup_in_class(class_name, member)
            && let Some(t) = &sym.type_ref
        {
            return Some(t.clone());
        }
        if let Some(sym) = st.lookup_in_class(class_name, &format!("{}.{}", class_name, member))
            && let Some(t) = &sym.type_ref
        {
            return Some(t.clone());
        }
    }
    find_member_in_hierarchy(class_name, member, view)
        .and_then(|occ| occ.symbol.type_ref.clone())
}

/// Element type of one index operation: `array<T>[i]` → `T`, `map<K,V>[k]` →
/// `V`, `set<T>` → `T`, C-style `T[N]` → `T`.
fn element_type_ref(ty: &TypeRef) -> Option<TypeRef> {
    match ty {
        TypeRef::Template(name, args) if name == "array" || name == "set" => {
            args.first().cloned()
        }
        TypeRef::Template(name, args) if name == "map" => {
            args.get(1).cloned().or_else(|| args.first().cloned())
        }
        TypeRef::Array(inner, _) => Some((**inner).clone()),
        _ => None,
    }
}

/// Generic template parameter names of a class (from the open document AST or
/// the cross-file index).
fn class_template_params_for(
    class: &str,
    doc: &DocumentData,
    index: &SymbolIndex,
) -> Vec<String> {
    if let Some(program) = doc.program.as_ref() {
        for decl in &program.declarations {
            if let Declaration::Class(c) = decl
                && c.name == class
                && !c.template_params.is_empty()
            {
                return c.template_params.clone();
            }
        }
    }
    index
        .class_template_params
        .get(class)
        .cloned()
        .unwrap_or_default()
}

/// Substitute template parameters in `ty` using the receiver's template
/// arguments (containers and user-defined generic classes).
fn substitute_for_receiver(
    ty: TypeRef,
    receiver: &TypeRef,
    doc: &DocumentData,
    view: &ScopeView,
) -> TypeRef {
    let TypeRef::Template(name, args) = receiver else {
        return ty;
    };
    if args.is_empty() {
        return ty;
    }
    let params: Vec<String> = match name.as_str() {
        "array" | "set" => vec!["T".to_string()],
        "map" => vec!["TKey".to_string(), "TValue".to_string()],
        _ => class_template_params_for(name, doc, view.index()),
    };
    if params.is_empty() {
        return ty;
    }
    let mut map = HashMap::new();
    for (idx, param) in params.into_iter().enumerate() {
        if let Some(arg) = args.get(idx) {
            map.insert(param, arg.clone());
        }
    }
    crate::semantic::substitute_type_params(ty, &map)
}

/// Clone `symbol` with generic template parameters substituted for the
/// receiver instantiation (return/field type, parameters and formatted
/// signature).
fn substituted_member_symbol(
    symbol: &Symbol,
    receiver: &TypeRef,
    doc: &DocumentData,
    view: &ScopeView,
) -> Symbol {
    let mut result = symbol.clone();
    if let Some(t) = &result.type_ref {
        result.type_ref = Some(substitute_for_receiver(t.clone(), receiver, doc, view));
    }
    if !result.parameters.is_empty() {
        result.parameters = result
            .parameters
            .iter()
            .map(|p| {
                let mut p = p.clone();
                p.type_ref = substitute_for_receiver(p.type_ref.clone(), receiver, doc, view);
                p
            })
            .collect();
        result.signature = Some(format_parameters(&result.parameters));
    }
    result
}

/// Resolve the full `TypeRef` of an arbitrary expression (identifier, member
/// access, call, cast, index, literals, `this`/`super`). Preserves template
/// arguments so `array<Foo>[i]` resolves to `Foo`.
fn resolve_expr_type_ref(
    expr: &Expression,
    doc: &DocumentData,
    view: &ScopeView,
    enclosing: Option<&str>,
) -> Option<TypeRef> {
    match expr {
        Expression::Identifier(name, _) => {
            resolve_identifier_type_ref(name, doc, view, enclosing)
        }
        Expression::StringLiteral(_, _) => Some(TypeRef::Primitive("string".to_string())),
        Expression::IntLiteral(_, _) => Some(TypeRef::Primitive("int".to_string())),
        Expression::FloatLiteral(_, _) => Some(TypeRef::Primitive("float".to_string())),
        Expression::BoolLiteral(_, _) => Some(TypeRef::Primitive("bool".to_string())),
        Expression::VectorLiteral(_, _) => Some(TypeRef::Primitive("vector".to_string())),
        Expression::This(_) => enclosing.map(|c| TypeRef::Class(c.to_string())),
        Expression::Super(_) => {
            // In a `modded class X`, `super` refers to the origin `class X` (which
            // the modded declaration merges with); in a plain class it's the parent.
            if enclosing.is_some_and(|c| is_modded_class_doc(c, doc)) {
                enclosing.map(|c| TypeRef::Class(c.to_string()))
            } else {
                enclosing
                    .and_then(|c| view.class_parent(c))
                    .map(TypeRef::Class)
            }
        }
        Expression::MemberAccess { object, member, .. } => {
            let obj_type = resolve_expr_type_ref(object, doc, view, enclosing)?;
            let base = type_ref_base_name(&obj_type);
            let member_type = resolve_member_type_ref(&base, member, doc, view)?;
            Some(substitute_for_receiver(member_type, &obj_type, doc, view))
        }
        Expression::Call { callee, .. } => match callee.as_ref() {
            Expression::Identifier(name, _) => {
                resolve_callable_return_type_ref(name, doc, view, enclosing)
                    .or_else(|| resolve_expr_type_ref(callee, doc, view, enclosing))
            }
            Expression::MemberAccess { object, member, .. } if member == "Cast" => {
                resolve_expr_type_ref(object, doc, view, enclosing)
            }
            _ => resolve_expr_type_ref(callee, doc, view, enclosing),
        },
        Expression::Cast { type_ref, .. } | Expression::New { type_ref, .. } => {
            Some(type_ref.clone())
        }
        Expression::TypeRef(t, _) => Some(t.clone()),
        Expression::Index { object, .. } => {
            let obj_type = resolve_expr_type_ref(object, doc, view, enclosing)?;
            element_type_ref(&obj_type)
        }
        Expression::Ternary {
            then_expr, else_expr, ..
        } => resolve_expr_type_ref(then_expr, doc, view, enclosing)
            .or_else(|| resolve_expr_type_ref(else_expr, doc, view, enclosing)),
        Expression::Binary {
            left,
            operator,
            right,
            ..
        } => {
            let l = resolve_expr_type_ref(left, doc, view, enclosing);
            let r = resolve_expr_type_ref(right, doc, view, enclosing);
            match operator.as_str() {
                "+" => {
                    let ln = l.as_ref().map(type_ref_base_name);
                    let rn = r.as_ref().map(type_ref_base_name);
                    if ln.as_deref() == Some("string") || rn.as_deref() == Some("string") {
                        Some(TypeRef::Primitive("string".to_string()))
                    } else if ln.as_deref() == Some("vector") || rn.as_deref() == Some("vector") {
                        Some(TypeRef::Primitive("vector".to_string()))
                    } else {
                        l.or(r)
                    }
                }
                "-" | "*" | "/" => {
                    if l.as_ref().map(type_ref_base_name).as_deref() == Some("vector")
                        || r.as_ref().map(type_ref_base_name).as_deref() == Some("vector")
                    {
                        Some(TypeRef::Primitive("vector".to_string()))
                    } else {
                        l.or(r)
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// Base-name wrapper around `resolve_expr_type_ref` (kept for hover/goto/
/// implementation callers that only need a class/enum name).
fn resolve_expr_type(
    expr: &Expression,
    doc: &DocumentData,
    view: &ScopeView,
    enclosing: Option<&str>,
) -> Option<String> {
    resolve_expr_type_ref(expr, doc, view, enclosing).map(|t| type_ref_base_name(&t))
}

/// Build the inheritance chain `[class, parent, grandparent, …]`, guarding
/// against cycles (via a step cap).
fn ancestry_chain(class: &str, view: &ScopeView) -> Vec<String> {
    view.ancestry_chain(class)
}

/// Whether `symbol` is a field/method declared directly in `class` (as opposed
/// to a global, a local variable, or a member of another class).
fn is_class_member_of(symbol: &Symbol, class: &str) -> bool {
    matches!(symbol.kind, SymbolKind::Field | SymbolKind::Method)
        && symbol.parent.as_deref() == Some(class)
}

/// Whether a class symbol is a `modded class` declaration (CF/Expansion-style
/// class extension that merges with its origin class of the same name).
fn is_modded(symbol: &Symbol) -> bool {
    symbol.modifiers.iter().any(|m| m == "modded")
}

/// Whether the current document declares `modded class <name>`.
fn is_modded_class_doc(name: &str, doc: &DocumentData) -> bool {
    doc.program.as_ref().is_some_and(|p| {
        p.declarations.iter().any(|d| {
            matches!(
                d,
                Declaration::Class(c)
                    if c.name == name && c.modifiers.iter().any(|m| m == "modded")
            )
        })
    })
}

/// If `position` is on the name of a class declaration (the `class`/`modded
/// class` keyword line) and `symbol_name` equals that class's name, return the
/// class name. Lets goto-def/hover on `modded class X` resolve to the origin
/// `class X` instead of the same-named constructor.
fn class_name_at(program: &Program, position: Position, symbol_name: &str) -> Option<String> {
    let line = position.line as usize + 1;
    let column = position.character as usize + 1;
    for decl in &program.declarations {
        if let Declaration::Class(class) = decl {
            if class.span.start.line == line
                && class.name == symbol_name
                && span_contains(&class.span, line, column)
            {
                return Some(class.name.clone());
            }
        }
    }
    None
}

/// Build a completion item for a member. Enum variants are indexed with a
/// dotted `Enum.Variant` name; strip the enum prefix so the completion offers
/// the bare `Variant`.
fn member_completion_item(symbol: &Symbol) -> CompletionItem {
    let mut item = symbol_to_completion(symbol);
    if symbol.kind == SymbolKind::EnumVariant
        && let Some(parent) = &symbol.parent
    {
        let prefix = format!("{}.", parent);
        item.label = symbol
            .name
            .strip_prefix(&prefix)
            .unwrap_or(&symbol.name)
            .to_string();
    }
    item
}

/// Collect the members of `type_name` (walking the inheritance chain) as
/// completion items, filtered by `partial`. Sources: the cross-file index
/// (for inherited/other-file members) and the current document's symbol table
/// (for members being edited right now).
fn collect_members(
    type_name: &str,
    view: &ScopeView,
    doc: &DocumentData,
    partial: &str,
) -> Vec<CompletionItem> {
    // Build the ancestry chain (type + all ancestors), guarding against cycles.
    let chain = view.ancestry_chain(type_name);

    let mut seen: HashSet<String> = HashSet::new();
    let mut items = Vec::new();

    // 1. From the cross-file index.
    for occs in view.index().by_name.values() {
        for occ in occs {
            if matches!(
                occ.symbol.kind,
                SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
            ) && view.is_visible(occ)
                && let Some(parent) = &occ.symbol.parent
                && chain.contains(parent)
                && seen.insert(occ.symbol.name.clone())
            {
                items.push(member_completion_item(&occ.symbol));
            }
        }
    }

    // 2. From the current document (fresh members, in case the file is mid-edit).
    if let Some(st) = &doc.symbol_table {
        for s in st.get_all_symbols() {
            if matches!(
                s.kind,
                SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
            ) && let Some(parent) = &s.parent
                && chain.contains(parent)
                && seen.insert(s.name.clone())
            {
                items.push(member_completion_item(s));
            }
        }
    }

    // Filter by the partial prefix.
    if !partial.is_empty() {
        items.retain(|i| i.label.starts_with(partial));
    }

    items
}

/// Find the member `name` declared in `class` or any of its ancestors (walking
/// the scoped inheritance chain). Used to resolve a field/method to its
/// definition, including inherited members that live in another file.
fn find_member_in_hierarchy<'a>(
    class: &str,
    name: &str,
    view: &ScopeView<'a>,
) -> Option<&'a IndexedSymbol> {
    view.find_member_in_hierarchy(class, name)
}

/// Whether two URIs refer to the same file, ignoring normalization differences
/// (e.g. `file:///a/b` vs `file:///a/b/` or percent-encoding). Raw-string equal
/// is the fast path; otherwise compare resolved filesystem paths.
fn same_file(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (Url::parse(a), Url::parse(b)) {
        (Ok(ua), Ok(ub)) => match (ua.to_file_path(), ub.to_file_path()) {
            (Ok(pa), Ok(pb)) => pa == pb,
            _ => false,
        },
        _ => false,
    }
}

/// Like `find_member_in_hierarchy`, but skips occurrences from `skip_uri`. Used
/// for `super.Member`: in a `modded class X`, `super` resolves to the origin
/// `class X`, so the member must be found in the origin (or an ancestor), not
/// the modded override living in the current file.
fn find_member_in_hierarchy_skip_uri<'a>(
    class: &str,
    name: &str,
    view: &ScopeView<'a>,
    skip_uri: &str,
) -> Option<&'a IndexedSymbol> {
    view.find_member_in_hierarchy_skip_uri(class, name, skip_uri)
}

const WORKSPACE_SYMBOL_LIMIT: usize = 200;
const WORKSPACE_SYMBOL_MAX_LIMIT: usize = 1000;

fn semantic_kind_to_lsp(kind: &SymbolKind) -> tower_lsp::lsp_types::SymbolKind {
    match kind {
        SymbolKind::Class => tower_lsp::lsp_types::SymbolKind::CLASS,
        SymbolKind::Enum => tower_lsp::lsp_types::SymbolKind::ENUM,
        SymbolKind::Function => tower_lsp::lsp_types::SymbolKind::FUNCTION,
        SymbolKind::Method => tower_lsp::lsp_types::SymbolKind::METHOD,
        SymbolKind::Field => tower_lsp::lsp_types::SymbolKind::FIELD,
        SymbolKind::Variable => tower_lsp::lsp_types::SymbolKind::VARIABLE,
        SymbolKind::Parameter => tower_lsp::lsp_types::SymbolKind::VARIABLE,
        SymbolKind::EnumVariant => tower_lsp::lsp_types::SymbolKind::ENUM_MEMBER,
    }
}

fn location_sort_key(loc: &Location) -> (String, u32, u32, u32, u32) {
    (
        loc.uri.to_string(),
        loc.range.start.line,
        loc.range.start.character,
        loc.range.end.line,
        loc.range.end.character,
    )
}

fn locations_to_goto_response(mut locations: Vec<Location>) -> Option<GotoDefinitionResponse> {
    locations.sort_by_key(location_sort_key);
    locations.dedup_by_key(|loc| location_sort_key(loc));
    match locations.len() {
        0 => None,
        1 => Some(GotoDefinitionResponse::Scalar(locations.remove(0))),
        _ => Some(GotoDefinitionResponse::Array(locations)),
    }
}

/// All classes that transitively derive from `base` (deterministic order).
fn derived_classes(base: &str, view: &ScopeView) -> Vec<String> {
    view.derived_classes(base)
}

fn position_inside_span(span: &Span, position: Position) -> bool {
    let line = position.line as usize + 1;
    let column = position.character as usize + 1;
    span_contains(span, line, column)
}

fn method_implementation_locations(
    base: &str,
    member: &str,
    view: &ScopeView,
    exclude: Option<(&str, &Span)>,
) -> Vec<Location> {
    let mut classes = vec![base.to_string()];
    classes.extend(derived_classes(base, view));
    let mut locations = Vec::new();
    for occ in view.lookup(member) {
        if occ.symbol.kind != SymbolKind::Method {
            continue;
        }
        let Some(parent) = occ.symbol.parent.as_deref() else {
            continue;
        };
        if !classes.iter().any(|c| c == parent) {
            continue;
        }
        if let Some((ex_uri, ex_span)) = exclude
            && same_file(&occ.uri, ex_uri)
            && occ.symbol.span == *ex_span
        {
            continue;
        }
        if let Ok(url) = Url::parse(&occ.uri) {
            locations.push(Location {
                uri: url,
                range: span_to_range(&occ.symbol.span),
            });
        }
    }
    locations.sort_by_key(location_sort_key);
    locations.dedup_by_key(|loc| location_sort_key(loc));
    locations
}

fn class_implementation_locations(base: &str, view: &ScopeView) -> Vec<Location> {
    let mut locations = Vec::new();
    for derived in derived_classes(base, view) {
        for occ in view.lookup(&derived) {
            if occ.symbol.kind == SymbolKind::Class
                && occ.symbol.parent.is_none()
                && let Ok(url) = Url::parse(&occ.uri)
            {
                locations.push(Location {
                    uri: url,
                    range: span_to_range(&occ.symbol.span),
                });
            }
        }
    }
    locations.sort_by_key(location_sort_key);
    locations.dedup_by_key(|loc| location_sort_key(loc));
    locations
}

/// Resolve go-to-implementation targets for the symbol under `position`.
fn implementation_locations(
    doc: &DocumentData,
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    uri: &str,
    position: Position,
    profile: u8,
) -> Vec<Location> {
    let Some(program) = doc.program.as_ref() else {
        return Vec::new();
    };
    let Some(symbol_name) = find_symbol_at_position(&doc.text, position) else {
        return Vec::new();
    };
    let enclosing = enclosing_class(program, position);
    let input_scope = input_scope_for_uri(index, workspace, uri);
    let input_view = ScopeView::new(index, input_scope.clone(), profile);
    let query_scope_for = |identity: &str| -> ModuleScope {
        query_scope_for_identity(index, workspace, uri, identity, &input_scope, profile)
    };

    // 1. Member access / member call: `obj.Method()`.
    if let Some((object_expr, member)) = find_member_access_at(program, position)
        && member == symbol_name
    {
        let Some(obj_type) =
            resolve_expr_type(object_expr, doc, &input_view, enclosing.as_deref())
        else {
            return Vec::new();
        };
        let Some(def) = find_member_in_hierarchy(&obj_type, member, &input_view).cloned() else {
            return Vec::new();
        };
        return match def.symbol.kind {
            SymbolKind::Method => {
                let Some(parent) = def.symbol.parent.as_deref() else {
                    return Vec::new();
                };
                let identity = format!("m:{}:{}", parent, member);
                let query_view = ScopeView::new(index, query_scope_for(&identity), profile);
                method_implementation_locations(parent, member, &query_view, None)
            }
            SymbolKind::Field => def
                .symbol
                .type_ref
                .as_ref()
                .and_then(type_definition_target)
                .map(|target| {
                    let identity = format!("g:{}", target);
                    let query_view = ScopeView::new(index, query_scope_for(&identity), profile);
                    class_implementation_locations(&target, &query_view)
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        };
    }

    // 2. Cursor on a class declaration name (including `modded class X`).
    if class_name_at(program, position, &symbol_name).is_some() {
        let identity = format!("g:{}", symbol_name);
        let query_view = ScopeView::new(index, query_scope_for(&identity), profile);
        return class_implementation_locations(&symbol_name, &query_view);
    }

    // 3. Cursor on a method declaration/name inside the enclosing class (or
    //    an inherited method).
    if let Some(class) = enclosing.as_deref()
        && let Some(def) = find_member_in_hierarchy(class, &symbol_name, &input_view).cloned()
        && def.symbol.kind == SymbolKind::Method
        && let Some(parent) = def.symbol.parent.as_deref()
    {
        let identity = format!("m:{}:{}", parent, &symbol_name);
        let query_view = ScopeView::new(index, query_scope_for(&identity), profile);
        // For a regular class declaration, exclude the declaration under the
        // cursor (it is the base, not an implementation). In `modded class X`
        // the declaration is a merge/override of `X` itself, so include it —
        // otherwise the result depends on whether `implementation` was invoked
        // from the modded override or from the vanilla base declaration.
        let is_modded_decl = is_modded_class_doc(class, doc);
        let exclude = if !is_modded_decl
            && same_file(&def.uri, uri)
            && position_inside_span(&def.symbol.span, position)
        {
            Some((def.uri.as_str(), &def.symbol.span))
        } else {
            None
        };
        return method_implementation_locations(parent, &symbol_name, &query_view, exclude);
    }

    // 4. Cursor on a class name used as a type/value.
    if input_view
        .lookup(&symbol_name)
        .iter()
        .any(|o| o.symbol.kind == SymbolKind::Class && !is_modded(&o.symbol))
    {
        let identity = format!("g:{}", symbol_name);
        let query_view = ScopeView::new(index, query_scope_for(&identity), profile);
        return class_implementation_locations(&symbol_name, &query_view);
    }

    Vec::new()
}

/// Target type name for go-to-type-definition. For `array<Foo>` / `map<K,Foo>`
/// prefers the class argument (`Foo`), falling back to the template name.
fn type_definition_target(t: &TypeRef) -> Option<String> {
    match t {
        TypeRef::Primitive(_) | TypeRef::Auto => None,
        TypeRef::Class(name) => Some(name.clone()),
        TypeRef::Array(inner, _) => type_definition_target(inner),
        TypeRef::Template(name, args) => {
            for arg in args {
                if let Some(target) = type_definition_target(arg) {
                    return Some(target);
                }
            }
            Some(name.clone())
        }
    }
}

fn find_type_definition_location(
    target: &str,
    current_uri: &str,
    view: &ScopeView,
) -> Option<Location> {
    let mut matches: Vec<&IndexedSymbol> = view
        .lookup(target)
        .into_iter()
        .filter(|occ| matches!(occ.symbol.kind, SymbolKind::Class | SymbolKind::Enum))
        .collect();
    if matches.is_empty() {
        return None;
    }
    let index = view.index();
    let preferred = index.preferred_module_for_uri(current_uri);
    matches.sort_by(|a, b| {
        let a_pref = preferred.is_some()
            && index.module_for_uri(&a.uri).map(str::to_string) == preferred;
        let b_pref = preferred.is_some()
            && index.module_for_uri(&b.uri).map(str::to_string) == preferred;
        let a_modded = is_modded(&a.symbol);
        let b_modded = is_modded(&b.symbol);
        (!a_pref, a_modded, &a.uri, a.symbol.span.start.line, a.symbol.span.start.column).cmp(&(
            !b_pref,
            b_modded,
            &b.uri,
            b.symbol.span.start.line,
            b.symbol.span.start.column,
        ))
    });
    let occ = matches[0];
    let url = Url::parse(&occ.uri).ok()?;
    Some(Location {
        uri: url,
        range: span_to_range(&occ.symbol.span),
    })
}

/// Resolve go-to-type-definition for the symbol/expression at `position`.
fn type_definition_location(
    doc: &DocumentData,
    view: &ScopeView,
    uri: &str,
    position: Position,
) -> Option<Location> {
    let symbol_name = find_symbol_at_position(&doc.text, position)?;
    let enclosing = doc
        .program
        .as_ref()
        .and_then(|program| enclosing_class(program, position));

    // 1. Member access: `obj.field` / `obj.method()`.
    if let Some(program) = doc.program.as_ref()
        && let Some((object_expr, member)) = find_member_access_at(program, position)
        && member == symbol_name
    {
        let obj_type = resolve_expr_type(object_expr, doc, view, enclosing.as_deref())?;
        let occ = find_member_in_hierarchy(&obj_type, &symbol_name, view)?;
        let target = occ.symbol.type_ref.as_ref().and_then(type_definition_target)?;
        return find_type_definition_location(&target, uri, view);
    }

    let cursor_line = position.line as usize + 1;

    // 2. Pick the most relevant symbol with this name from the current document:
    //    fields in the enclosing class, the nearest local/parameter declaration
    //    at or above the cursor, then functions/methods.
    let mut best_type: Option<TypeRef> = None;
    let mut best_score: Option<(u8, usize)> = None;
    if let Some(st) = doc.symbol_table.as_ref() {
        for s in st.get_all_symbols() {
            if s.name != symbol_name {
                continue;
            }
            let Some(t) = &s.type_ref else {
                continue;
            };
            let score = match s.kind {
                SymbolKind::Field
                    if s.parent.as_deref() == enclosing.as_deref()
                        || enclosing.is_none() =>
                {
                    (0u8, 0usize)
                }
                SymbolKind::Variable | SymbolKind::Parameter
                    if s.span.start.line <= cursor_line =>
                {
                    (1, usize::MAX - s.span.start.line)
                }
                SymbolKind::Function | SymbolKind::Method => (2, 0),
                SymbolKind::Class | SymbolKind::Enum => (3, 0),
                _ => continue,
            };
            if best_score.is_none_or(|prev| score < prev) {
                best_score = Some(score);
                best_type = Some(t.clone());
            }
        }
    }

    // 3. Fall back to the cross-file index (members of the enclosing class or
    //    globals).
    if best_type.is_none() {
        if let Some(class) = enclosing.as_deref() {
            if let Some(occ) = find_member_in_hierarchy(class, &symbol_name, view) {
                best_type = occ.symbol.type_ref.clone();
            }
        }
        if best_type.is_none() {
            for occ in view.lookup(&symbol_name) {
                if matches!(
                    occ.symbol.kind,
                    SymbolKind::Function
                        | SymbolKind::Variable
                        | SymbolKind::Class
                        | SymbolKind::Enum
                ) {
                    best_type = occ.symbol.type_ref.clone();
                    break;
                }
            }
        }
    }

    if let Some(t) = best_type
        && let Some(target) = type_definition_target(&t)
    {
        return find_type_definition_location(&target, uri, view);
    }

    // 4. Cursor directly on a type name (class/enum/typedef usage).
    if view
        .lookup(&symbol_name)
        .iter()
        .any(|o| matches!(o.symbol.kind, SymbolKind::Class | SymbolKind::Enum))
    {
        return find_type_definition_location(&symbol_name, uri, view);
    }

    None
}

// ---------------------------------------------------------------------------
// Rename helpers (scope-aware via scoped SymbolIndex identity resolution)
// ---------------------------------------------------------------------------

/// Whether `name` is a valid Enforce Script identifier and not a keyword/primitive.
fn is_renameable_identifier(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    !matches!(
        name,
        "class"
            | "enum"
            | "typedef"
            | "extends"
            | "modded"
            | "static"
            | "const"
            | "ref"
            | "autoptr"
            | "proto"
            | "native"
            | "private"
            | "protected"
            | "override"
            | "out"
            | "inout"
            | "new"
            | "delete"
            | "return"
            | "if"
            | "else"
            | "switch"
            | "case"
            | "default"
            | "for"
            | "foreach"
            | "while"
            | "break"
            | "continue"
            | "thread"
            | "true"
            | "false"
            | "null"
            | "this"
            | "super"
            | "int"
            | "float"
            | "bool"
            | "string"
            | "vector"
            | "void"
            | "typename"
            | "auto"
            | "Class"
            | "Managed"
            | "Object"
    )
}

/// All declarations in a program as `(identity, name, exact name span)`.
fn collect_declaration_entries(
    program: &Program,
    uri: &str,
    out: &mut Vec<(String, String, Span)>,
) {
    fn walk_stmt(
        stmt: &Statement,
        uri: &str,
        method_line: usize,
        out: &mut Vec<(String, String, Span)>,
    ) {
        match stmt {
            Statement::VariableDeclaration {
                declarators,
                name_spans,
                ..
            } => {
                for ((name, _), span) in declarators.iter().zip(name_spans.iter()) {
                    out.push((
                        format!("l:{}:{}:{}", uri, method_line, name),
                        name.clone(),
                        span.clone(),
                    ));
                }
            }
            Statement::Block { statements, .. } => {
                for s in statements {
                    walk_stmt(s, uri, method_line, out);
                }
            }
            Statement::If {
                then_branch,
                else_branch,
                ..
            } => {
                walk_stmt(then_branch, uri, method_line, out);
                if let Some(e) = else_branch {
                    walk_stmt(e, uri, method_line, out);
                }
            }
            Statement::Switch {
                pre_case_statements,
                cases,
                ..
            } => {
                for s in pre_case_statements {
                    walk_stmt(s, uri, method_line, out);
                }
                for (_, statements) in cases {
                    for s in statements {
                        walk_stmt(s, uri, method_line, out);
                    }
                }
            }
            Statement::For {
                initializer, body, ..
            } => {
                if let Some(init) = initializer {
                    walk_stmt(init, uri, method_line, out);
                }
                walk_stmt(body, uri, method_line, out);
            }
            Statement::Foreach {
                key_var,
                key_name_span,
                value_var,
                value_name_span,
                body,
                ..
            } => {
                if let (Some((_, name, _)), Some(span)) = (key_var, key_name_span) {
                    out.push((
                        format!("l:{}:{}:{}", uri, method_line, name),
                        name.clone(),
                        span.clone(),
                    ));
                }
                out.push((
                    format!("l:{}:{}:{}", uri, method_line, value_var.1),
                    value_var.1.clone(),
                    value_name_span.clone(),
                ));
                walk_stmt(body, uri, method_line, out);
            }
            Statement::While { body, .. } => walk_stmt(body, uri, method_line, out),
            _ => {}
        }
    }

    let push_method_locals =
        |method: &crate::parser::Method, out: &mut Vec<(String, String, Span)>| {
            let method_line = method.span.start.line;
            for param in &method.parameters {
                out.push((
                    format!("l:{}:{}:{}", uri, method_line, param.name),
                    param.name.clone(),
                    param.name_span.clone(),
                ));
            }
            if let Some(body) = &method.body {
                walk_stmt(body, uri, method_line, out);
            }
        };

    for decl in &program.declarations {
        match decl {
            Declaration::Class(class) => {
                out.push((
                    format!("g:{}", class.name),
                    class.name.clone(),
                    class.name_span.clone(),
                ));
                for field in &class.fields {
                    out.push((
                        format!("m:{}:{}", class.name, field.name),
                        field.name.clone(),
                        field.name_span.clone(),
                    ));
                }
                for method in &class.methods {
                    out.push((
                        format!("m:{}:{}", class.name, method.name),
                        method.name.clone(),
                        method.name_span.clone(),
                    ));
                    push_method_locals(method, out);
                }
            }
            Declaration::Enum(enum_decl) => {
                out.push((
                    format!("g:{}", enum_decl.name),
                    enum_decl.name.clone(),
                    enum_decl.name_span.clone(),
                ));
                for variant in &enum_decl.variants {
                    out.push((
                        format!("m:{}:{}", enum_decl.name, variant.name),
                        variant.name.clone(),
                        variant.name_span.clone(),
                    ));
                }
            }
            Declaration::Typedef(typedef) => {
                out.push((
                    format!("g:{}", typedef.name),
                    typedef.name.clone(),
                    typedef.name_span.clone(),
                ));
            }
            Declaration::Function(method) => {
                out.push((
                    format!("g:{}", method.name),
                    method.name.clone(),
                    method.name_span.clone(),
                ));
                push_method_locals(method, out);
            }
            Declaration::Variable(field) => {
                out.push((
                    format!("g:{}", field.name),
                    field.name.clone(),
                    field.name_span.clone(),
                ));
            }
        }
    }
}

fn word_range_at_position(text: &str, position: Position) -> Option<Range> {
    let line = text.lines().nth(position.line as usize)?;
    let chars: Vec<char> = line.chars().collect();
    let col = position.character as usize;
    if col >= chars.len() {
        return None;
    }
    let mut start = col;
    while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }
    let mut end = col;
    while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
        end += 1;
    }
    if start == end {
        return None;
    }
    Some(Range::new(
        Position::new(position.line, start as u32),
        Position::new(position.line, end as u32),
    ))
}

fn local_types_from_doc(doc: &DocumentData, method: Option<&Span>) -> HashMap<String, String> {
    let mut local_types = HashMap::new();
    let method_line = method.map(|span| span.start.line);
    if let Some(st) = doc.symbol_table.as_ref() {
        for s in st.get_all_symbols() {
            if !matches!(s.kind, SymbolKind::Variable | SymbolKind::Parameter) {
                continue;
            }
            let Some(t) = &s.type_ref else { continue };
            if let Some(method_span) = method
                && (s.span.start.line < method_span.start.line
                    || s.span.start.line > method_span.end.line)
            {
                continue;
            }
            let key = match method_line {
                Some(line) => format!("{}:{}", line, s.name),
                None => s.name.clone(),
            };
            local_types.insert(key, type_ref_base_name(t));
        }
    }
    local_types
}

/// Resolve the scope-aware identity + exact name range under `position`.
/// Declarations are matched directly from the AST (including locals); usages
/// go through the same scoped identity resolution as `references`.
fn resolve_rename_target(
    doc: &DocumentData,
    view: &ScopeView,
    uri: &str,
    position: Position,
) -> Option<(String, String, Range)> {
    let program = doc.program.as_ref()?;
    let mut declarations = Vec::new();
    collect_declaration_entries(program, uri, &mut declarations);
    if let Some((identity, name, span)) = declarations
        .into_iter()
        .find(|(_, _, span)| position_inside_span(span, position))
    {
        return Some((identity, name, span_to_range(&span)));
    }

    let symbol_name = find_symbol_at_position(&doc.text, position)?;
    let range = word_range_at_position(&doc.text, position)?;
    let (role, object_name) = match find_member_context(&doc.text, position) {
        Some((object, _)) if object != symbol_name => {
            (UsageRole::MemberMember, Some(object))
        }
        _ => (UsageRole::Bare, None),
    };
    let method_span = enclosing_method(program, position);
    let local_types = local_types_from_doc(doc, method_span.as_ref());
    let enclosing_class = enclosing_class(program, position);
    let enclosing_method_line = method_span.as_ref().map(|s| s.start.line);
    let usage = IndexedUsage {
        name: symbol_name.clone(),
        uri: uri.to_string(),
        span: Span::new(
            crate::parser::Position::new(0, 0, 0),
            crate::parser::Position::new(0, 0, 0),
        ),
        role,
        object_name,
        enclosing_class,
        enclosing_method_line,
        profiles: view.profile(),
    };
    let identity = view.resolve_usage_identity(&usage, &local_types)?;
    Some((identity, symbol_name, range))
}

/// Resolve the scope-aware identity under `position` (same logic as
/// find-references: member context + enclosing class/method + local types).
fn usage_identity_at_position(
    doc: &DocumentData,
    view: &ScopeView,
    uri: &str,
    position: Position,
) -> Option<String> {
    let symbol_name = find_symbol_at_position(&doc.text, position)?;
    let (role, object_name) = match find_member_context(&doc.text, position) {
        Some((object, _)) if object != symbol_name => {
            (UsageRole::MemberMember, Some(object))
        }
        _ => (UsageRole::Bare, None),
    };
    let enclosing_class = doc
        .program
        .as_ref()
        .and_then(|p| enclosing_class(p, position));
    let method_span = doc
        .program
        .as_ref()
        .and_then(|p| enclosing_method(p, position));
    let enclosing_method_line = method_span.as_ref().map(|s| s.start.line);
    let local_types = local_types_from_doc(doc, method_span.as_ref());
    let usage = IndexedUsage {
        name: symbol_name,
        uri: uri.to_string(),
        span: Span::new(
            crate::parser::Position::new(0, 0, 0),
            crate::parser::Position::new(0, 0, 0),
        ),
        role,
        object_name,
        enclosing_class,
        enclosing_method_line,
        profiles: view.profile(),
    };
    view.resolve_usage_identity(&usage, &local_types)
}

/// Find references for the symbol at `position`: try navigation candidates in
/// preference order and accept the first whose identity yields non-empty
/// locations (skips last-resort fake local identities from inactive branches).
fn reference_locations_for_doc(
    doc: &DocumentData,
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    uri_str: &str,
    position: Position,
    include_declaration: bool,
    active_profile: u8,
) -> Option<Vec<Location>> {
    for candidate in nav_doc_variants(doc, position) {
        let profile = nav_candidate_profile(doc, candidate, active_profile);
        let input_scope = input_scope_for_uri(index, workspace, uri_str);
        let input_view = ScopeView::new(index, input_scope.clone(), profile);
        let Some(identity) = usage_identity_at_position(candidate, &input_view, uri_str, position)
        else {
            continue;
        };
        let query_scope = query_scope_for_identity(
            index,
            workspace,
            uri_str,
            &identity,
            &input_scope,
            profile,
        );
        let query_view = ScopeView::new(index, query_scope, profile);
        let mut locations: Vec<Location> = index
            .identity_occurrences_in_scope_with_view(&query_view, &identity)
            .into_iter()
            .filter_map(|(u, span)| {
                Some(Location {
                    uri: Url::parse(&u).ok()?,
                    range: span_to_range(&span),
                })
            })
            .collect();
        if include_declaration {
            for (decl_uri, span) in collect_identity_declaration_spans_with_view(
                index,
                workspace,
                candidate,
                uri_str,
                &identity,
                &query_view,
                &input_scope,
                profile,
            ) {
                if let Ok(url) = Url::parse(&decl_uri) {
                    locations.push(Location {
                        uri: url,
                        range: span_to_range(&span),
                    });
                }
            }
        }
        if locations.is_empty() {
            continue;
        }
        locations.sort_by_key(location_sort_key);
        locations.dedup_by_key(|loc| location_sort_key(loc));
        return Some(locations);
    }
    None
}

/// Prepare a call hierarchy item for the symbol at `position`, accepting the
/// first candidate whose identity resolves to a callable declaration visible
/// in the document's input scope and profile.
fn prepare_call_hierarchy_for_doc(
    doc: &DocumentData,
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    uri_str: &str,
    position: Position,
    active_profile: u8,
) -> Option<CallHierarchyItem> {
    let target_module = target_module_for_uri(index, workspace, uri_str);
    for candidate in nav_doc_variants(doc, position) {
        let profile = nav_candidate_profile(doc, candidate, active_profile);
        let input_scope = input_scope_for_uri(index, workspace, uri_str);
        let input_view = ScopeView::new(index, input_scope.clone(), profile);
        let Some(identity) = usage_identity_at_position(candidate, &input_view, uri_str, position)
        else {
            continue;
        };
        let Some(occ) = index.declaration_for_identity_in_scope(
            &identity,
            target_module.as_deref(),
            &input_scope,
            profile,
        ) else {
            continue;
        };
        let Some(item) = call_hierarchy_item_in_profile(index, &identity, &occ, profile) else {
            continue;
        };
        return Some(item);
    }
    None
}

/// Module key of a document: workspace config lookup first, index assignment as
/// fallback for not-yet-compiled/open files.
fn target_module_for_uri(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    uri: &str,
) -> Option<String> {
    module_key_for_uri(index, workspace, uri)
}

/// LSP call hierarchy item for a callable declaration. `selection_range` is
/// the exact name token span (falling back to the full span for cached
/// dependency symbols that do not store name spans).
fn call_hierarchy_item(
    index: &SymbolIndex,
    identity: &str,
    occ: &IndexedSymbol,
) -> Option<CallHierarchyItem> {
    let uri = Url::parse(&occ.uri).ok()?;
    let kind = match occ.symbol.kind {
        SymbolKind::Method => tower_lsp::lsp_types::SymbolKind::METHOD,
        SymbolKind::Function => tower_lsp::lsp_types::SymbolKind::FUNCTION,
        _ => return None,
    };
    let name_span = index
        .name_span_for_symbol(&occ.uri, &occ.symbol)
        .unwrap_or_else(|| occ.symbol.span.clone());
    Some(CallHierarchyItem {
        name: occ.symbol.name.clone(),
        kind,
        tags: None,
        detail: occ.symbol.parent.clone(),
        uri,
        range: span_to_range(&occ.symbol.span),
        selection_range: span_to_range(&name_span),
        data: Some(serde_json::json!({
            "identity": identity,
            "line": occ.symbol.span.start.line,
        })),
    })
}

/// Call hierarchy item with the document profile recorded in `data`, so the
/// follow-up `incomingCalls`/`outgoingCalls` requests keep the profile of the
/// document the item was prepared from (including alternate-profile ASTs).
fn call_hierarchy_item_in_profile(
    index: &SymbolIndex,
    identity: &str,
    occ: &IndexedSymbol,
    profile: u8,
) -> Option<CallHierarchyItem> {
    let mut item = call_hierarchy_item(index, identity, occ)?;
    if let Some(serde_json::Value::Object(map)) = item.data.as_mut() {
        map.insert("profile".to_string(), serde_json::json!(profile));
    }
    Some(item)
}

fn call_hierarchy_item_profile(item: &CallHierarchyItem, active_profile: u8) -> u8 {
    let stored = item
        .data
        .as_ref()
        .and_then(|data| data.get("profile"))
        .and_then(|value| value.as_u64())
        .map(|value| value as u8)
        .filter(|profile| *profile != 0 && profile & PROFILE_BOTH != 0);
    stored.unwrap_or(active_profile)
}

/// Parser 1-based start line of the callable represented by a call hierarchy
/// item (from `data`, falling back to the full declaration range).
fn call_hierarchy_item_line(item: &CallHierarchyItem) -> usize {
    if let Some(line) = item
        .data
        .as_ref()
        .and_then(|data| data.get("line"))
        .and_then(|line| line.as_u64())
        && line > 0
    {
        return line as usize;
    }
    item.range.start.line as usize + 1
}

/// Valid callable identity stored in `data.identity` (`m:`/`g:` only).
fn call_hierarchy_data_identity(item: &CallHierarchyItem) -> Option<&str> {
    let identity = item.data.as_ref()?.get("identity")?.as_str()?;
    if identity.starts_with("m:") || identity.starts_with("g:") {
        Some(identity)
    } else {
        None
    }
}

/// Recover the canonical identity from a call hierarchy item: valid
/// `data.identity` (`m:`/`g:`) when present, otherwise by locating the
/// callable declaration at the item's URI/line. Invalid stored identities
/// (`l:`, locals, garbage) are rejected.
fn call_hierarchy_identity_from_item(
    index: &SymbolIndex,
    item: &CallHierarchyItem,
) -> Option<String> {
    let scope = index.global_scope();
    call_hierarchy_identity_from_item_in_scope(index, item, &scope, PROFILE_BOTH)
}

fn call_hierarchy_identity_from_item_in_scope(
    index: &SymbolIndex,
    item: &CallHierarchyItem,
    scope: &ModuleScope,
    profile: u8,
) -> Option<String> {
    if let Some(data) = item.data.as_ref()
        && let Some(value) = data.get("identity")
    {
        let identity = value.as_str()?;
        if identity.starts_with("m:") || identity.starts_with("g:") {
            return Some(identity.to_string());
        }
        return None;
    }
    let decl = index.callable_declaration_at_line_in_scope(
        item.uri.as_str(),
        call_hierarchy_item_line(item),
        scope,
        profile,
    )?;
    identity_for_callable(&decl.symbol)
}

/// Resolve the caller method/function start line for an outgoing call
/// hierarchy request. Prefer a valid `data.identity` (verify its declaration
/// URI and item kind match), falling back to the item's range line when no
/// identity data is present.
fn call_hierarchy_outgoing_caller_line(
    index: &SymbolIndex,
    item: &CallHierarchyItem,
    target_module: Option<&str>,
) -> Option<usize> {
    let scope = index.global_scope();
    call_hierarchy_outgoing_caller_line_in_scope(
        index,
        item,
        target_module,
        &scope,
        PROFILE_BOTH,
    )
}

fn call_hierarchy_outgoing_caller_line_in_scope(
    index: &SymbolIndex,
    item: &CallHierarchyItem,
    target_module: Option<&str>,
    scope: &ModuleScope,
    profile: u8,
) -> Option<usize> {
    if let Some(identity) = call_hierarchy_data_identity(item) {
        let decl =
            index.declaration_for_identity_in_scope(identity, target_module, scope, profile)?;
        if decl.uri != item.uri.as_str() {
            return None;
        }
        let expected_kind = match decl.symbol.kind {
            SymbolKind::Method => tower_lsp::lsp_types::SymbolKind::METHOD,
            SymbolKind::Function => tower_lsp::lsp_types::SymbolKind::FUNCTION,
            _ => return None,
        };
        if item.kind != expected_kind {
            return None;
        }
        return Some(decl.symbol.span.start.line);
    }
    let line = call_hierarchy_item_line(item);
    let decl = index.callable_declaration_at_line_in_scope(
        item.uri.as_str(),
        line,
        scope,
        profile,
    )?;
    Some(decl.symbol.span.start.line)
}

fn call_hierarchy_incoming_calls(
    index: &SymbolIndex,
    identity: &str,
    scope: &ModuleScope,
    profile: u8,
) -> Vec<CallHierarchyIncomingCall> {
    let mut calls = Vec::new();
    for target in index.incoming_calls_for_in_scope(identity, scope, profile) {
        let Some(from) =
            call_hierarchy_item_in_profile(index, &target.identity, &target.declaration, profile)
        else {
            continue;
        };
        let from_ranges = target.spans.iter().map(span_to_range).collect();
        calls.push(CallHierarchyIncomingCall { from, from_ranges });
    }
    calls
}

fn call_hierarchy_outgoing_calls(
    index: &SymbolIndex,
    uri: &str,
    method_line: usize,
    preferred_module: Option<&str>,
    scope: &ModuleScope,
    profile: u8,
) -> Vec<CallHierarchyOutgoingCall> {
    let mut calls = Vec::new();
    for target in
        index.outgoing_calls_for_in_scope(uri, method_line, preferred_module, scope, profile)
    {
        let Some(to) =
            call_hierarchy_item_in_profile(index, &target.identity, &target.declaration, profile)
        else {
            continue;
        };
        let from_ranges = target.spans.iter().map(span_to_range).collect();
        calls.push(CallHierarchyOutgoingCall { to, from_ranges });
    }
    calls
}

fn uri_is_in_dependency_workspace(workspace: Option<&Workspace>, uri: &str) -> bool {
    let Some(path) = Url::parse(uri).ok().and_then(|u| u.to_file_path().ok()) else {
        return false;
    };
    workspace.is_some_and(|ws| ws.dependency_roots.iter().any(|root| path.starts_with(root)))
}

fn uri_is_in_dependency(
    uri: &str,
    workspace: &Arc<RwLock<Option<Workspace>>>,
) -> bool {
    let guard = workspace.read().unwrap();
    uri_is_in_dependency_workspace(guard.as_ref(), uri)
}

/// Declaration spans for an identity from the index (+ the current open AST),
/// filtered to declarations visible in `scope` and `profile`. `input_scope` is
/// the query document's input scope, used to pick the plain/base declaration
/// origin (unrelated duplicate plain classes in other modules stay excluded).
/// Returns `(uri, exact name span)` pairs.
fn collect_identity_declaration_spans_in_scope(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    doc: &DocumentData,
    doc_uri: &str,
    identity: &str,
    scope: &ModuleScope,
    input_scope: &ModuleScope,
    profile: u8,
) -> Vec<(String, Span)> {
    let view = ScopeView::new(index, scope.clone(), profile);
    collect_identity_declaration_spans_with_view(
        index,
        workspace,
        doc,
        doc_uri,
        identity,
        &view,
        input_scope,
        profile,
    )
}

fn collect_identity_declaration_spans_with_view(
    index: &SymbolIndex,
    workspace: Option<&Workspace>,
    doc: &DocumentData,
    doc_uri: &str,
    identity: &str,
    view: &ScopeView<'_>,
    input_scope: &ModuleScope,
    profile: u8,
) -> Vec<(String, Span)> {
    let mut result = Vec::new();

    if identity.starts_with("l:") {
        for (uri, span) in index.local_declaration_spans(identity) {
            if uri == doc_uri {
                result.push((uri.clone(), span.clone()));
            }
        }
        // Latest in-editor text may not be reindexed yet: include its AST.
        if let Some(program) = doc.program.as_ref() {
            let mut entries = Vec::new();
            collect_declaration_entries(program, doc_uri, &mut entries);
            for (ident, _, span) in entries {
                if ident == identity {
                    result.push((doc_uri.to_string(), span));
                }
            }
        }
    } else if let Some(name) = identity.strip_prefix("g:") {
        for occ in index.lookup(name) {
            if occ.symbol.parent.is_none()
                && is_definition_kind(&occ.symbol.kind)
                && view.is_visible(occ)
            {
                let span = index
                    .name_span_for_symbol(&occ.uri, &occ.symbol)
                    .unwrap_or_else(|| occ.symbol.span.clone());
                result.push((occ.uri.clone(), span));
            }
        }
    } else if let Some(rest) = identity.strip_prefix("m:") {
        if let Some((class_name, member)) = rest.split_once(':') {
            let modded_in = |uri: &str| -> bool {
                index.class_decl_is_modded_in_profile(class_name, uri, profile)
            };
            let plain_in = |uri: &str| -> bool {
                index.class_decl_is_plain_in_profile(class_name, uri, profile)
            };
            let current_modded = modded_in(doc_uri)
                || doc.program.as_ref().is_some_and(|program| {
                    program.declarations.iter().any(|decl| {
                        matches!(
                            decl,
                            Declaration::Class(class)
                                if class.name == class_name
                                    && class.modifiers.iter().any(|m| m == "modded")
                        )
                    })
                });
            let preferred_decl = visible_identity_declaration_uri(
                index,
                workspace,
                doc_uri,
                identity,
                input_scope,
                profile,
            );
            let origin_module = preferred_decl
                .as_deref()
                .and_then(|uri| module_key_for_uri(index, workspace, uri));
            let same_origin_module = |uri: &str| -> bool {
                match (
                    module_key_for_uri(index, workspace, uri),
                    origin_module.as_deref(),
                ) {
                    (Some(module), Some(origin)) => module == origin,
                    (None, None) => true,
                    _ => false,
                }
            };
            let container_is_class = index.lookup(class_name).iter().any(|occ| {
                occ.symbol.kind == SymbolKind::Class && occ.symbol.parent.is_none()
            });
            let mut candidates: Vec<String> = vec![member.to_string()];
            candidates.push(format!("{}.{}", class_name, member));
            // `Class` is the implicit root of all Enforce classes: its
            // declarations (Cast/CastTo/ToString) usually live in a dependency
            // root and must be included regardless of module.
            let implicit_root_member = class_name == "Class";
            for candidate in candidates {
                for occ in index.lookup(&candidate) {
                    if occ.symbol.parent.as_deref() != Some(class_name)
                        || !matches!(
                            occ.symbol.kind,
                            SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
                        )
                        || !view.is_visible(occ)
                    {
                        continue;
                    }
                    let include = implicit_root_member
                        || (!container_is_class
                            && (occ.uri == doc_uri || same_origin_module(&occ.uri)))
                        || (plain_in(&occ.uri)
                            && (occ.uri == doc_uri || same_origin_module(&occ.uri)))
                        || modded_in(&occ.uri)
                        || (current_modded && occ.uri == doc_uri);
                    if include {
                        let span = index
                            .name_span_for_symbol(&occ.uri, &occ.symbol)
                            .unwrap_or_else(|| occ.symbol.span.clone());
                        result.push((occ.uri.clone(), span));
                    }
                }
            }
        }
    }

    result.sort_by(|a, b| (a.0.as_str(), a.1.start.offset).cmp(&(b.0.as_str(), b.1.start.offset)));
    result.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    result
}

/// Extract all whole-word occurrences of `name` inside a parser span, as
/// LSP ranges (0-based character columns). Works for both exact identifier
/// spans and multi-token type spans (`array<Foo>` → `Foo`).
fn identifier_ranges_in_span(text: &str, span: &Span, name: &str) -> Vec<Range> {
    let lines: Vec<Vec<char>> = text.lines().map(|l| l.chars().collect()).collect();
    let start_line = span.start.line.saturating_sub(1);
    let end_line = span.end.line.saturating_sub(1);
    let name_chars: Vec<char> = name.chars().collect();
    if name_chars.is_empty() || start_line >= lines.len() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    for line_idx in start_line..=end_line.min(lines.len().saturating_sub(1)) {
        let chars = &lines[line_idx];
        let from = if line_idx == start_line {
            span.start.column.saturating_sub(1)
        } else {
            0
        };
        let to = if line_idx == end_line {
            span.end.column.saturating_sub(1).min(chars.len())
        } else {
            chars.len()
        };
        if from >= to || to > chars.len() {
            continue;
        }
        let mut i = from;
        while i + name_chars.len() <= to {
            if chars[i..i + name_chars.len()] == name_chars[..]
                && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_'))
                && (i + name_chars.len() >= chars.len()
                    || !(chars[i + name_chars.len()].is_alphanumeric()
                        || chars[i + name_chars.len()] == '_'))
            {
                ranges.push(Range::new(
                    Position::new(line_idx as u32, i as u32),
                    Position::new(line_idx as u32, (i + name_chars.len()) as u32),
                ));
                i += name_chars.len();
            } else {
                i += 1;
            }
        }
    }
    ranges
}

fn read_document_text(
    uri: &str,
    documents: &Arc<DashMap<String, DocumentData>>,
) -> Option<String> {
    if let Some(doc) = documents.get(uri) {
        return Some(doc.text.clone());
    }
    let path = Url::parse(uri).ok()?.to_file_path().ok()?;
    std::fs::read_to_string(path).ok()
}

/// Build a scope-aware `WorkspaceEdit` for renaming the symbol at `position`.
/// Returns `Err(message)` for an invalid operation; `Ok(None)` when nothing
/// renameable is under the cursor.
/// Refuse a rename that would collide with an existing name in the target
/// scope (local method scope, class hierarchy, or global scope).
fn rename_collision_error(
    doc: &DocumentData,
    view: &ScopeView,
    uri: &str,
    identity: &str,
    new_name: &str,
) -> Option<String> {
    let index = view.index();
    if let Some(rest) = identity.strip_prefix("l:") {
        let prefix = rest.rsplit_once(':')?.0;
        let new_identity = format!("l:{}:{}", prefix, new_name);
        let in_index = !index.local_declaration_spans(&new_identity).is_empty();
        let in_ast = doc.program.as_ref().is_some_and(|program| {
            let mut entries = Vec::new();
            collect_declaration_entries(program, uri, &mut entries);
            entries.iter().any(|(ident, _, _)| ident == &new_identity)
        });
        if in_index || in_ast {
            return Some(format!("Name '{}' already exists in this local scope", new_name));
        }
        return None;
    }

    if let Some(rest) = identity.strip_prefix("m:") {
        let (class_name, _member) = rest.split_once(':')?;
        let mut classes = view.ancestry_chain(class_name);
        classes.extend(view.derived_classes(class_name));
        classes.sort();
        classes.dedup();
        let in_index = view.lookup(new_name).into_iter().any(|occ| {
            matches!(
                occ.symbol.kind,
                SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
            ) && occ
                .symbol
                .parent
                .as_ref()
                .is_some_and(|parent| classes.contains(parent))
        }) || classes.iter().any(|class| {
            view.lookup(&format!("{}.{}", class, new_name))
                .into_iter()
                .any(|occ| occ.symbol.parent.as_deref() == Some(class.as_str()))
        });
        let in_doc = doc.symbol_table.as_ref().is_some_and(|table| {
            table.get_all_symbols().iter().any(|symbol| {
                matches!(
                    symbol.kind,
                    SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
                ) && symbol.name == new_name
                    && symbol
                        .parent
                        .as_ref()
                        .is_some_and(|parent| classes.contains(parent))
            })
        });
        if in_index || in_doc {
            return Some(format!(
                "Name '{}' already exists in '{}' or its hierarchy",
                new_name, class_name
            ));
        }
        return None;
    }

    if identity.starts_with("g:") {
        let in_index = view.lookup(new_name).into_iter().any(|occ| {
            occ.symbol.parent.is_none() && is_definition_kind(&occ.symbol.kind)
        });
        let in_ast = doc.program.as_ref().is_some_and(|program| {
            let mut entries = Vec::new();
            collect_declaration_entries(program, uri, &mut entries);
            let new_identity = format!("g:{}", new_name);
            entries.iter().any(|(ident, _, _)| ident == &new_identity)
        });
        if in_index || in_ast {
            return Some(format!(
                "Name '{}' is already declared in the global scope",
                new_name
            ));
        }
    }
    None
}

fn build_rename_edit(
    doc: &DocumentData,
    index: &SymbolIndex,
    uri: &str,
    position: Position,
    new_name: &str,
    documents: &Arc<DashMap<String, DocumentData>>,
    workspace: &Arc<RwLock<Option<Workspace>>>,
    active_profile: u8,
) -> std::result::Result<Option<WorkspaceEdit>, String> {
    let workspace_guard = workspace.read().unwrap();
    build_rename_edit_with_workspace(
        doc,
        index,
        uri,
        position,
        new_name,
        documents,
        workspace_guard.as_ref(),
        active_profile,
    )
}

fn build_rename_edit_with_workspace(
    doc: &DocumentData,
    index: &SymbolIndex,
    uri: &str,
    position: Position,
    new_name: &str,
    documents: &Arc<DashMap<String, DocumentData>>,
    workspace_ref: Option<&Workspace>,
    active_profile: u8,
) -> std::result::Result<Option<WorkspaceEdit>, String> {
    if !is_renameable_identifier(new_name) {
        return Err(format!("'{}' is not a valid Enforce Script identifier", new_name));
    }
    if uri_is_in_dependency_workspace(workspace_ref, uri) {
        return Err("Cannot rename symbols declared in dependency roots".to_string());
    }
    let mut resolved: Option<(
        &DocumentData,
        u8,
        ModuleScope,
        String,
        String,
        Range,
    )> = None;
    for candidate in nav_doc_variants(doc, position) {
        let profile = nav_candidate_profile(doc, candidate, active_profile);
        let input_scope = input_scope_for_uri(index, workspace_ref, uri);
        let input_view = ScopeView::new(index, input_scope.clone(), profile);
        if let Some((identity, current_name, range)) =
            resolve_rename_target(candidate, &input_view, uri, position)
        {
            resolved = Some((candidate, profile, input_scope, identity, current_name, range));
            break;
        }
    }
    let Some((candidate, profile, input_scope, identity, current_name, _range)) = resolved else {
        return Err("No renameable symbol at position".to_string());
    };
    if !is_renameable_identifier(&current_name) {
        return Err(format!("'{}' cannot be renamed", current_name));
    }
    if current_name == new_name {
        return Ok(None);
    }
    let query_scope = query_scope_for_identity(
        index,
        workspace_ref,
        uri,
        &identity,
        &input_scope,
        profile,
    );
    let query_view = ScopeView::new(index, query_scope.clone(), profile);
    if let Some(message) = rename_collision_error(candidate, &query_view, uri, &identity, new_name) {
        return Err(message);
    }

    // Renaming a method must also rename overrides in derived classes: their
    // usages resolve to `m:<Derived>:<method>` identities. Include those
    // identities only for classes that actually declare the method.
    let mut target_identities: Vec<String> = vec![identity.clone()];
    if let Some(rest) = identity.strip_prefix("m:")
        && let Some((class_name, member)) = rest.split_once(':')
    {
        let is_method = query_view.lookup(member).into_iter().any(|occ| {
            occ.symbol.kind == SymbolKind::Method
                && occ.symbol.parent.as_deref() == Some(class_name)
        }) || query_view
            .lookup(&format!("{}.{}", class_name, member))
            .into_iter()
            .any(|occ| {
                occ.symbol.kind == SymbolKind::Method
                    && occ.symbol.parent.as_deref() == Some(class_name)
            });
        if is_method {
            for derived in query_view.derived_classes(class_name) {
                let declares = query_view.lookup(member).into_iter().any(|occ| {
                    occ.symbol.kind == SymbolKind::Method
                        && occ.symbol.parent.as_deref() == Some(derived.as_str())
                });
                if declares {
                    target_identities.push(format!("m:{}:{}", derived, member));
                }
            }
        }
    }

    let mut spans_by_uri: HashMap<String, Vec<Span>> = HashMap::new();
    let mut dependency_decl_seen = false;
    let mut decl_count = 0usize;
    for target_identity in &target_identities {
        let decl_spans = collect_identity_declaration_spans_with_view(
            index,
            workspace_ref,
            candidate,
            uri,
            target_identity,
            &query_view,
            &input_scope,
            profile,
        );
        for (decl_uri, span) in decl_spans {
            if uri_is_in_dependency_workspace(workspace_ref, &decl_uri) {
                dependency_decl_seen = true;
                continue;
            }
            decl_count += 1;
            spans_by_uri.entry(decl_uri).or_default().push(span);
        }
        let occurrences =
            index.identity_occurrences_in_scope_with_view(&query_view, target_identity);
        for (occ_uri, span) in occurrences {
            if uri_is_in_dependency_workspace(workspace_ref, &occ_uri) {
                continue;
            }
            spans_by_uri.entry(occ_uri).or_default().push(span);
        }
    }
    if decl_count == 0 {
        if dependency_decl_seen {
            return Err("Cannot rename symbols declared in dependency roots".to_string());
        }
        return Err(format!("Cannot determine declaration for '{}'", current_name));
    }

    let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();
    for (occ_uri, spans) in spans_by_uri {
        let Some(text) = read_document_text(&occ_uri, documents) else {
            continue;
        };
        let Ok(url) = Url::parse(&occ_uri) else {
            continue;
        };
        let mut seen: HashSet<(u32, u32, u32, u32)> = HashSet::new();
        let mut edits: Vec<TextEdit> = Vec::new();
        for span in spans {
            for range in identifier_ranges_in_span(&text, &span, &current_name) {
                let key = (
                    range.start.line,
                    range.start.character,
                    range.end.line,
                    range.end.character,
                );
                if seen.insert(key) {
                    edits.push(TextEdit {
                        range,
                        new_text: new_name.to_string(),
                    });
                }
            }
        }
        if !edits.is_empty() {
            // Apply edits from the end of the file backwards so positions stay valid.
            edits.sort_by(|a, b| {
                (b.range.start.line, b.range.start.character)
                    .cmp(&(a.range.start.line, a.range.start.character))
            });
            changes.insert(url, edits);
        }
    }

    if changes.is_empty() {
        return Ok(None);
    }
    Ok(Some(WorkspaceEdit {
        changes: Some(changes),
        document_changes: None,
        change_annotations: None,
    }))
}

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        let init_start = Instant::now();
        // Discover config.cpp files and build the workspace model from rootUri,
        // falling back to workspaceFolders (clients that omit deprecated rootUri).
        if let Some(uri) = root_uri_from_params(&params) {
            if let Ok(root) = uri.to_file_path() {
                let dependency_roots = extract_dependency_roots(&params.initialization_options);
                let default_defines = extract_default_defines(&params.initialization_options);
                let server_defines = extract_named_string_array(
                    &params.initialization_options,
                    "serverDefines",
                );
                let client_defines = extract_named_string_array(
                    &params.initialization_options,
                    "clientDefines",
                );
                let active_profile = extract_active_profile(&params.initialization_options);
                let index_dependency_usages = extract_bool_option(
                    &params.initialization_options,
                    "indexDependencyUsages",
                    false,
                );
                let cache_env_enabled = !matches!(
                    std::env::var("ENFORCE_LSP_CACHE").ok().as_deref(),
                    Some("0" | "false" | "off" | "FALSE" | "OFF")
                );
                let cache_enabled = extract_bool_option(
                    &params.initialization_options,
                    "cacheEnabled",
                    true,
                ) && cache_env_enabled;
                let launch = LaunchConfig {
                    root: root.clone(),
                    dependency_roots,
                    default_defines,
                    server_defines,
                    client_defines,
                    active_profile,
                    index_dependency_usages,
                    cache_enabled,
                };
                self.active_profile_mask
                    .store(profile_mask_for_name(&launch.active_profile), Ordering::SeqCst);
                let effective = launch.effective_defaults();
                let workspace = Workspace::build(
                    &root,
                    launch.dependency_roots.clone(),
                    effective,
                );
                let ws_gen = bump_generation(
                    &self.workspace_generation,
                    "workspace",
                    "initialize",
                    serde_json::json!({"configs": workspace.configs.len()}),
                );
                event(
                    "init.total",
                    serde_json::json!({
                        "ms": ms(init_start),
                        "root": root.display().to_string(),
                        "dependency_roots": launch.dependency_roots.len(),
                        "default_defines": launch.default_defines.len(),
                        "server_defines": launch.server_defines.len(),
                        "client_defines": launch.client_defines.len(),
                        "active_profile": launch.active_profile,
                        "configs": workspace.configs.len(),
                        "compiled_dirs": workspace.compiled_dirs.len(),
                        "workspace_generation": ws_gen,
                    }),
                );
                *self.all_workspaces.write().unwrap() = vec![workspace.clone()];
                *self.workspace.write().unwrap() = Some(workspace);
                *self.launch.write().unwrap() = Some(launch);
            }
        }
        self.lenient_member_scope.store(
            extract_lenient_member_scope(&params.initialization_options),
            Ordering::Relaxed,
        );
        self.diagnose_dependency_roots.store(
            extract_bool_option(
                &params.initialization_options,
                "diagnoseDependencyRoots",
                false,
            ),
            Ordering::Relaxed,
        );
        {
            let mut set = self.non_moddable_classes.write().unwrap();
            set.clear();
            set.extend(DEFAULT_NON_MODDABLE_CLASSES.iter().map(|s| (*s).to_string()));
            set.extend(extract_named_string_array(
                &params.initialization_options,
                "nonModdableClasses",
            ));
        }
        {
            let severity = params
                .initialization_options
                .as_ref()
                .and_then(|v| v.get("unknownTypeSeverity"))
                .and_then(|v| v.as_str())
                .map(UnknownTypeSeverity::from_str)
                .unwrap_or_default();
            *self.unknown_type_severity.write().unwrap() = severity;
        }
        *self.lint_config.write().unwrap() =
            extract_lint_config(&params.initialization_options);

        Ok(InitializeResult {
            server_info: Some(ServerInfo {
                name: "enforce-script-lsp".to_string(),
                version: Some("0.1.0".to_string()),
            }),
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                completion_provider: Some(CompletionOptions {
                    resolve_provider: Some(false),
                    trigger_characters: Some(vec![".".to_string(), ":".to_string()]),
                    work_done_progress_options: Default::default(),
                    all_commit_characters: None,
                    completion_item: None,
                }),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                signature_help_provider: Some(SignatureHelpOptions {
                    trigger_characters: Some(vec!["(".to_string(), ",".to_string()]),
                    retrigger_characters: None,
                    work_done_progress_options: Default::default(),
                }),
                definition_provider: Some(OneOf::Left(true)),
                references_provider: Some(OneOf::Left(true)),
                call_hierarchy_provider: Some(CallHierarchyServerCapability::Simple(true)),
                document_symbol_provider: Some(OneOf::Left(true)),
                workspace_symbol_provider: Some(OneOf::Left(true)),
                implementation_provider: Some(ImplementationProviderCapability::Simple(true)),
                type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                execute_command_provider: Some(ExecuteCommandOptions {
                    commands: vec![
                        PROFILE_COMMAND.to_string(),
                        WORKSPACE_SYMBOLS_COMMAND.to_string(),
                    ],
                    work_done_progress_options: Default::default(),
                }),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                })),
                folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
                inlay_hint_provider: Some(OneOf::Left(true)),
                semantic_tokens_provider: Some(
                    SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
                        work_done_progress_options: Default::default(),
                        legend: SemanticTokensLegend {
                            token_types: vec![
                                SemanticTokenType::CLASS,
                                SemanticTokenType::ENUM,
                                SemanticTokenType::FUNCTION,
                                SemanticTokenType::METHOD,
                                SemanticTokenType::PROPERTY,
                                SemanticTokenType::VARIABLE,
                                SemanticTokenType::PARAMETER,
                                SemanticTokenType::ENUM_MEMBER,
                            ],
                            token_modifiers: vec![SemanticTokenModifier::DECLARATION],
                        },
                        range: Some(false),
                        full: Some(SemanticTokensFullOptions::Bool(true)),
                    }),
                ),
                ..Default::default()
            },
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        // Build the cross-file symbol index on a blocking thread so the server
        // stays responsive during the (cold) vanilla-pack build.
        let start = Instant::now();
        let launch = self.launch.read().unwrap().clone();
        let overrides = collect_config_overrides(&self.documents);
        // Reuse the workspace already built in `initialize()` (same root,
        // dependency roots, defaults and no unsaved config overrides) for one of
        // the profiles instead of scanning configs/preloads/styles again.
        let seed = if overrides.is_empty() {
            self.workspace.read().unwrap().clone()
        } else {
            None
        };
        let ws = self.workspace.clone();
        let built = tokio::task::spawn_blocking(move || {
            if let Some(launch) = launch {
                return Some(build_workspace_and_index(&launch, &overrides, seed));
            }
            let ws = ws.read().unwrap();
            ws.as_ref().map(|workspace| {
                (
                    workspace.clone(),
                    vec![workspace.clone()],
                    SymbolIndex::build(workspace),
                )
            })
        })
        .await
        .ok()
        .flatten();

        let Some((active_workspace, built_workspaces, mut index)) = built else {
            return;
        };
        let build_ms = ms(start);
        // Deterministic ordering when files were opened/edited while the index
        // was loading/building: apply pending edits on top of the loaded/built
        // index BEFORE installing it, then re-analyze open documents.
        let pending: Vec<(String, String)> = {
            let keys: Vec<String> = self.dirty.iter().map(|d| d.key().clone()).collect();
            let mut edits = Vec::new();
            for key in keys {
                if let Some((_, text)) = self.dirty.remove(&key) {
                    edits.push((key, text));
                }
            }
            edits
        };
        let mut pending_applied = 0usize;
        let mut pending_sorted = pending;
        pending_sorted.sort_by_cached_key(|(uri, _)| {
            let module = Url::parse(uri)
                .ok()
                .and_then(|url| url.to_file_path().ok())
                .and_then(|path| active_workspace.module_key_for(&path))
                .unwrap_or_default();
            (module, uri.clone())
        });
        for (uri, text) in &pending_sorted {
            if is_layout_uri(uri) {
                continue;
            }
            let Ok(url) = Url::parse(uri) else { continue };
            let Ok(path) = url.to_file_path() else { continue };
            let defines_sets =
                Backend::defines_sets_with_profiles_for_path(&path, &built_workspaces);
            let module = active_workspace.module_key_for(&path);
            index.remove_file(uri);
            index.index_text_multi_profiles(uri, text, &defines_sets, true, module);
            pending_applied += 1;
        }
        let n = index.by_name.len();
        *self.workspace.write().unwrap() = Some(active_workspace);
        *self.all_workspaces.write().unwrap() = built_workspaces;
        *self.symbol_index.write().unwrap() = Some(index);
        let index_gen = bump_generation(
            &self.index_generation,
            "index",
            "startup_ready",
            serde_json::json!({"indexed_symbols": n}),
        );

        // Re-analyze documents opened while the index was building, so their
        // diagnostics get cross-file resolution (they were analyzed without it).
        let t = Instant::now();
        self.reanalyze_open_documents().await;
        let reanalyze_ms = ms(t);
        let (env_builds, env_base_builds, env_hits) = {
            let state = self.env_cache.lock().unwrap();
            (state.builds, state.base_builds, state.hits)
        };
        trim_memory("startup_ready");
        event(
            "startup.ready",
            serde_json::json!({
                "indexed_symbols": n,
                "build_ms": build_ms,
                "reanalyze_ms": reanalyze_ms,
                "open_docs": self.documents.len(),
                "pending_edits": pending_applied,
                "env_builds": env_builds,
                "env_base_builds": env_base_builds,
                "env_hits": env_hits,
                "index_generation": index_gen,
                "workspace_generation": self.workspace_generation.load(Ordering::SeqCst),
                "rss_mb": crate::perf_log::rss_mb(),
                "total_ms": crate::perf_log::uptime_ms(),
            }),
        );

        self.client
            .log_message(
                MessageType::INFO,
                format!("Enforce Script LSP initialized ({} indexed symbols)", n),
            )
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri.to_string();
        let version = params.text_document.version;
        let text = params.text_document.text;
        let defines = Self::defines_for_uri(&uri, &self.workspace);
        event(
            "did.open",
            serde_json::json!({
                "uri": uri,
                "version": version,
                "bytes": text.len(),
                "defines_count": defines.len(),
                "defines_hash": defines_fingerprint(&defines),
                "index_ready": self.symbol_index.read().unwrap().is_some(),
                "index_generation": self.index_generation.load(Ordering::SeqCst),
            }),
        );
        self.analyze_document(&uri, &text).await;
        if is_layout_uri(&uri) {
            return;
        }
        // The file's text may differ from the index (edited on disk since start).
        self.dirty.insert(uri.clone(), text);
        self.schedule_reindex();
        if is_config_cpp_uri(&uri) {
            self.schedule_workspace_rebuild();
        }
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri.to_string();
        let version = params.text_document.version;
        if let Some(change) = params.content_changes.into_iter().next() {
            event(
                "did.change",
                serde_json::json!({
                    "uri": uri,
                    "version": version,
                    "bytes": change.text.len(),
                    "index_ready": self.symbol_index.read().unwrap().is_some(),
                    "index_generation": self.index_generation.load(Ordering::SeqCst),
                }),
            );
            self.analyze_document(&uri, &change.text).await;
            if is_layout_uri(&uri) {
                return;
            }
            self.dirty.insert(uri.clone(), change.text);
            self.schedule_reindex();
            if is_config_cpp_uri(&uri) {
                self.schedule_workspace_rebuild();
            }
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri.to_string();
        self.documents.remove(&uri);
        // No open documents left: drop cached GlobalEnvironments and return
        // freed heap pages instead of keeping them for the whole idle period.
        if self.documents.is_empty() && clear_env_cache(&self.env_cache, "no_open_documents") > 0 {
            trim_memory("no_open_documents");
        }
        if is_layout_uri(&uri) || is_config_cpp_uri(&uri) {
            return;
        }
        let Ok(url) = Url::parse(&uri) else { return };
        let Ok(path) = url.to_file_path() else { return };
        // While a dependency-root file is open, its edits/usages are tracked in
        // the index. On close, re-index it from disk with the configured
        // dependency policy (symbols kept; usages kept only when
        // `indexDependencyUsages` is enabled).
        let info = {
            let guard = self.workspace.read().unwrap();
            let Some(ws) = guard.as_ref() else { return };
            if ws.is_compiled(&path) {
                return;
            }
            if !ws.dependency_roots.iter().any(|root| path.starts_with(root)) {
                return;
            }
            Some(ws.module_key_for(&path))
        };
        let Some(module) = info else { return };
        let collect_usages = {
            let guard = self.launch.read().unwrap();
            dependency_usages_enabled(&*guard)
        };
        let defines_sets = {
            let guard = self.all_workspaces.read().unwrap();
            Backend::defines_sets_with_profiles_for_path(&path, &guard)
        };
        let changed = {
            let mut guard = self.symbol_index.write().unwrap();
            let Some(index) = guard.as_mut() else { return };
            let old_sig = index.file_env_signature(&uri);
            index.remove_file(&uri);
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    index.index_text_multi_profiles(
                        &uri,
                        &text,
                        &defines_sets,
                        collect_usages,
                        module,
                    );
                    let new_sig = index.file_env_signature(&uri);
                    old_sig != new_sig
                }
                Err(_) => true,
            }
        };
        let index_gen = if changed {
            Some(bump_generation(
                &self.index_generation,
                "index",
                "dep_close_reindex",
                serde_json::json!({"uri": uri}),
            ))
        } else {
            None
        };
        event(
            "dep_close_reindex",
            serde_json::json!({
                "uri": uri,
                "usages": collect_usages,
                "env_changed": changed,
                "index_generation": index_gen,
            }),
        );
    }

    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        if params.changes.iter().any(|change| {
            let uri = change.uri.to_string();
            is_config_cpp_uri(&uri) || is_style_uri(&uri)
        }) {
            self.schedule_workspace_rebuild();
        }
    }

    async fn execute_command(
        &self,
        params: ExecuteCommandParams,
    ) -> Result<Option<serde_json::Value>> {
        if params.command == PROFILE_COMMAND {
            let profile = params.arguments.first().and_then(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| {
                        value
                            .get("profile")
                            .and_then(|p| p.as_str())
                            .map(str::to_string)
                    })
            });
            let Some(profile) = profile else {
                return Ok(Some(serde_json::Value::Bool(false)));
            };
            let ok = self.set_defines_profile(&profile).await;
            return Ok(Some(serde_json::Value::Bool(ok)));
        }
        if params.command == WORKSPACE_SYMBOLS_COMMAND {
            let query = match parse_workspace_symbol_query(params.arguments.first()) {
                Ok(query) => query,
                Err(message) => {
                    return Err(tower_lsp::jsonrpc::Error::invalid_params(message));
                }
            };
            let mut log = self.request_log("workspace_symbol", String::new());
            log.insert("command", serde_json::json!("workspaceSymbols"));
            log.insert("query", serde_json::json!(query.query));
            let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
            let result = {
                let workspace_guard = self.workspace.read().unwrap();
                let workspace_ref = workspace_guard.as_ref();
                let index_guard = self.symbol_index.read().unwrap();
                let Some(index) = index_guard.as_ref() else {
                    return Ok(Some(serde_json::json!({
                        "symbols": [],
                        "hint": null,
                    })));
                };
                workspace_symbol_search(index, workspace_ref, active_profile, &query)
            };
            log.insert("result_count", serde_json::json!(result.entries.len()));
            return Ok(Some(workspace_symbol_response_json(result)));
        }
        Ok(None)
    }
    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let uri = params.text_document_position.text_document.uri.to_string();
        let _log = self.request_log("completion", uri.clone());
        let position = params.text_document_position.position;

        let items = self.get_completions(&uri, position);
        Ok(Some(CompletionResponse::Array(items)))
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let uri = params.text_document.uri.to_string();
        let _log = self.request_log("semantic_tokens", uri.clone());
        let Some(doc) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let Some(raw) = raw_semantic_tokens_for_doc(&doc) else {
            return Ok(None);
        };

        // Delta-encode (sorted by position).
        let mut data = Vec::with_capacity(raw.len());
        let (mut prev_line, mut prev_col) = (0u32, 0u32);
        for (line, col, len, type_index) in raw {
            let delta_line = line - prev_line;
            let delta_start = if delta_line == 0 { col - prev_col } else { col };
            data.push(SemanticToken {
                delta_line,
                delta_start,
                length: len,
                token_type: type_index,
                token_modifiers_bitset: 1, // declaration
            });
            prev_line = line;
            prev_col = col;
        }

        Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        })))
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = params
            .text_document_position_params
            .text_document
            .uri
            .to_string();
        let mut log = self.request_log("hover", uri.clone());
        let position = params.text_document_position_params.position;
        log.insert("line", serde_json::json!(position.line + 1));
        log.insert("character", serde_json::json!(position.character + 1));
        let line_text = self.documents.get(&uri).and_then(|doc| {
            doc.text
                .lines()
                .nth(position.line as usize)
                .map(|line| line.chars().take(160).collect::<String>())
        });
        let (hover, trace) = self.get_hover_traced(&uri, position);
        log.insert(
            "result",
            serde_json::json!(if hover.is_some() { "hit" } else { "miss" }),
        );
        trace.apply(&mut log);
        if hover.is_none()
            && let Some(line) = line_text
        {
            log.insert("line_text", serde_json::json!(line));
        }
        Ok(hover)
    }

    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        let uri = params
            .text_document_position_params
            .text_document
            .uri
            .to_string();
        let _log = self.request_log("signature_help", uri.clone());
        let position = params.text_document_position_params.position;

        if let Some(doc) = self.documents.get(&uri) {
            let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
            let workspace_guard = self.workspace.read().unwrap();
            let workspace_ref = workspace_guard.as_ref();
            let index_guard = self.symbol_index.read().unwrap();
            let index_ref = index_guard.as_ref();
            for candidate in nav_doc_variants(&doc, position) {
                // Find symbol name at position (would need better parsing to find function being called)
                let Some(symbol_name) = find_symbol_at_position(&candidate.text, position) else {
                    continue;
                };
                if let Some(symbol_table) = candidate.symbol_table.as_ref()
                    && let Some(symbol) = symbol_table.lookup(&symbol_name)
                    && matches!(
                        symbol.kind,
                        crate::semantic::SymbolKind::Function
                            | crate::semantic::SymbolKind::Method
                    )
                {
                    return Ok(Some(signature_help_for_symbol(symbol)));
                }
                let Some(index) = index_ref else {
                    continue;
                };
                let profile = nav_candidate_profile(&doc, candidate, active_profile);
                let scope = input_scope_for_uri(index, workspace_ref, &uri);
                let view = ScopeView::new(index, scope, profile);
                let enclosing = candidate
                    .program
                    .as_ref()
                    .and_then(|program| enclosing_class(program, position));
                let chain = enclosing
                    .as_deref()
                    .map(|class| view.ancestry_chain(class));
                let found = view.lookup(&symbol_name).into_iter().find(|occ| match occ.symbol.kind {
                    SymbolKind::Function => occ.symbol.parent.is_none(),
                    SymbolKind::Method => occ
                        .symbol
                        .parent
                        .as_deref()
                        .is_some_and(|parent| {
                            chain
                                .as_ref()
                                .is_some_and(|chain| chain.iter().any(|c| c == parent))
                        }),
                    _ => false,
                });
                if let Some(occ) = found {
                    return Ok(Some(signature_help_for_symbol(&occ.symbol)));
                }
            }
        }

        Ok(None)
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let uri_str = uri.to_string();
        let _log = self.request_log("goto_definition", uri_str.clone());

        if is_layout_uri(&uri_str) {
            return Ok(self
                .layout_goto_definition(&uri_str, position)
                .map(GotoDefinitionResponse::Scalar));
        }

        let Some(doc) = self.documents.get(&uri_str) else {
            return Ok(None);
        };
        let lenient = self.lenient_member_scope.load(Ordering::Relaxed);
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let index_ref = index_guard.as_ref();
        for candidate in nav_doc_variants(&doc, position) {
            if let Some(location) =
                self.widget_reference_location(candidate, position, workspace_ref)
            {
                return Ok(Some(GotoDefinitionResponse::Scalar(location)));
            }
            let profile = nav_candidate_profile(&doc, candidate, active_profile);
            if let Some(location) = Self::goto_definition_in_doc(
                &uri,
                &uri_str,
                candidate,
                position,
                index_ref,
                workspace_ref,
                profile,
                lenient,
            ) {
                return Ok(Some(GotoDefinitionResponse::Scalar(location)));
            }
        }
        Ok(None)
    }

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let uri = params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;
        let uri_str = uri.to_string();
        let _log = self.request_log("references", uri_str.clone());

        let Some(doc) = self.documents.get(&uri_str) else {
            return Ok(None);
        };
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let Some(index) = index_guard.as_ref() else {
            return Ok(None);
        };
        Ok(reference_locations_for_doc(
            &doc,
            index,
            workspace_ref,
            &uri_str,
            position,
            params.context.include_declaration,
            active_profile,
        ))
    }

    async fn prepare_call_hierarchy(
        &self,
        params: CallHierarchyPrepareParams,
    ) -> Result<Option<Vec<CallHierarchyItem>>> {
        let uri = params
            .text_document_position_params
            .text_document
            .uri;
        let position = params.text_document_position_params.position;
        let uri_str = uri.to_string();
        let _log = self.request_log("prepare_call_hierarchy", uri_str.clone());
        let Some(doc) = self.documents.get(&uri_str) else {
            return Ok(None);
        };
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let Some(index) = index_guard.as_ref() else {
            return Ok(None);
        };
        let item = prepare_call_hierarchy_for_doc(
            &doc,
            index,
            workspace_ref,
            &uri_str,
            position,
            active_profile,
        );
        Ok(item.map(|item| vec![item]))
    }

    async fn incoming_calls(
        &self,
        params: CallHierarchyIncomingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
        let item = params.item;
        let uri_str = item.uri.to_string();
        let _log = self.request_log("incoming_calls", uri_str);
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let profile = call_hierarchy_item_profile(&item, active_profile);
        let item_uri = item.uri.as_str().to_string();
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let Some(index) = index_guard.as_ref() else {
            return Ok(None);
        };
        let input_scope = input_scope_for_uri(index, workspace_ref, &item_uri);
        let Some(identity) =
            call_hierarchy_identity_from_item_in_scope(index, &item, &input_scope, profile)
        else {
            return Ok(None);
        };
        let query_scope = query_scope_for_identity(
            index,
            workspace_ref,
            &item_uri,
            &identity,
            &input_scope,
            profile,
        );
        Ok(Some(call_hierarchy_incoming_calls(
            index,
            &identity,
            &query_scope,
            profile,
        )))
    }

    async fn outgoing_calls(
        &self,
        params: CallHierarchyOutgoingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        let item = params.item;
        let uri_str = item.uri.to_string();
        let _log = self.request_log("outgoing_calls", uri_str.clone());
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let profile = call_hierarchy_item_profile(&item, active_profile);
        let item_uri = item.uri.as_str().to_string();
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let Some(index) = index_guard.as_ref() else {
            return Ok(None);
        };
        let target_module = target_module_for_uri(index, workspace_ref, &item_uri);
        let input_scope = input_scope_for_uri(index, workspace_ref, &item_uri);
        let Some(method_line) = call_hierarchy_outgoing_caller_line_in_scope(
            index,
            &item,
            target_module.as_deref(),
            &input_scope,
            profile,
        ) else {
            return Ok(None);
        };
        let calls = call_hierarchy_outgoing_calls(
            index,
            &item_uri,
            method_line,
            target_module.as_deref(),
            &input_scope,
            profile,
        );
        Ok(Some(calls))
    }

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri.to_string();
        let _log = self.request_log("document_symbol", uri.clone());
        let symbols = self.get_document_symbols(&uri);

        Ok(Some(DocumentSymbolResponse::Nested(symbols)))
    }

    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<Vec<SymbolInformation>>> {
        let mut log = self.request_log("workspace_symbol", String::new());
        log.insert("query", serde_json::json!(params.query));
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let Some(index) = index_guard.as_ref() else {
            return Ok(None);
        };
        let query = WorkspaceSymbolQuery::default_search(params.query.trim());
        let result = workspace_symbol_search(index, workspace_ref, active_profile, &query);
        log.insert(
            "result_count",
            serde_json::json!(result.entries.len()),
        );
        Ok(Some(
            result
                .entries
                .into_iter()
                .map(|entry| entry.info)
                .collect(),
        ))
    }

    async fn goto_implementation(
        &self,
        params: request::GotoImplementationParams,
    ) -> Result<Option<request::GotoImplementationResponse>> {
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let uri_str = uri.to_string();
        let _log = self.request_log("goto_implementation", uri_str.clone());
        let Some(doc) = self.documents.get(&uri_str) else {
            return Ok(None);
        };
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let Some(index) = index_guard.as_ref() else {
            return Ok(None);
        };
        for candidate in nav_doc_variants(&doc, position) {
            let profile = nav_candidate_profile(&doc, candidate, active_profile);
            let locations = implementation_locations(
                candidate,
                index,
                workspace_ref,
                &uri_str,
                position,
                profile,
            );
            if !locations.is_empty() {
                return Ok(locations_to_goto_response(locations));
            }
        }
        Ok(None)
    }

    async fn goto_type_definition(
        &self,
        params: request::GotoTypeDefinitionParams,
    ) -> Result<Option<request::GotoTypeDefinitionResponse>> {
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let uri_str = uri.to_string();
        let _log = self.request_log("goto_type_definition", uri_str.clone());
        let Some(doc) = self.documents.get(&uri_str) else {
            return Ok(None);
        };
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let Some(index) = index_guard.as_ref() else {
            return Ok(None);
        };
        for candidate in nav_doc_variants(&doc, position) {
            let profile = nav_candidate_profile(&doc, candidate, active_profile);
            let input_scope = input_scope_for_uri(index, workspace_ref, &uri_str);
            let view = ScopeView::new(index, input_scope, profile);
            if let Some(location) =
                type_definition_location(candidate, &view, &uri_str, position)
            {
                return Ok(Some(GotoDefinitionResponse::Scalar(location)));
            }
        }
        Ok(None)
    }

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri = params.text_document.uri.to_string();
        let _log = self.request_log("code_action", uri.clone());
        let Some(doc) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let mut actions: Vec<CodeActionOrCommand> = Vec::new();
        let mut seen_lines: HashSet<u32> = HashSet::new();
        for diag in &params.context.diagnostics {
            if !diag.message.contains("Missing ';'") {
                continue;
            }
            let line = diag.range.start.line;
            if !seen_lines.insert(line) {
                continue;
            }
            let Some(edit) = missing_semicolon_edit(&doc.text, line) else {
                continue;
            };
            let mut changes = HashMap::new();
            changes.insert(params.text_document.uri.clone(), vec![edit]);
            actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: "Add missing ';'".to_string(),
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: Some(vec![diag.clone()]),
                edit: Some(WorkspaceEdit {
                    changes: Some(changes),
                    document_changes: None,
                    change_annotations: None,
                }),
                command: None,
                is_preferred: Some(true),
                disabled: None,
                data: None,
            }));
        }
        if actions.is_empty() {
            Ok(None)
        } else {
            Ok(Some(actions))
        }
    }

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        let uri = params.text_document.uri;
        let position = params.position;
        let uri_str = uri.to_string();
        let _log = self.request_log("prepare_rename", uri_str.clone());
        let Some(doc) = self.documents.get(&uri_str) else {
            return Ok(None);
        };
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let Some(index) = index_guard.as_ref() else {
            return Ok(None);
        };
        let mut resolved: Option<(
            &DocumentData,
            u8,
            ModuleScope,
            String,
            String,
            Range,
        )> = None;
        for candidate in nav_doc_variants(&doc, position) {
            let profile = nav_candidate_profile(&doc, candidate, active_profile);
            let input_scope = input_scope_for_uri(index, workspace_ref, &uri_str);
            let input_view = ScopeView::new(index, input_scope.clone(), profile);
            if let Some((identity, name, range)) =
                resolve_rename_target(candidate, &input_view, &uri_str, position)
            {
                resolved = Some((candidate, profile, input_scope, identity, name, range));
                break;
            }
        }
        let Some((candidate, profile, input_scope, identity, name, range)) = resolved else {
            return Ok(None);
        };
        if !is_renameable_identifier(&name) || uri_is_in_dependency_workspace(workspace_ref, &uri_str)
        {
            return Ok(None);
        }
        let query_scope = query_scope_for_identity(
            index,
            workspace_ref,
            &uri_str,
            &identity,
            &input_scope,
            profile,
        );
        let query_view = ScopeView::new(index, query_scope, profile);
        let decls = collect_identity_declaration_spans_with_view(
            index,
            workspace_ref,
            candidate,
            &uri_str,
            &identity,
            &query_view,
            &input_scope,
            profile,
        );
        if decls.is_empty()
            || decls
                .iter()
                .all(|(decl_uri, _)| uri_is_in_dependency_workspace(workspace_ref, decl_uri))
        {
            return Ok(None);
        }
        Ok(Some(PrepareRenameResponse::RangeWithPlaceholder {
            range,
            placeholder: name,
        }))
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let uri = params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;
        let uri_str = uri.to_string();
        let _log = self.request_log("rename", uri_str.clone());
        let Some(doc) = self.documents.get(&uri_str) else {
            return Ok(None);
        };
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        let Some(index) = index_guard.as_ref() else {
            return Ok(None);
        };
        match build_rename_edit_with_workspace(
            &doc,
            index,
            &uri_str,
            position,
            &params.new_name,
            &self.documents,
            workspace_ref,
            active_profile,
        ) {
            Ok(edit) => Ok(edit),
            Err(message) => Err(tower_lsp::jsonrpc::Error::invalid_params(message)),
        }
    }

    async fn folding_range(&self, params: FoldingRangeParams) -> Result<Option<Vec<FoldingRange>>> {
        let uri = params.text_document.uri.to_string();
        let _log = self.request_log("folding_range", uri.clone());
        let ranges = self
            .documents
            .get(&uri)
            .map(|doc| folding_ranges_for_doc(&doc))
            .unwrap_or_default();
        Ok(Some(ranges))
    }

    async fn inlay_hint(&self, params: InlayHintParams) -> Result<Option<Vec<InlayHint>>> {
        let uri = params.text_document.uri.to_string();
        let _log = self.request_log("inlay_hint", uri.clone());
        let Some(doc) = self.documents.get(&uri) else {
            return Ok(None);
        };
        let active_profile = self.active_profile_mask.load(Ordering::Relaxed);
        let workspace_guard = self.workspace.read().unwrap();
        let workspace_ref = workspace_guard.as_ref();
        let index_guard = self.symbol_index.read().unwrap();
        Ok(inlay_hints_for_doc(
            &uri,
            &doc,
            workspace_ref,
            index_guard.as_ref(),
            params.range,
            active_profile,
        ))
    }
}

impl Backend {
    fn goto_definition_in_doc(
        uri: &Url,
        uri_str: &str,
        doc: &DocumentData,
        position: Position,
        index: Option<&SymbolIndex>,
        workspace: Option<&Workspace>,
        profile: u8,
        lenient: bool,
    ) -> Option<Location> {
        let symbol_name = find_symbol_at_position(&doc.text, position)?;
        let view = index.map(|idx| {
            let scope = input_scope_for_uri(idx, workspace, uri_str);
            ScopeView::new(idx, scope, profile)
        });

        // 1. Member access (`obj.name`): resolve the member via the OBJECT's type
        //    (not the enclosing class), including inherited members.
        if let Some(program) = doc.program.as_ref()
            && let Some((object_expr, member)) = find_member_access_at(program, position)
        {
            if let Some(view) = view.as_ref() {
                let enclosing = enclosing_class(program, position);
                let is_super = matches!(object_expr, Expression::Super(_));
                if let Some(type_name) =
                    resolve_expr_type(object_expr, doc, view, enclosing.as_deref())
                {
                    // `super.Member` resolves to the origin/parent declaration, not
                    // the modded override living in the current file.
                    if is_super {
                        if let Some(occ) =
                            find_member_in_hierarchy_skip_uri(&type_name, member, view, uri_str)
                            && let Ok(url) = Url::parse(&occ.uri)
                        {
                            return Some(Location {
                                uri: url,
                                range: span_to_range(&occ.symbol.span),
                            });
                        }
                        return None;
                    }
                    if let Some(symbol_table) = doc.symbol_table.as_ref()
                        && let Some(symbol) = symbol_table.lookup_in_class(&type_name, member)
                    {
                        return Some(Location {
                            uri: uri.clone(),
                            range: span_to_range(&symbol.span),
                        });
                    }
                    if let Some(occ) = find_member_in_hierarchy(&type_name, member, view)
                        && let Ok(url) = Url::parse(&occ.uri)
                    {
                        return Some(Location {
                            uri: url,
                            range: span_to_range(&occ.symbol.span),
                        });
                    }
                }
            }
            // A member access we couldn't resolve — don't fall through to a
            // same-named global or unrelated member.
            return None;
        }

        // 1.5. Cursor on a `modded class X` declaration name: resolve to the
        //      origin (non-modded) `class X` instead of the same-named constructor.
        if let Some(program) = doc.program.as_ref()
            && let Some(name) = class_name_at(program, position, &symbol_name)
            && is_modded_class_doc(&name, doc)
        {
            if let Some(view) = view.as_ref() {
                let best = view
                    .lookup(&name)
                    .into_iter()
                    .find(|m| m.symbol.kind == SymbolKind::Class && !is_modded(&m.symbol));
                if let Some(m) = best
                    && let Ok(url) = Url::parse(&m.uri)
                {
                    return Some(Location {
                        uri: url,
                        range: span_to_range(&m.symbol.span),
                    });
                }
            }
            // No origin indexed yet — don't fall through to the constructor.
            return None;
        }

        // 2. Bare identifier: the enclosing class (and ancestors), then globals.
        if let Some(class) = doc
            .program
            .as_ref()
            .and_then(|p| enclosing_class(p, position))
        {
            if let Some(symbol_table) = doc.symbol_table.as_ref()
                && let Some(symbol) = symbol_table.lookup_in_class(&class, &symbol_name)
            {
                return Some(Location {
                    uri: uri.clone(),
                    range: span_to_range(&symbol.span),
                });
            }
            if let Some(view) = view.as_ref()
                && let Some(occ) = find_member_in_hierarchy(&class, &symbol_name, view)
                && let Ok(url) = Url::parse(&occ.uri)
            {
                return Some(Location {
                    uri: url,
                    range: span_to_range(&occ.symbol.span),
                });
            }
        }

        // 3. Local: current document's symbol table (globals).
        if let Some(symbol_table) = doc.symbol_table.as_ref()
            && let Some(symbol) = symbol_table.lookup(&symbol_name)
        {
            return Some(Location {
                uri: uri.clone(),
                range: span_to_range(&symbol.span),
            });
        }

        // 4. Cross-file: a global symbol (class/enum/function/variable). Only in
        //    lenient mode do we also fall back to a same-named member of another class.
        if let Some(view) = view.as_ref() {
            let matches = view.lookup(&symbol_name);
            let best = matches
                .iter()
                .copied()
                .find(|m| is_definition_kind(&m.symbol.kind))
                .or_else(|| if lenient { matches.first().copied() } else { None });
            if let Some(m) = best
                && let Ok(url) = Url::parse(&m.uri)
            {
                return Some(Location {
                    uri: url,
                    range: span_to_range(&m.symbol.span),
                });
            }
        }

        None
    }

}

/// Build a Quick Fix insertion `;` at the end of code on `line` (0-based),
/// before trailing whitespace/comments. Returns `None` if the line is blank or
/// already ends with `;`.
fn missing_semicolon_edit(text: &str, line: u32) -> Option<TextEdit> {
    let line_text = text.lines().nth(line as usize)?;
    let chars: Vec<char> = line_text.chars().collect();
    let mut in_string = false;
    let mut escaped = false;
    let mut comment_start = None;
    for (idx, ch) in chars.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if *ch == '\\' {
                escaped = true;
            } else if *ch == '"' {
                in_string = false;
            }
            continue;
        }
        if *ch == '"' {
            in_string = true;
        } else if *ch == '/' && chars.get(idx + 1) == Some(&'/') {
            comment_start = Some(idx);
            break;
        }
    }
    let mut end = comment_start.unwrap_or(chars.len());
    while end > 0 && chars[end - 1].is_whitespace() {
        end -= 1;
    }
    if end == 0 || matches!(chars[end - 1], ';' | '{' | '}') {
        return None;
    }
    let pos = Position::new(line, end as u32);
    Some(TextEdit {
        range: Range::new(pos, pos),
        new_text: ";".to_string(),
    })
}

pub(crate) const DEFAULT_NON_MODDABLE_CLASSES: &[&str] =
    crate::non_moddable::NON_MODDABLE_ENGINE_CLASSES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScriptModule {
    Core,
    GameLib,
    Game,
    World,
    Mission,
}

impl ScriptModule {
    fn label(self) -> &'static str {
        match self {
            ScriptModule::Core => "Core",
            ScriptModule::GameLib => "GameLib",
            ScriptModule::Game => "Game",
            ScriptModule::World => "World",
            ScriptModule::Mission => "Mission",
        }
    }

    fn dir(self) -> &'static str {
        match self {
            ScriptModule::Core => "1_Core",
            ScriptModule::GameLib => "2_GameLib",
            ScriptModule::Game => "3_Game",
            ScriptModule::World => "4_World",
            ScriptModule::Mission => "5_Mission",
        }
    }
}

/// Derive the Enforce script module from a file path segment
/// (`1_Core`/`2_GameLib`/`3_Game`/`4_World`/`5_Mission`, case-insensitive).
/// Uses the deepest matching segment; returns `None` for non-standard paths.
fn script_module_from_path(path: &std::path::Path) -> Option<ScriptModule> {
    let mut module = None;
    for component in path.components() {
        let Some(text) = component.as_os_str().to_str() else {
            continue;
        };
        module = match text.to_ascii_lowercase().as_str() {
            "1_core" => Some(ScriptModule::Core),
            "2_gamelib" => Some(ScriptModule::GameLib),
            "3_game" => Some(ScriptModule::Game),
            "4_world" => Some(ScriptModule::World),
            "5_mission" => Some(ScriptModule::Mission),
            _ => module,
        };
    }
    module
}

fn script_module_from_uri(uri: &str) -> Option<ScriptModule> {
    let path = Url::parse(uri).ok()?.to_file_path().ok()?;
    script_module_from_path(&path)
}

/// Validate `modded class` declarations:
/// 1. Engine classes can never be modded.
/// 2. The modded class must live in the same script module (Game/World/Mission)
///    as the original class declaration, otherwise Enfusion reports
///    `Unknown type 'X'` when compiling that module.
fn uri_path_buf(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok()?.to_file_path().ok()
}

fn uri_path_display(uri: &str) -> String {
    match uri_path_buf(uri) {
        Some(path) => path.display().to_string(),
        None => uri.to_string(),
    }
}

fn module_label_for_uri(ws: &Workspace, index: &SymbolIndex, uri: &str) -> String {
    if let Some(module) = index.module_for_uri(uri) {
        return ws.module_display_name(module);
    }
    let Some(path) = uri_path_buf(uri) else {
        return String::from("unknown");
    };
    if let Some(module) = ws.module_key_for(&path) {
        return ws.module_display_name(&module);
    }
    if ws.is_dependency_path(&path) {
        for root in &ws.dependency_roots {
            if let Ok(rel) = path.strip_prefix(root) {
                if let Some(first) = rel.components().next() {
                    return first.as_os_str().to_string_lossy().into_owned();
                }
                if let Some(name) = root.file_name() {
                    return name.to_string_lossy().into_owned();
                }
            }
        }
    }
    String::from("unknown")
}

fn duplicate_class_diagnostic(
    class: &Class,
    other_path: &str,
    other_line: usize,
    other_module: &str,
) -> Diagnostic {
    Diagnostic {
        range: span_to_range(&class.name_span),
        severity: Some(DiagnosticSeverity::ERROR),
        code: None,
        code_description: None,
        source: Some("enforce-script-lsp".to_string()),
        message: format!(
            "Duplicate plain class '{}': also declared at {}:{} ({})",
            class.name, other_path, other_line, other_module
        ),
        related_information: None,
        tags: None,
        data: None,
    }
}

/// ERROR diagnostics for plain classes declared more than once in the query
/// scope (declaration module closure + dependent modules) of `uri` and the
/// active profile. Only compiled project files produce diagnostics
/// (dependency-root/uncompiled files stay quiet); the
/// current file's own declarations come from `program`, other files from the
/// index (occurrences in the current URI are skipped so stale index copies
/// never self-conflict).
fn duplicate_class_diagnostics(
    program: &Program,
    uri: &str,
    ws: &Workspace,
    index: &SymbolIndex,
    profile: u8,
    suppressed_dependency: bool,
) -> Vec<Diagnostic> {
    if suppressed_dependency {
        return Vec::new();
    }
    let Some(path) = uri_path_buf(uri) else {
        return Vec::new();
    };
    if ws.is_dependency_path(&path) || !ws.is_compiled(&path) {
        return Vec::new();
    }
    let Some(module) = ws.module_key_for(&path) else {
        return Vec::new();
    };
    let scope = ws.symbol_query_scope_for_module(&module);
    let current_path = path.display().to_string();
    let current_module = ws.module_display_name(&module);
    let plain_classes: Vec<&Class> = program
        .declarations
        .iter()
        .filter_map(|decl| match decl {
            Declaration::Class(class)
                if !class.modifiers.iter().any(|m| m == "modded") =>
            {
                Some(class)
            }
            _ => None,
        })
        .collect();
    let mut diagnostics = Vec::new();
    for (idx, class) in plain_classes.iter().enumerate() {
        let mut duplicates: Vec<(String, usize, String)> = Vec::new();
        for (other_idx, other) in plain_classes.iter().enumerate() {
            if other_idx != idx && other.name == class.name {
                duplicates.push((
                    current_path.clone(),
                    other.name_span.start.line,
                    current_module.clone(),
                ));
            }
        }
        for occ in index.lookup_in_scope(&class.name, &scope, profile) {
            if same_uri(&occ.uri, uri)
                || occ.symbol.kind != SymbolKind::Class
                || occ.symbol.parent.is_some()
                || is_modded(&occ.symbol)
            {
                continue;
            }
            duplicates.push((
                uri_path_display(&occ.uri),
                occ.symbol.span.start.line,
                module_label_for_uri(ws, index, &occ.uri),
            ));
        }
        duplicates.sort();
        duplicates.dedup();
        for (other_path, other_line, other_module) in duplicates {
            diagnostics.push(duplicate_class_diagnostic(
                class,
                &other_path,
                other_line,
                &other_module,
            ));
        }
    }
    diagnostics
}

fn modded_class_diagnostics(
    program: &Program,
    index: Option<&SymbolIndex>,
    uri: &str,
    non_moddable: &HashSet<String>,
) -> Vec<Diagnostic> {
    let current_module = script_module_from_uri(uri);
    let mut diagnostics = Vec::new();
    for decl in &program.declarations {
        let Declaration::Class(class) = decl else {
            continue;
        };
        if !class.modifiers.iter().any(|m| m == "modded") {
            continue;
        }
        let line = class.span.start.line;
        // Non-moddable engine classes are reported as parser errors in
        // `Parser::parse_class` (recoverable critical error). Skip the module
        // mismatch check here to avoid a secondary/cascade diagnostic.
        if non_moddable.contains(&class.name) {
            continue;
        }
        let (Some(index), Some(current)) = (index, current_module) else {
            continue;
        };
        let declaration_modules: Vec<ScriptModule> = index
            .lookup(&class.name)
            .iter()
            .filter(|occ| occ.symbol.kind == SymbolKind::Class && !is_modded(&occ.symbol))
            .filter_map(|occ| script_module_from_uri(&occ.uri))
            .collect();
        if !declaration_modules.is_empty() && !declaration_modules.contains(&current) {
            let declared = declaration_modules[0];
            diagnostics.push(create_diagnostic(
                format!(
                    "modded class '{}' is declared in module '{}' ({}), but file belongs to '{}' ({}) at line {}",
                    class.name,
                    declared.label(),
                    declared.dir(),
                    current.label(),
                    current.dir(),
                    line
                ),
                DiagnosticSeverity::ERROR,
            ));
        }
    }
    diagnostics
}

fn lsp_position(start: &crate::parser::Position) -> Position {
    Position::new(
        start.line.saturating_sub(1) as u32,
        start.column.saturating_sub(1) as u32,
    )
}

fn position_in_range(position: Position, range: Range) -> bool {
    let after_start = position.line > range.start.line
        || (position.line == range.start.line && position.character >= range.start.character);
    let before_end = position.line < range.end.line
        || (position.line == range.end.line && position.character <= range.end.character);
    after_start && before_end
}

/// Resolve parameter list of a call target (identifier function/method or
/// `object.Member(...)` through the object's static type).
fn callable_parameters(
    callee: &Expression,
    doc: &DocumentData,
    view: Option<&ScopeView>,
    enclosing: Option<&str>,
) -> Option<Vec<Parameter>> {
    match callee {
        Expression::Identifier(name, _) => {
            if let Some(st) = &doc.symbol_table {
                for s in st.get_all_symbols() {
                    if s.name != *name
                        || !matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
                    {
                        continue;
                    }
                    let is_global = s.kind == SymbolKind::Function && s.parent.is_none();
                    let matches_enclosing = s.kind == SymbolKind::Method
                        && (s.parent.is_none() || s.parent.as_deref() == enclosing);
                    if (is_global || matches_enclosing) && !s.parameters.is_empty() {
                        return Some(s.parameters.clone());
                    }
                }
            }
            let view = view?;
            if let Some(occ) = view
                .lookup(name)
                .into_iter()
                .find(|m| m.symbol.kind == SymbolKind::Function && m.symbol.parent.is_none())
                && !occ.symbol.parameters.is_empty()
            {
                return Some(occ.symbol.parameters.clone());
            }
            if let Some(enclosing_class) = enclosing {
                for ancestor in view.ancestry_chain(enclosing_class) {
                    if let Some(occ) = view.lookup(name).into_iter().find(|m| {
                        m.symbol.kind == SymbolKind::Method
                            && m.symbol.parent.as_deref() == Some(ancestor.as_str())
                    }) && !occ.symbol.parameters.is_empty()
                    {
                        return Some(occ.symbol.parameters.clone());
                    }
                }
            }
            None
        }
        Expression::MemberAccess { object, member, .. } => {
            let view = view?;
            let obj_type = resolve_expr_type(object, doc, view, enclosing)?;
            if let Some(st) = &doc.symbol_table
                && let Some(sym) = st.lookup_in_class(&obj_type, member)
                && !sym.parameters.is_empty()
            {
                return Some(sym.parameters.clone());
            }
            let occ = find_member_in_hierarchy(&obj_type, member, view)?;
            if occ.symbol.parameters.is_empty() {
                None
            } else {
                Some(occ.symbol.parameters.clone())
            }
        }
        _ => None,
    }
}

struct InlayHintCollector<'a, 'v> {
    doc: &'a DocumentData,
    view: Option<&'a ScopeView<'v>>,
    enclosing: Option<&'a str>,
    range: Range,
    hints: Vec<InlayHint>,
}

impl<'a, 'v> InlayHintCollector<'a, 'v> {
    fn add_parameter_hints(&mut self, call: &Expression, callee: &Expression, arguments: &[Expression]) {
        let _ = call;
        if arguments.is_empty() {
            return;
        }
        let Some(params) = callable_parameters(callee, self.doc, self.view, self.enclosing) else {
            return;
        };
        for (arg, param) in arguments.iter().zip(params.iter()) {
            let position = lsp_position(&arg.span().start);
            if !position_in_range(position, self.range) {
                continue;
            }
            let modifier = param
                .modifiers
                .iter()
                .find(|m| matches!(m.as_str(), "out" | "inout" | "ref"));
            let label = match modifier {
                Some(m) => format!("{} {}:", m, param.name),
                None => format!("{}:", param.name),
            };
            self.hints.push(InlayHint {
                position,
                label: InlayHintLabel::String(label),
                kind: Some(InlayHintKind::PARAMETER),
                text_edits: None,
                tooltip: None,
                padding_left: Some(false),
                padding_right: Some(true),
                data: None,
            });
        }
    }

    fn walk_statement(&mut self, stmt: &Statement) {
        match stmt {
            Statement::VariableDeclaration {
                type_ref,
                declarators,
                name_spans,
                ..
            } => {
                let is_auto = matches!(type_ref, TypeRef::Auto);
                for (idx, (name, init)) in declarators.iter().enumerate() {
                    if let Some(expr) = init {
                        self.walk_expression(expr);
                        if is_auto
                            && let (Some(view), Some(span)) = (self.view, name_spans.get(idx))
                            && let Some(ty) = resolve_expr_type_ref(expr, self.doc, view, self.enclosing)
                        {
                            let display = type_ref_display(&ty);
                            if display != "auto" && display != "void" {
                                let position = lsp_position(&span.end);
                                if position_in_range(position, self.range) {
                                    self.hints.push(InlayHint {
                                        position,
                                        label: InlayHintLabel::String(format!(": {}", display)),
                                        kind: Some(InlayHintKind::TYPE),
                                        text_edits: None,
                                        tooltip: None,
                                        padding_left: Some(true),
                                        padding_right: Some(false),
                                        data: None,
                                    });
                                }
                            }
                        }
                    }
                    let _ = name;
                }
            }
            Statement::Expression { expression, .. } => self.walk_expression(expression),
            Statement::Block { statements, .. } => {
                for s in statements {
                    self.walk_statement(s);
                }
            }
            Statement::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.walk_expression(condition);
                self.walk_statement(then_branch);
                if let Some(e) = else_branch {
                    self.walk_statement(e);
                }
            }
            Statement::Switch {
                expression,
                pre_case_statements,
                cases,
                ..
            } => {
                self.walk_expression(expression);
                for stmt in pre_case_statements {
                    self.walk_statement(stmt);
                }
                for (case_expr, case_stmts) in cases {
                    if let Some(expr) = case_expr {
                        self.walk_expression(expr);
                    }
                    for stmt in case_stmts {
                        self.walk_statement(stmt);
                    }
                }
            }
            Statement::For {
                initializer,
                condition,
                increment,
                body,
                ..
            } => {
                if let Some(init) = initializer {
                    self.walk_statement(init);
                }
                if let Some(cond) = condition {
                    self.walk_expression(cond);
                }
                if let Some(inc) = increment {
                    self.walk_expression(inc);
                }
                self.walk_statement(body);
            }
            Statement::Foreach { iterable, body, .. } => {
                self.walk_expression(iterable);
                self.walk_statement(body);
            }
            Statement::While { condition, body, .. } => {
                self.walk_expression(condition);
                self.walk_statement(body);
            }
            Statement::Return { value, .. } => {
                if let Some(expr) = value {
                    self.walk_expression(expr);
                }
            }
            Statement::Delete { expression, .. } => self.walk_expression(expression),
            Statement::Break(_) | Statement::Continue(_) => {}
        }
    }

    fn walk_expression(&mut self, expr: &Expression) {
        match expr {
            Expression::Call {
                callee, arguments, ..
            } => {
                self.add_parameter_hints(expr, callee, arguments);
                self.walk_expression(callee);
                for arg in arguments {
                    self.walk_expression(arg);
                }
            }
            Expression::MemberAccess { object, .. } => self.walk_expression(object),
            Expression::Binary { left, right, .. } => {
                self.walk_expression(left);
                self.walk_expression(right);
            }
            Expression::Unary { operand, .. } => self.walk_expression(operand),
            Expression::Index { object, index, .. } => {
                self.walk_expression(object);
                self.walk_expression(index);
            }
            Expression::ArrayLiteral { elements, .. } => {
                for e in elements {
                    self.walk_expression(e);
                }
            }
            Expression::New { arguments, .. } => {
                for arg in arguments {
                    self.walk_expression(arg);
                }
            }
            Expression::Cast { expression, .. } => self.walk_expression(expression),
            Expression::Ternary {
                condition,
                then_expr,
                else_expr,
                ..
            } => {
                self.walk_expression(condition);
                self.walk_expression(then_expr);
                self.walk_expression(else_expr);
            }
            _ => {}
        }
    }
}

fn document_inlay_hints<'a, 'v>(
    doc: &'a DocumentData,
    program: &'a Program,
    view: Option<&'a ScopeView<'v>>,
    range: Range,
) -> Vec<InlayHint> {
    let mut collector = InlayHintCollector {
        doc,
        view,
        enclosing: None,
        range,
        hints: Vec::new(),
    };
    for decl in &program.declarations {
        match decl {
            Declaration::Class(class) => {
                collector.enclosing = Some(class.name.as_str());
                for field in &class.fields {
                    if let Some(init) = &field.initializer {
                        collector.walk_expression(init);
                    }
                }
                for method in &class.methods {
                    if let Some(body) = &method.body {
                        collector.walk_statement(body);
                    }
                }
                collector.enclosing = None;
            }
            Declaration::Function(function) => {
                if let Some(body) = &function.body {
                    collector.walk_statement(body);
                }
            }
            Declaration::Variable(var) => {
                if let Some(init) = &var.initializer {
                    collector.walk_expression(init);
                }
            }
            _ => {}
        }
    }
    collector
        .hints
        .sort_by_key(|h| (h.position.line, h.position.character));
    collector.hints
}

pub async fn start_server() {
    crate::perf_log::init();
    let exe = std::env::current_exe().ok();
    let exe_meta = exe.as_ref().and_then(|p| {
        let md = std::fs::metadata(p).ok()?;
        Some(serde_json::json!({
            "exe": p.display().to_string(),
            "exe_bytes": md.len(),
            "exe_mtime_ms": md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64),
        }))
    });
    let mut fields = serde_json::Map::new();
    fields.insert("version".to_string(), serde_json::json!(env!("CARGO_PKG_VERSION")));
    if let Some(serde_json::Value::Object(meta)) = exe_meta {
        for (k, v) in meta {
            fields.insert(k, v);
        }
    }
    event("process.start", serde_json::Value::Object(fields));
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(Backend::new);
    Server::new(stdin, stdout, socket).serve(service).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(line: u32, character: u32) -> Position {
        Position::new(line, character)
    }

    #[test]
    fn test_find_member_context_object_dot() {
        // "obj." — cursor right after the dot.
        let (object, partial) = find_member_context("obj.", pos(0, 4)).unwrap();
        assert_eq!(object, "obj");
        assert_eq!(partial, "");
    }

    #[test]
    fn test_find_member_context_partial_member() {
        // "obj.foo" — cursor after "foo".
        let (object, partial) = find_member_context("obj.foo", pos(0, 7)).unwrap();
        assert_eq!(object, "obj");
        assert_eq!(partial, "foo");
    }

    #[test]
    fn test_find_member_context_this() {
        let (object, partial) = find_member_context("this.", pos(0, 5)).unwrap();
        assert_eq!(object, "this");
        assert_eq!(partial, "");
    }

    #[test]
    fn test_find_member_context_no_dot() {
        assert!(find_member_context("player", pos(0, 6)).is_none());
    }

    #[test]
    fn test_find_member_context_leading_code() {
        // "void F() { player." — the object is the identifier right before the dot.
        let text = "void F() { player.";
        let col = text.len() as u32; // cursor at end, right after '.'
        let (object, partial) = find_member_context(text, pos(0, col)).unwrap();
        assert_eq!(object, "player");
        assert_eq!(partial, "");
    }

    #[test]
    fn test_enclosing_class() {
        let code = "class A {\n  void F() { this.X(); }\n}\nclass B {\n  void G() {}\n}";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        // Line 1 (0-based) is inside class A.
        let name = enclosing_class(&program, pos(1, 10)).unwrap();
        assert_eq!(name, "A");
        // Line 4 is inside class B.
        let name = enclosing_class(&program, pos(4, 10)).unwrap();
        assert_eq!(name, "B");
    }

    #[test]
    fn test_enclosing_method() {
        let code = "class A {\n  void F() {\n    int x;\n  }\n  void G() {\n    int y;\n  }\n}";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        // Line 2 (0-based) is inside method F.
        let m = enclosing_method(&program, pos(2, 5)).unwrap();
        assert_eq!(m.start.line, 2); // F() spans lines 2..4 (1-based)
        // Line 5 (0-based) is inside method G.
        let m = enclosing_method(&program, pos(5, 5)).unwrap();
        assert_eq!(m.start.line, 5);
        // Line 0 (0-based) is the class header, not inside any method.
        assert!(enclosing_method(&program, pos(0, 5)).is_none());
    }

    #[test]
    fn test_find_name_position() {
        use crate::parser::{Position, Span};

        // Cyrillic comment above the class — exercises char-vs-byte handling
        // (must not panic on a non-char boundary, and must locate the name).
        let text = "//! комментарий про бота\nclass dmAISurvivor\n{\n}";
        let span = Span::new(Position::new(2, 1, 0), Position::new(4, 1, 0));
        let (line, col) = find_name_position(text, &span, "dmAISurvivor").unwrap();
        assert_eq!(line, 1); // 0-based line 1
        assert_eq!(col, 6); // after "class "
    }

    #[test]
    fn test_find_symbol_at_position_cyrillic() {
        // A line whose identifier is preceded by multi-byte UTF-8 must not panic
        // and must resolve the identifier (not a byte-index slice).
        let text = "//! комментарий про бота: m_Weapon.";
        // "m_Weapon" starts after "//! комментарий про бота: " = 29 chars.
        let name = find_symbol_at_position(text, pos(0, 32)).unwrap();
        assert_eq!(name, "m_Weapon");
    }

    #[test]
    fn test_find_symbol_at_position_cyrillic_only() {
        // Identifier that is itself Cyrillic.
        let text = "// бот_идёт";
        // "бот_идёт" starts at char 3 ("// "), cursor in the middle.
        let name = find_symbol_at_position(text, pos(0, 5)).unwrap();
        assert_eq!(name, "бот_идёт");
    }

    #[test]
    fn test_find_member_in_hierarchy() {
        use crate::parser::{Position, Span};

        let mut index = SymbolIndex::default();
        index
            .class_parents
            .insert("Child".to_string(), Some("Base".to_string()));
        index.by_name.insert(
            "m_value".to_string(),
            vec![IndexedSymbol {
                uri: "file:///base.c".to_string(),
                symbol: crate::semantic::Symbol {
                    name: "m_value".to_string(),
                    kind: SymbolKind::Field,
                    type_ref: None,
                    span: Span::new(Position::new(1, 1, 0), Position::new(1, 2, 1)),
                    scope: 0,
                    modifiers: Vec::new(),
                    parent: Some("Base".to_string()),
                    value: None,
                    signature: None,
                    parameters: Vec::new(),
                },
                profiles: PROFILE_BOTH,
            }],
        );

        // A member inherited from `Base` resolves for `Child` (walk the hierarchy).
        let view = ScopeView::global(&index);
        let found = find_member_in_hierarchy("Child", "m_value", &view).unwrap();
        assert_eq!(found.symbol.parent.as_deref(), Some("Base"));
        // Not part of the hierarchy → None.
        assert!(find_member_in_hierarchy("Unrelated", "m_value", &view).is_none());
    }

    #[test]
    fn test_is_class_member_of() {
        use crate::parser::{Position, Span};

        let mk = |name: &str, kind: SymbolKind, parent: Option<&str>| Symbol {
            name: name.to_string(),
            kind,
            type_ref: None,
            span: Span::new(Position::new(0, 0, 0), Position::new(0, 1, 1)),
            scope: 0,
            modifiers: Vec::new(),
            parent: parent.map(|s| s.to_string()),
            value: None,
            signature: None,
            parameters: Vec::new(),
        };

        // A field/method of the current class → a class member.
        assert!(is_class_member_of(&mk("m_x", SymbolKind::Field, Some("A")), "A"));
        assert!(is_class_member_of(&mk("Do", SymbolKind::Method, Some("A")), "A"));
        // A member of an unrelated class → NOT a member of `A`.
        assert!(!is_class_member_of(&mk("m_x", SymbolKind::Field, Some("B")), "A"));
        // Globals and locals are handled separately (not class members).
        assert!(!is_class_member_of(&mk("F", SymbolKind::Function, None), "A"));
        assert!(!is_class_member_of(&mk("local", SymbolKind::Variable, Some("A")), "A"));
    }

    fn test_doc_and_index(code: &str) -> (DocumentData, SymbolIndex) {
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let doc = DocumentData {
            text: code.to_string(),
            program: Some(program),
            symbol_table: Some(analyzer.get_symbol_table().clone()),
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs: Vec::new(),
            alternate: None,
        };
        let mut index = SymbolIndex::default();
        index.index_text("file:///test.c", code, &HashSet::new());
        (doc, index)
    }

    fn position_of(code: &str, needle: &str) -> Position {
        for (line, text) in code.lines().enumerate() {
            if let Some(idx) = text.find(needle) {
                let col = text[..idx].chars().count() as u32;
                return Position::new(line as u32, col);
            }
        }
        panic!("needle not found: {}", needle);
    }

    #[test]
    fn test_resolve_call_chain_return_types() {
        let code = r#"class ScriptCallQueue {
    proto void CallLater(int x);
}
class CGame {
    proto void GetPlayers(out array<Man> players);
    ScriptCallQueue GetCallQueue(int category) {}
}
class DayZGame extends CGame {}
DayZGame GetGame() {}
class Test {
    void F(array<Man> players) {
        GetGame().GetPlayers(players);
        GetGame().GetCallQueue(0).CallLater();
    }
}"#;
        let (doc, index) = test_doc_and_index(code);
        let program = doc.program.as_ref().unwrap();
        let view = ScopeView::global(&index);

        let pos_players = position_of(code, "GetPlayers(players)");
        let (obj_players, member) = find_member_access_at(program, pos_players).unwrap();
        assert_eq!(member, "GetPlayers");
        assert_eq!(
            resolve_expr_type(obj_players, &doc, &view, Some("Test")),
            Some("DayZGame".to_string())
        );
        assert!(find_member_in_hierarchy("DayZGame", "GetPlayers", &view).is_some());

        let pos_calllater = position_of(code, "CallLater()");
        let (obj_calllater, member) = find_member_access_at(program, pos_calllater).unwrap();
        assert_eq!(member, "CallLater");
        assert_eq!(
            resolve_expr_type(obj_calllater, &doc, &view, Some("Test")),
            Some("ScriptCallQueue".to_string())
        );
    }

    #[test]
    fn test_symbol_to_hover_includes_signature() {
        let code = r#"class S {
    proto native void GetPlayers(out array<Man> players);
    proto void CallLater(func fn, int delay = 0, bool repeat = false);
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let table = analyzer.get_symbol_table();

        let get_players = table.lookup_in_class("S", "GetPlayers").unwrap();
        assert_eq!(
            get_players.signature.as_deref(),
            Some("(out array<Man> players)")
        );
        let hover = symbol_to_hover(get_players);
        let HoverContents::Markup(markup) = hover.contents else {
            panic!("expected markup hover");
        };
        assert!(
            markup
                .value
                .contains("GetPlayers(out array<Man> players)"),
            "hover was: {}",
            markup.value
        );

        let call_later = table.lookup_in_class("S", "CallLater").unwrap();
        assert_eq!(
            call_later.signature.as_deref(),
            Some("(func fn, int delay = 0, bool repeat = false)")
        );
    }

    #[test]
    fn test_extract_doc_comment_block_and_line_styles() {
        let block = "/**\n * Try to safely down-cast base class.\n * Returns true on success.\n */\nclass ItemBase\n{\n}\n";
        assert_eq!(
            extract_doc_comment(block, 5).as_deref(),
            Some("Try to safely down-cast base class.\nReturns true on success.")
        );
        // Single-line `/* ... */` with CRLF line endings.
        let crlf = "/* short note */\r\nvoid Foo();\r\n";
        assert_eq!(extract_doc_comment(crlf, 2).as_deref(), Some("short note"));
        // Consecutive `//` / `///` / `//!` lines.
        let line = "// First line\n/// Second line\n//! Third line\nvoid Bar();\n";
        assert_eq!(
            extract_doc_comment(line, 4).as_deref(),
            Some("First line\nSecond line\nThird line")
        );
        // Non-comment code stops the upward run.
        let stopped = "// stray\nint x = 1;\n// doc for F\nvoid F();\n";
        assert_eq!(extract_doc_comment(stopped, 4).as_deref(), Some("doc for F"));
        // Interior blank line inside a block comment is kept.
        let paragraphs = "/*\n * First paragraph.\n *\n * Second paragraph.\n */\nclass P {}\n";
        assert_eq!(
            extract_doc_comment(paragraphs, 6).as_deref(),
            Some("First paragraph.\n\nSecond paragraph.")
        );
    }

    #[test]
    fn test_extract_doc_comment_blank_line_attributes_and_preprocessor() {
        let gap = "// Not attached\n\nvoid Foo();\n";
        assert!(extract_doc_comment(gap, 3).is_none());

        let attr = "/// Doc for Foo\n[Attribute(0.5, false)]\n#ifdef SERVER\n#else\nvoid Foo();\n#endif\n";
        assert_eq!(extract_doc_comment(attr, 5).as_deref(), Some("Doc for Foo"));

        let gap_attr = "// Not attached\n\n[Attr]\nvoid Foo();\n";
        assert!(extract_doc_comment(gap_attr, 4).is_none());

        // No comment above the declaration at all.
        assert!(extract_doc_comment("void Foo();\n", 1).is_none());
    }

    #[test]
    fn test_extract_doc_comment_decorative_and_limits() {
        let deco = "// -----\n// *****\nvoid Foo();\n";
        assert!(extract_doc_comment(deco, 3).is_none());
        let deco_block = "/**\n * ----\n * ====\n */\nvoid Foo();\n";
        assert!(extract_doc_comment(deco_block, 5).is_none());

        let mut many = String::new();
        for i in 1..=25 {
            many.push_str(&format!("// item {}\n", i));
        }
        many.push_str("void Foo();\n");
        let capped = extract_doc_comment(&many, 26).expect("long doc capped, not dropped");
        let capped_lines: Vec<&str> = capped.lines().collect();
        assert_eq!(capped_lines.len(), DOC_COMMENT_MAX_LINES + 1);
        assert_eq!(capped_lines[DOC_COMMENT_MAX_LINES - 1], "item 20");
        assert_eq!(capped_lines[DOC_COMMENT_MAX_LINES], "…");

        let huge = format!("// {}\nvoid Foo();\n", "я".repeat(2000));
        let bytes_capped = extract_doc_comment(&huge, 2).expect("huge doc capped");
        assert!(bytes_capped.ends_with("\n…"), "{bytes_capped}");
        assert!(
            bytes_capped.len() <= DOC_COMMENT_MAX_BYTES + 4,
            "len {}",
            bytes_capped.len()
        );
    }

    #[test]
    fn test_hover_shows_doc_comment_below_signature() {
        let code = "/**\n * Returns the answer.\n */\nint GetAnswer()\n{\n    return 42;\n}\nclass Caller\n{\n    void Run()\n    {\n        int value = GetAnswer();\n    }\n}\n";
        let (doc, index) = test_doc_and_index(code);
        let uri = "file:///test.c";
        let position = position_of(code, "GetAnswer();");
        let (hover, trace) = Backend::get_hover_traced_in_doc(
            uri,
            &doc,
            position,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        );
        let hover = hover.unwrap_or_else(|| panic!("branch={} reason={}", trace.branch, trace.reason));
        let HoverContents::Markup(markup) = hover.contents else {
            panic!("expected markup hover");
        };
        let sig_pos = markup
            .value
            .find("GetAnswer")
            .expect("signature in hover");
        let sep_pos = markup.value.find("\n\n---\n").expect("separator in hover");
        let doc_pos = markup
            .value
            .find("Returns the answer.")
            .expect("doc comment in hover");
        assert!(sig_pos < sep_pos && sep_pos < doc_pos, "{}", markup.value);

        // Without a doc comment the hover format is unchanged.
        let plain_code = "int GetValue() { return 1; }\nclass C { void R() { int v = GetValue(); } }\n";
        let (plain_doc, plain_index) = test_doc_and_index(plain_code);
        let plain_pos = position_of(plain_code, "GetValue();");
        let (plain_hover, _) = Backend::get_hover_traced_in_doc(
            uri,
            &plain_doc,
            plain_pos,
            Some(&plain_index),
            None,
            PROFILE_BOTH,
            false,
        );
        let HoverContents::Markup(plain_markup) = plain_hover.unwrap().contents else {
            panic!("expected markup hover");
        };
        assert!(
            !plain_markup.value.contains("\n\n---\n"),
            "{}",
            plain_markup.value
        );
    }

    #[test]
    fn test_hover_doc_comment_falls_back_to_ancestor() {
        let code = "class Base\n{\n    /** Base Foo doc. */\n    void Foo() {}\n}\nclass Derived extends Base\n{\n    override void Foo() {}\n}\nclass Caller\n{\n    void Run(Derived d)\n    {\n        d.Foo();\n    }\n}\n";
        let (doc, index) = test_doc_and_index(code);
        let uri = "file:///test.c";
        let position = position_of(code, "Foo();");
        let (hover, trace) = Backend::get_hover_traced_in_doc(
            uri,
            &doc,
            position,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        );
        let hover =
            hover.unwrap_or_else(|| panic!("branch={} reason={}", trace.branch, trace.reason));
        let HoverContents::Markup(markup) = hover.contents else {
            panic!("expected markup hover");
        };
        assert!(markup.value.contains("---"), "{}", markup.value);
        assert!(markup.value.contains("Base Foo doc."), "{}", markup.value);
        assert!(markup.value.contains("_(from Base)_"), "{}", markup.value);
    }

    #[test]
    fn test_hover_doc_comment_prefers_override_and_walks_multiple_ancestors() {
        // Own doc comment wins; no inherited marker.
        let own_code = "class Base\n{\n    /** Base doc. */\n    void Foo() {}\n}\nclass Derived extends Base\n{\n    /** Derived doc. */\n    override void Foo() {}\n}\nclass Caller\n{\n    void Run(Derived d)\n    {\n        d.Foo();\n    }\n}\n";
        let (doc, index) = test_doc_and_index(own_code);
        let uri = "file:///test.c";
        let position = position_of(own_code, "Foo();");
        let (hover, _) = Backend::get_hover_traced_in_doc(
            uri,
            &doc,
            position,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        );
        let HoverContents::Markup(markup) = hover.unwrap().contents else {
            panic!("expected markup hover");
        };
        assert!(markup.value.contains("Derived doc."), "{}", markup.value);
        assert!(!markup.value.contains("Base doc."), "{}", markup.value);
        assert!(!markup.value.contains("_(from "), "{}", markup.value);

        // Walk through intermediates that also have no comment.
        let chain_code = "class A\n{\n    /** Top doc. */\n    void Foo() {}\n}\nclass B extends A\n{\n    override void Foo() {}\n}\nclass C extends B\n{\n    override void Foo() {}\n}\nclass Caller\n{\n    void Run(C c)\n    {\n        c.Foo();\n    }\n}\n";
        let (doc2, index2) = test_doc_and_index(chain_code);
        let position2 = position_of(chain_code, "Foo();");
        let (hover2, _) = Backend::get_hover_traced_in_doc(
            uri,
            &doc2,
            position2,
            Some(&index2),
            None,
            PROFILE_BOTH,
            false,
        );
        let HoverContents::Markup(markup2) = hover2.unwrap().contents else {
            panic!("expected markup hover");
        };
        assert!(markup2.value.contains("Top doc."), "{}", markup2.value);
        assert!(markup2.value.contains("_(from A)_"), "{}", markup2.value);
    }

    #[test]
    fn test_hover_doc_comment_no_ancestor_doc_keeps_plain_format() {
        let code = "class Base { void Foo() {} }\nclass Derived extends Base { override void Foo() {} }\nclass Caller { void Run(Derived d) { d.Foo(); } }\n";
        let (doc, index) = test_doc_and_index(code);
        let uri = "file:///test.c";
        let position = position_of(code, "Foo();");
        let (hover, trace) = Backend::get_hover_traced_in_doc(
            uri,
            &doc,
            position,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        );
        let hover =
            hover.unwrap_or_else(|| panic!("branch={} reason={}", trace.branch, trace.reason));
        let HoverContents::Markup(markup) = hover.contents else {
            panic!("expected markup hover");
        };
        assert!(!markup.value.contains("---"), "{}", markup.value);
        assert!(!markup.value.contains("_(from "), "{}", markup.value);
    }

    #[test]
    fn test_hover_reads_doc_comment_from_other_file_lazily() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "enf-lsp-doc-test-{}-{}",
            std::process::id(),
            unique
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dep_path = dir.join("dep.c");
        let dep_code = "/**\n * Casts safely.\n */\nclass Class\n{\n    proto void Cast();\n}\n";
        std::fs::write(&dep_path, dep_code).unwrap();
        let dep_uri = Url::from_file_path(&dep_path).unwrap().to_string();
        // Declaration of `Class` is on line 4; comment lines 1–3.
        assert_eq!(
            doc_comment_for_uri(&dep_uri, "file:///other.c", "", 4).as_deref(),
            Some("Casts safely.")
        );
        // Same-file branch uses the open document text (no disk read needed).
        assert_eq!(
            doc_comment_for_uri(&dep_uri, &dep_uri, "// open doc\noops", 2).as_deref(),
            Some("open doc")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_create_diagnostic_uses_last_line_reference() {
        let message = "Symbol 'x' already defined in current scope (previous declaration at line 7), duplicate at line 11";
        let diag = create_diagnostic(message.to_string(), DiagnosticSeverity::ERROR);
        assert_eq!(diag.range.start.line, 10);
    }

    #[test]
    fn test_root_uri_falls_back_to_workspace_folders() {
        let mut params = InitializeParams::default();
        let folder_uri = Url::parse("file:///tmp/ws-folder").unwrap();
        params.workspace_folders = Some(vec![WorkspaceFolder {
            uri: folder_uri.clone(),
            name: "ws".to_string(),
        }]);
        assert_eq!(root_uri_from_params(&params), Some(folder_uri));

        let root_uri = Url::parse("file:///tmp/root-uri").unwrap();
        params.root_uri = Some(root_uri.clone());
        assert_eq!(root_uri_from_params(&params), Some(root_uri));
    }

    #[test]
    fn test_server_profile_defaults_to_server_define() {
        let launch = LaunchConfig {
            root: PathBuf::new(),
            dependency_roots: Vec::new(),
            default_defines: vec!["COMMON".to_string()],
            server_defines: Vec::new(),
            client_defines: Vec::new(),
            active_profile: "server".to_string(),
            index_dependency_usages: false,
            cache_enabled: false,
        };
        let server = launch.effective_defaults();
        assert!(server.contains(&"SERVER".to_string()));
        assert!(server.contains(&"COMMON".to_string()));
        let client = launch.effective_defaults_for("client");
        assert!(!client.contains(&"SERVER".to_string()));
    }

    #[test]
    fn test_defines_sets_with_profiles_assigns_client_server_masks() {
        let path = std::path::Path::new("/tmp/project/4_World/foo.c");
        let mut client_ws = Workspace::default();
        client_ws.default_defines = ["CLIENT_DEFINE".to_string()].into_iter().collect();
        let mut server_ws = Workspace::default();
        server_ws.default_defines = ["SERVER".to_string()].into_iter().collect();

        let one = Backend::defines_sets_with_profiles_for_path(path, &[client_ws.clone()]);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].1, PROFILE_BOTH);

        let two = Backend::defines_sets_with_profiles_for_path(
            path,
            &[client_ws.clone(), server_ws],
        );
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].1, PROFILE_CLIENT);
        assert!(two[0].0.contains("CLIENT_DEFINE"));
        assert_eq!(two[1].1, PROFILE_SERVER);
        assert!(two[1].0.contains("SERVER"));

        let same = Backend::defines_sets_with_profiles_for_path(
            path,
            &[client_ws.clone(), client_ws],
        );
        assert_eq!(same.len(), 1);
        assert_eq!(same[0].1, PROFILE_BOTH);
    }

    #[test]
    fn test_extract_lint_config_and_profile() {
        let opts = Some(serde_json::json!({
            "activeProfile": "server",
            "lintMaxConcat": 10,
            "lint": { "maxLogical": 5 }
        }));
        assert_eq!(extract_active_profile(&opts), "server");
        let cfg = extract_lint_config(&opts);
        assert_eq!(cfg.max_concat, 10);
        assert_eq!(cfg.max_logical, 5);
        assert_eq!(extract_active_profile(&Some(serde_json::json!({"activeProfile":"bogus"}))), "client");
    }

    #[test]
    fn test_is_config_cpp_uri() {
        assert!(is_config_cpp_uri("file:///tmp/mod/config.cpp"));
        assert!(!is_config_cpp_uri("file:///tmp/mod/4_World/foo.c"));
    }

    #[test]
    fn test_layout_and_style_uri_detection() {
        assert!(is_layout_uri("file:///tmp/mod/GUI/Menu.layout"));
        assert!(is_layout_uri("file:///tmp/mod/GUI/Menu.Layout"));
        assert!(!is_layout_uri("file:///tmp/mod/4_World/foo.c"));
        assert!(is_style_uri("file:///tmp/mod/GUI/looknfeel/widgets.styles"));
        assert!(!is_style_uri("file:///tmp/mod/GUI/Menu.layout"));
    }
    #[test]
    fn test_renameable_identifier_validation() {
        assert!(is_renameable_identifier("m_Value"));
        assert!(is_renameable_identifier("_x"));
        assert!(!is_renameable_identifier("class"));
        assert!(!is_renameable_identifier("int"));
        assert!(!is_renameable_identifier("1abc"));
        assert!(!is_renameable_identifier("a-b"));
        assert!(!is_renameable_identifier("~Foo"));
    }

    #[test]
    fn test_identifier_ranges_in_span_handles_types_and_names() {
        let text = "    Foo Foo;\n    array<Foo> xs;\n";
        let foo_type = Span::new(
            crate::parser::Position::new(1, 5, 4),
            crate::parser::Position::new(1, 8, 7),
        );
        let r = identifier_ranges_in_span(text, &foo_type, "Foo");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].start, Position::new(0, 4));
        assert_eq!(r[0].end, Position::new(0, 7));

        let array_type = Span::new(
            crate::parser::Position::new(2, 5, 15),
            crate::parser::Position::new(2, 15, 25),
        );
        let r = identifier_ranges_in_span(text, &array_type, "Foo");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].start, Position::new(1, 10));
        assert_eq!(r[0].end, Position::new(1, 13));
        assert!(identifier_ranges_in_span(text, &foo_type, "Fo").is_empty());
    }

    #[test]
    fn test_type_definition_target_prefers_template_argument() {
        assert_eq!(
            type_definition_target(&TypeRef::Class("Foo".into())),
            Some("Foo".into())
        );
        assert_eq!(
            type_definition_target(&TypeRef::Template(
                "array".into(),
                vec![TypeRef::Class("Foo".into())]
            )),
            Some("Foo".into())
        );
        assert_eq!(type_definition_target(&TypeRef::Primitive("int".into())), None);
    }

    #[test]
    fn test_rename_field_does_not_touch_same_named_type() {
        let code = "class Foo\n{\n    int a;\n}\nclass Holder\n{\n    Foo Foo;\n    void F()\n    {\n        Foo = Foo;\n    }\n}\n";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let uri = "file:///test.c";
        let mut index = SymbolIndex::default();
        index.index_text_with_options(uri, code, &HashSet::new(), true, None);
        index.resolve_identities();

        let doc = DocumentData {
            text: code.to_string(),
            program: Some(program),
            symbol_table: None,
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs: Vec::new(),
            alternate: None,
        };
        let documents: Arc<DashMap<String, DocumentData>> = Arc::new(DashMap::new());
        documents.insert(
            uri.to_string(),
            DocumentData {
                text: code.to_string(),
                program: None,
                symbol_table: None,
                diagnostics: Vec::new(),
                generation: 0,
                widget_refs: Vec::new(),
                alternate: None,
            },
        );
        let workspace = Arc::new(RwLock::new(Some(Workspace::default())));
        // Cursor on the field name `Foo` in `    Foo Foo;` (line 7, column 9).
        let edit = build_rename_edit(
            &doc,
            &index,
            uri,
            Position::new(6, 8),
            "RenamedField",
            &documents,
            &workspace,
            PROFILE_BOTH,
        )
        .expect("rename ok")
        .expect("edits");
        let edits = edit.changes.unwrap().into_values().next().unwrap();
        assert_eq!(edits.len(), 3, "{:?}", edits);
        // Declaration name (line 6 col 8..11 0-based) and two usages in F().
        let mut starts: Vec<(u32, u32)> = edits
            .iter()
            .map(|e| (e.range.start.line, e.range.start.character))
            .collect();
        starts.sort();
        assert_eq!(starts, vec![(6, 8), (9, 8), (9, 14)]);
        assert!(edits.iter().all(|e| e.new_text == "RenamedField"));

        // Renaming the class `Foo` must touch the type token (col 4) but not
        // the field name (col 8).
        let class_edit = build_rename_edit(
            &doc,
            &index,
            uri,
            Position::new(0, 6),
            "Bar",
            &documents,
            &workspace,
            PROFILE_BOTH,
        )
        .expect("rename class ok")
        .expect("edits");
        let class_edits = class_edit.changes.unwrap().into_values().next().unwrap();
        let mut starts: Vec<(u32, u32)> = class_edits
            .iter()
            .map(|e| (e.range.start.line, e.range.start.character))
            .collect();
        starts.sort();
        assert_eq!(starts, vec![(0, 6), (6, 4)]);
    }

    #[test]
    fn test_rename_collision_precheck() {
        let code = "class Foo\n{\n    int a;\n    int b;\n    void F(int x)\n    {\n        int y = x;\n        y = a;\n        b = y;\n    }\n}\nclass Bar\n{\n}\n";
        let uri = "file:///test.c";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let mut index = SymbolIndex::default();
        index.index_text_with_options(uri, code, &HashSet::new(), true, None);
        index.resolve_identities();
        let doc = DocumentData {
            text: code.to_string(),
            program: Some(program),
            symbol_table: Some(analyzer.get_symbol_table().clone()),
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs: Vec::new(),
            alternate: None,
        };
        let documents: Arc<DashMap<String, DocumentData>> = Arc::new(DashMap::new());
        documents.insert(
            uri.to_string(),
            DocumentData {
                text: code.to_string(),
                program: None,
                symbol_table: None,
                diagnostics: Vec::new(),
                generation: 0,
                widget_refs: Vec::new(),
                alternate: None,
            },
        );
        let workspace = Arc::new(RwLock::new(Some(Workspace::default())));

        let try_rename = |marker: &str, new_name: &str| {
            let pos = position_of(code, marker);
            build_rename_edit(
                &doc,
                &index,
                uri,
                pos,
                new_name,
                &documents,
                &workspace,
                PROFILE_BOTH,
            )
        };

        // Field a -> b (already exists in class): refused.
        let err = try_rename("a;", "b").unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        // Field a -> c: allowed.
        assert!(try_rename("a;", "c").unwrap().is_some());
        // Local y -> existing parameter x: refused.
        let err = try_rename("y = x", "x").unwrap_err();
        assert!(err.contains("local scope"), "{err}");
        // Local y -> z: allowed.
        assert!(try_rename("y = x", "z").unwrap().is_some());
        // Global class Foo -> existing class Bar: refused.
        let err = try_rename("Foo", "Bar").unwrap_err();
        assert!(err.contains("global scope"), "{err}");
        // Global class Foo -> Baz: allowed.
        assert!(try_rename("Foo", "Baz").unwrap().is_some());
    }

    #[test]
    fn test_implementation_on_modded_class_override_includes_self() {
        let mod_uri = "file:///mod/4_World/Mod.c";
        let base_uri = "file:///vanilla/4_World/Base.c";
        let code = r#"modded class X {
    override void Hit() {}
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let doc = DocumentData {
            text: code.to_string(),
            program: Some(program),
            symbol_table: Some(analyzer.get_symbol_table().clone()),
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs: Vec::new(),
            alternate: None,
        };
        let mut index = SymbolIndex::default();
        let empty: HashSet<String> = HashSet::new();
        index.index_text_with_options(base_uri, "class X { void Hit() {} }", &empty, true, None);
        index.index_text_with_options(mod_uri, code, &empty, true, None);
        index.resolve_identities();
        let pos = position_of(code, "Hit() {}");
        let locs = implementation_locations(
            &doc,
            &index,
            None,
            mod_uri,
            Position::new(pos.line, pos.character),
            PROFILE_BOTH,
        );
        assert!(
            locs.iter().any(|l| l.uri.as_str() == mod_uri),
            "modded override should include itself: {:?}",
            locs
        );
    }

    #[test]
    fn test_modded_class_module_mismatch_and_engine_class() {
        let mut index = SymbolIndex::default();
        let empty: HashSet<String> = HashSet::new();
        index.index_text_with_options(
            "file:///vanilla/3_game/entities/entityai.c",
            "class EntityAI extends Entity {}",
            &empty,
            false,
            None,
        );
        index.index_text_with_options(
            "file:///vanilla/3_game/dayzgame.c",
            "class DayZGame {}",
            &empty,
            false,
            None,
        );
        index.index_text_with_options(
            "file:///vanilla/4_world/itembase.c",
            "class ItemBase {}",
            &empty,
            false,
            None,
        );
        let code = "modded class EntityAI {}\nmodded class ItemBase {}\nmodded class DayZGame {}\n";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        // Non-moddable engine classes are a recoverable parser-level critical
        // error (AST is still built), while module mismatch stays in
        // modded_class_diagnostics.
        let parser_errors = parser.get_errors().to_vec();
        assert!(
            parser_errors
                .iter()
                .any(|m| m.contains("Engine class 'EntityAI' cannot be modded at line 1")),
            "{:?}",
            parser_errors
        );
        assert_eq!(parser_errors.len(), 1, "{:?}", parser_errors);
        let non_moddable: HashSet<String> = DEFAULT_NON_MODDABLE_CLASSES
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let diags = modded_class_diagnostics(
            &program,
            Some(&index),
            "file:///mod/4_World/A.c",
            &non_moddable,
        );
        let messages: Vec<&str> = diags.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(diags.len(), 1, "{:?}", messages);
        assert!(
            messages.iter().any(|m| m.contains("modded class 'DayZGame' is declared in module 'Game' (3_Game)")
                && m.contains("file belongs to 'World' (4_World)")),
            "{:?}",
            messages
        );
        assert!(
            !messages.iter().any(|m| m.contains("EntityAI") || m.contains("ItemBase")),
            "{:?}",
            messages
        );
    }

    #[test]
    fn test_missing_semicolon_quick_fix() {
        let text = "void F()\n{\n    int x = 1 // note\n    int y = 2;\n    int z = 3   \n}\n";
        let edit = missing_semicolon_edit(text, 2).expect("edit for line 3");
        assert_eq!(edit.range.start, Position::new(2, 13));
        assert_eq!(edit.range.start, edit.range.end);
        assert_eq!(edit.new_text, ";");
        let edit2 = missing_semicolon_edit(text, 4).expect("edit for line 5");
        assert_eq!(edit2.range.start, Position::new(4, 13));
        assert!(missing_semicolon_edit(text, 3).is_none());
        assert!(missing_semicolon_edit(text, 1).is_none());
    }

    #[test]
    fn test_inlay_hints_parameters_and_auto_types() {
        let code = r#"class Item {}
class Obj {
    int Add(int a, int b) { return a + b; }
}
class Test {
    void F(Obj o) {
        int sum = o.Add(1, 2);
        auto it = new Item;
        Add2(sum, "x");
    }
    void Add2(int count, string name) {}
}"#;
        let (doc, index) = test_doc_and_index(code);
        let program = doc.program.as_ref().unwrap();
        let view = ScopeView::global(&index);
        let range = Range::new(Position::new(0, 0), Position::new(100, 0));
        let hints = document_inlay_hints(&doc, program, Some(&view), range);
        let labels: Vec<String> = hints
            .iter()
            .map(|h| match &h.label {
                InlayHintLabel::String(s) => s.clone(),
                _ => String::new(),
            })
            .collect();
        assert!(labels.contains(&"a:".to_string()), "{:?}", labels);
        assert!(labels.contains(&"b:".to_string()), "{:?}", labels);
        assert!(labels.contains(&"count:".to_string()), "{:?}", labels);
        assert!(labels.contains(&"name:".to_string()), "{:?}", labels);
        assert!(labels.contains(&": Item".to_string()), "{:?}", labels);
    }

    #[test]
    fn test_resolve_index_element_type_for_completion() {
        let code = r#"class Item {
    proto void Ping();
}
class Test {
    void F(array<Item> items, map<string, Item> lookup) {
        items[0].Ping();
        lookup["k"].Ping();
    }
}"#;
        let (doc, index) = test_doc_and_index(code);
        let program = doc.program.as_ref().unwrap();
        let view = ScopeView::global(&index);

        let pos_items = position_of(code, "items[0].Ping");
        let pos_items = Position::new(pos_items.line, pos_items.character + "items[0].".len() as u32);
        let (obj_items, _) = find_member_access_at(program, pos_items).unwrap();
        assert_eq!(
            resolve_expr_type(obj_items, &doc, &view, Some("Test")),
            Some("Item".to_string())
        );
        let members = collect_members("Item", &view, &doc, "");
        assert!(members.iter().any(|m| m.label == "Ping"), "{:?}", members);

        let lookup_line = code
            .lines()
            .position(|l| l.contains("lookup[\"k\"].Ping()"))
            .unwrap() as u32;
        let lookup_col = code
            .lines()
            .nth(lookup_line as usize)
            .unwrap()
            .find("Ping")
            .unwrap() as u32;
        let pos_lookup = Position::new(lookup_line, lookup_col);
        let (obj_lookup, _) = find_member_access_at(program, pos_lookup).unwrap();
        assert_eq!(
            resolve_expr_type(obj_lookup, &doc, &view, Some("Test")),
            Some("Item".to_string())
        );
    }

    #[test]
    fn test_resolve_literal_and_primitive_static_members() {
        let code = r#"class string {
    proto int Length();
}
class vector {
    static const vector Zero;
}
class Test {
    void F() {
        int n = "abc".Length();
        vector v = vector.Zero;
    }
}"#;
        let (doc, index) = test_doc_and_index(code);
        let program = doc.program.as_ref().unwrap();
        let view = ScopeView::global(&index);

        let literal_line = code
            .lines()
            .position(|l| l.contains("\"abc\".Length"))
            .unwrap() as u32;
        let literal_col = code
            .lines()
            .nth(literal_line as usize)
            .unwrap()
            .find("Length")
            .unwrap() as u32;
        let literal_pos = Position::new(literal_line, literal_col);
        let (literal_obj, _) = find_member_access_at(program, literal_pos).unwrap();
        assert_eq!(
            resolve_expr_type(literal_obj, &doc, &view, Some("Test")),
            Some("string".to_string())
        );
        let string_members = collect_members("string", &view, &doc, "");
        assert!(
            string_members.iter().any(|m| m.label == "Length"),
            "{:?}",
            string_members
        );

        let zero_line = code
            .lines()
            .position(|l| l.contains("vector.Zero"))
            .unwrap() as u32;
        let zero_col = code
            .lines()
            .nth(zero_line as usize)
            .unwrap()
            .find("Zero")
            .unwrap() as u32;
        let zero_pos = Position::new(zero_line, zero_col);
        let (zero_obj, _) = find_member_access_at(program, zero_pos).unwrap();
        assert_eq!(
            resolve_expr_type(zero_obj, &doc, &view, Some("Test")),
            Some("vector".to_string())
        );
        let vector_members = collect_members("vector", &view, &doc, "");
        assert!(
            vector_members.iter().any(|m| m.label == "Zero"),
            "{:?}",
            vector_members
        );
    }


    #[test]
    fn test_generic_class_template_substitution_inlay_and_resolution() {
        let code = r#"class Player {}
class Box<Class T> {
    T Value;
    T Get() { return Value; }
    void Set(T v) {}
}
class Test {
    void F() {
        Box<Player> b;
        auto p = b.Value;
        auto q = b.Get();
    }
}"#;
        let (doc, index) = test_doc_and_index(code);
        let program = doc.program.as_ref().unwrap();
        let view = ScopeView::global(&index);
        let range = Range::new(Position::new(0, 0), Position::new(100, 0));
        let hints = document_inlay_hints(&doc, program, Some(&view), range);
        let labels: Vec<String> = hints
            .iter()
            .filter_map(|h| match &h.label {
                InlayHintLabel::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        assert!(labels.contains(&": Player".to_string()), "{:?}", labels);
        assert_eq!(labels.iter().filter(|l| *l == ": Player").count(), 2, "{:?}", labels);

        // Direct substitute helper on a generic receiver.
        let receiver = TypeRef::Template(
            "Box".to_string(),
            vec![TypeRef::Class("Player".to_string())],
        );
        let substituted = substitute_for_receiver(
            TypeRef::Class("T".to_string()),
            &receiver,
            &doc,
            &view,
        );
        assert_eq!(type_ref_display(&substituted), "Player");

        // Stored template parameters are available cross-file through the index.
        assert_eq!(
            index.class_template_params.get("Box").cloned(),
            Some(vec!["T".to_string()])
        );

        // Substituted member symbols update return type, parameter types and signature.
        let table = doc.symbol_table.as_ref().unwrap();
        let get_sym = table.lookup_in_class("Box", "Get").unwrap();
        let get_sub = substituted_member_symbol(get_sym, &receiver, &doc, &view);
        assert_eq!(
            type_ref_display(get_sub.type_ref.as_ref().unwrap()),
            "Player"
        );
        let set_sym = table.lookup_in_class("Box", "Set").unwrap();
        let set_sub = substituted_member_symbol(set_sym, &receiver, &doc, &view);
        let sig = set_sub.signature.as_deref().unwrap_or("");
        assert!(sig.contains("Player v"), "{sig}");
    }

    #[test]
    fn test_layout_attribute_value_at_positions() {
        let text = "  scriptclass \"MyHandler\"\n  layout \"{GUID}Gui/Base.layout\"\n  style ModStyle\n";
        // Cursor inside the quoted scriptclass value.
        let (key, value) =
            layout_attribute_value_at(text, Position::new(0, 18)).unwrap();
        assert_eq!(key, "scriptclass");
        assert_eq!(value, "MyHandler");
        // Cursor inside the quoted layout path.
        let (key, value) =
            layout_attribute_value_at(text, Position::new(1, 20)).unwrap();
        assert_eq!(key, "layout");
        assert_eq!(value, "{GUID}Gui/Base.layout");
        // Cursor inside the bare style name.
        let (key, value) =
            layout_attribute_value_at(text, Position::new(2, 10)).unwrap();
        assert_eq!(key, "style");
        assert_eq!(value, "ModStyle");
        // Cursor on the key, not the value.
        assert!(layout_attribute_value_at(text, Position::new(2, 3)).is_none());
    }

    #[test]
    fn test_document_symbols_use_name_ranges() {
        let code = "class Foo\n{\n    int m_Value;\n    bool DoWork(int x)\n    {\n        return true;\n    }\n}\n\nenum Mode\n{\n    Alpha,\n    Beta = 2\n}\n\nvoid GlobalFunc()\n{\n}\n";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let symbols = document_symbols_from_program(&program);

        let foo = symbols.iter().find(|s| s.name == "Foo").unwrap();
        assert_eq!(foo.range.start, Position::new(0, 0));
        assert_eq!(foo.selection_range.start, position_of(code, "Foo"));
        let foo_children = foo.children.as_ref().unwrap();

        let field = foo_children
            .iter()
            .find(|s| s.name == "m_Value")
            .unwrap();
        assert_eq!(field.range.start, Position::new(2, 4));
        assert_eq!(field.selection_range.start, position_of(code, "m_Value"));

        let method = foo_children
            .iter()
            .find(|s| s.name == "DoWork")
            .unwrap();
        assert_eq!(method.range.start, Position::new(3, 4));
        assert_eq!(method.selection_range.start, position_of(code, "DoWork"));

        let mode = symbols.iter().find(|s| s.name == "Mode").unwrap();
        assert_eq!(mode.range.start, Position::new(9, 0));
        assert_eq!(mode.selection_range.start, position_of(code, "Mode"));
        let variants = mode.children.as_ref().unwrap();
        let alpha = variants.iter().find(|s| s.name == "Alpha").unwrap();
        assert_eq!(alpha.range.start, Position::new(11, 4));
        assert_eq!(alpha.selection_range.start, position_of(code, "Alpha"));
        let beta = variants.iter().find(|s| s.name == "Beta").unwrap();
        assert_eq!(beta.selection_range.start, position_of(code, "Beta"));

        let function = symbols
            .iter()
            .find(|s| s.name == "GlobalFunc")
            .unwrap();
        assert_eq!(function.range.start, Position::new(15, 0));
        assert_eq!(
            function.selection_range.start,
            position_of(code, "GlobalFunc")
        );
    }

    #[test]
    fn test_workspace_symbols_use_name_ranges() {
        let code = "class Foo\n{\n    int m_Value;\n    bool DoWork(int x) { return true; }\n}\n";
        let mut index = SymbolIndex::default();
        index.index_text("file:///test.c", code, &HashSet::new());

        let foo = workspace_symbols(&index, "Foo");
        let foo = foo.iter().find(|s| s.name == "Foo").unwrap();
        assert_eq!(foo.location.range.start, position_of(code, "Foo"));

        let field = workspace_symbols(&index, "m_Value");
        let field = field.iter().find(|s| s.name == "m_Value").unwrap();
        assert_eq!(
            field.location.range.start,
            position_of(code, "m_Value")
        );

        let method = workspace_symbols(&index, "DoWork");
        let method = method.iter().find(|s| s.name == "DoWork").unwrap();
        assert_eq!(method.location.range.start, position_of(code, "DoWork"));
    }

    #[test]
    fn test_workspace_symbols_fallback_without_name_span() {
        use crate::parser::Position as ParserPosition;

        let span = Span::new(
            ParserPosition::new(4, 7, 0),
            ParserPosition::new(4, 14, 7),
        );
        let symbol = Symbol {
            name: "DepOnly".to_string(),
            kind: SymbolKind::Function,
            type_ref: None,
            span: span.clone(),
            scope: 0,
            modifiers: Vec::new(),
            parent: None,
            value: None,
            signature: None,
            parameters: Vec::new(),
        };
        let mut index = SymbolIndex::default();
        index.by_name.insert(
            "DepOnly".to_string(),
            vec![IndexedSymbol {
                uri: "file:///dep.c".to_string(),
                symbol,
                profiles: PROFILE_BOTH,
            }],
        );

        let out = workspace_symbols(&index, "DepOnly");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].location.range.start, Position::new(3, 6));
        assert_eq!(out[0].location.range.end, Position::new(3, 13));
    }

    #[test]
    fn test_identity_declaration_spans_include_modded_origin_for_references() {
        let base_uri = "file:///modA/4_World/X.c";
        let mod_uri = "file:///modB/4_World/X.c";
        let base_code = "class X\n{\n    static bool Check(int a) { return true; }\n}\n";
        let mod_code = "modded class X\n{\n    override static bool Check(int a)\n    {\n        return super.Check(a);\n    }\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            base_uri,
            base_code,
            &empty,
            true,
            Some("modA".to_string()),
        );
        index.index_text_with_options(
            mod_uri,
            mod_code,
            &empty,
            true,
            Some("modB".to_string()),
        );
        let mut deps: HashMap<String, HashSet<String>> = HashMap::new();
        deps.insert(
            "modB".to_string(),
            ["modA".to_string()].into_iter().collect(),
        );
        index.set_module_dependencies_for_test(deps);
        index.resolve_identities();
        let mut lexer = Lexer::new(mod_code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let doc = DocumentData {
            text: mod_code.to_string(),
            program: Some(program),
            symbol_table: None,
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs: Vec::new(),
            alternate: None,
        };

        // References and rename include the base declaration across the modded
        // chain (query scope of the declaration module plus its dependents).
        let scope = index.global_scope();
        let spans = collect_identity_declaration_spans_in_scope(
            &index,
            None,
            &doc,
            mod_uri,
            "m:X:Check",
            &scope,
            &scope,
            PROFILE_BOTH,
        );
        assert!(
            spans.iter().any(|(uri, _)| uri == base_uri),
            "{:?}",
            spans
        );
        assert!(
            spans.iter().any(|(uri, _)| uri == mod_uri),
            "{:?}",
            spans
        );
    }

    #[test]
    fn test_modded_chain_references_exclude_unrelated_plain_duplicate() {
        let base_uri = "file:///modA/4_World/X.c";
        let mod_uri = "file:///modB/4_World/X.c";
        let dup_uri = "file:///modC/4_World/X.c";
        let code = "class X\n{\n    static bool Check(int a) { return true; }\n}\n";
        let mod_code = "modded class X\n{\n    override static bool Check(int a)\n    {\n        return super.Check(a);\n    }\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            base_uri,
            code,
            &empty,
            true,
            Some("modA".to_string()),
        );
        index.index_text_with_options(
            mod_uri,
            mod_code,
            &empty,
            true,
            Some("modB".to_string()),
        );
        index.index_text_with_options(
            dup_uri,
            code,
            &empty,
            true,
            Some("modC".to_string()),
        );
        let mut deps: HashMap<String, HashSet<String>> = HashMap::new();
        deps.insert(
            "modB".to_string(),
            ["modA".to_string()].into_iter().collect(),
        );
        index.set_module_dependencies_for_test(deps);
        index.resolve_identities();
        let mut lexer = Lexer::new(mod_code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let doc = DocumentData {
            text: mod_code.to_string(),
            program: Some(program),
            symbol_table: None,
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs: Vec::new(),
            alternate: None,
        };

        let scope = index.global_scope();
        let spans = collect_identity_declaration_spans_in_scope(
            &index,
            None,
            &doc,
            mod_uri,
            "m:X:Check",
            &scope,
            &scope,
            PROFILE_BOTH,
        );
        assert!(
            spans.iter().any(|(uri, _)| uri == base_uri),
            "dependency origin declaration must be included: {:?}",
            spans
        );
        assert!(
            spans.iter().any(|(uri, _)| uri == mod_uri),
            "modded declaration must be included: {:?}",
            spans
        );
        assert!(
            !spans.iter().any(|(uri, _)| uri == dup_uri),
            "unrelated plain duplicate must be excluded: {:?}",
            spans
        );
    }

    #[test]
    fn test_call_hierarchy_prepare_incoming_outgoing() {
        let code = r#"class A
{
    void Start()
    {
        Middle();
        Middle();
        Helper();
    }
    void Middle()
    {
        Helper();
    }
    void Helper() {}
}
"#;
        let uri = "file:///test.c";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let doc = DocumentData {
            text: code.to_string(),
            program: Some(program),
            symbol_table: Some(analyzer.get_symbol_table().clone()),
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs: Vec::new(),
            alternate: None,
        };
        let mut index = SymbolIndex::default();
        index.index_text_with_options(uri, code, &HashSet::new(), true, None);
        index.resolve_identities();
        let view = ScopeView::global(&index);
        let scope = index.global_scope();
        let decl_pos = |needle: &str| -> Position {
            let mut position = position_of(code, needle);
            position.character += "void ".len() as u32;
            position
        };

        // Prepare on the declaration name `Start`.
        let identity = usage_identity_at_position(&doc, &view, uri, decl_pos("void Start"))
            .expect("declaration resolves");
        assert_eq!(identity, "m:A:Start");
        let occ = index
            .declaration_for_identity(&identity, None)
            .expect("start declaration");
        let item = call_hierarchy_item(&index, &identity, &occ).expect("item");
        assert_eq!(item.name, "Start");
        assert_eq!(item.detail.as_deref(), Some("A"));
        assert_eq!(item.kind, tower_lsp::lsp_types::SymbolKind::METHOD);
        assert_eq!(item.selection_range.start, decl_pos("void Start"));
        assert_eq!(
            call_hierarchy_identity_from_item(&index, &item).as_deref(),
            Some("m:A:Start")
        );
        assert_eq!(call_hierarchy_item_line(&item), 3);

        // Data-less fallback recovers the declaration identity from range+URI.
        let mut no_data = item.clone();
        no_data.data = None;
        assert_eq!(
            call_hierarchy_identity_from_item(&index, &no_data).as_deref(),
            Some("m:A:Start")
        );
        assert_eq!(call_hierarchy_item_line(&no_data), 3);

        // Prepare on a call site resolves the callee declaration.
        let call_pos = position_of(code, "Middle();");
        let call_identity = usage_identity_at_position(&doc, &view, uri, call_pos)
            .expect("call site resolves");
        assert_eq!(call_identity, "m:A:Middle");

        // Outgoing calls from Start: Middle (two call sites) and Helper.
        let outgoing =
            call_hierarchy_outgoing_calls(&index, uri, 3, None, &scope, PROFILE_BOTH);
        assert_eq!(outgoing.len(), 2, "{:?}", outgoing);
        assert_eq!(outgoing[0].to.name, "Middle");
        assert_eq!(
            outgoing[0].to.selection_range.start,
            decl_pos("void Middle")
        );
        assert_eq!(
            outgoing[0]
                .from_ranges
                .iter()
                .map(|range| range.start.line)
                .collect::<Vec<_>>(),
            vec![4, 5]
        );
        assert_eq!(outgoing[1].to.name, "Helper");
        assert_eq!(
            outgoing[1].to.selection_range.start,
            decl_pos("void Helper")
        );
        assert_eq!(
            outgoing[1]
                .from_ranges
                .iter()
                .map(|range| range.start.line)
                .collect::<Vec<_>>(),
            vec![6]
        );

        // Incoming calls for Helper: Start and Middle.
        let incoming =
            call_hierarchy_incoming_calls(&index, "m:A:Helper", &scope, PROFILE_BOTH);
        assert_eq!(incoming.len(), 2, "{:?}", incoming);
        assert_eq!(incoming[0].from.name, "Start");
        assert_eq!(incoming[0].from.detail.as_deref(), Some("A"));
        assert_eq!(
            incoming[0].from.selection_range.start,
            decl_pos("void Start")
        );
        assert_eq!(
            incoming[0]
                .from_ranges
                .iter()
                .map(|range| range.start.line)
                .collect::<Vec<_>>(),
            vec![6]
        );
        assert_eq!(incoming[1].from.name, "Middle");
        assert_eq!(
            incoming[1].from.selection_range.start,
            decl_pos("void Middle")
        );
        assert_eq!(
            incoming[1]
                .from_ranges
                .iter()
                .map(|range| range.start.line)
                .collect::<Vec<_>>(),
            vec![10]
        );
    }

    #[test]
    fn test_call_hierarchy_modded_super_chain() {
        let base_uri = "file:///base/X.c";
        let mod_uri = "file:///mod/X.c";
        let base_code = "class X\n{\n    void Check() {}\n}\n";
        let mod_code = r#"modded class X
{
    override void Check()
    {
        super.Check();
    }
}
"#;
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            base_uri,
            base_code,
            &empty,
            true,
            Some("modA".to_string()),
        );
        index.index_text_with_options(
            mod_uri,
            mod_code,
            &empty,
            true,
            Some("modB".to_string()),
        );
        index.resolve_identities();
        let mut lexer = Lexer::new(mod_code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let doc = DocumentData {
            text: mod_code.to_string(),
            program: Some(program),
            symbol_table: Some(analyzer.get_symbol_table().clone()),
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs: Vec::new(),
            alternate: None,
        };

        let view = ScopeView::global(&index);
        let scope = index.global_scope();
        // Cursor on `Check` in `super.Check()` resolves to the origin identity.
        let mut super_pos = position_of(mod_code, "super.Check");
        super_pos.character += "super.".len() as u32;
        let identity = usage_identity_at_position(&doc, &view, mod_uri, super_pos)
            .expect("super.Check resolves");
        assert_eq!(identity, "m:X:Check");

        let occ = index
            .declaration_for_identity(&identity, Some("modB"))
            .expect("modded declaration preferred in target module");
        assert_eq!(occ.uri, mod_uri);
        let item = call_hierarchy_item(&index, &identity, &occ).expect("item");
        let mut decl_pos = position_of(mod_code, "override void Check()");
        decl_pos.character += "override void ".len() as u32;
        assert_eq!(item.selection_range.start, decl_pos);
        assert_eq!(item.detail.as_deref(), Some("X"));

        // Outgoing from the modded override: `super.Check()` points to the
        // base/plain declaration (other file), not to the override itself.
        let outgoing = call_hierarchy_outgoing_calls(
            &index,
            mod_uri,
            3,
            Some("modB"),
            &scope,
            PROFILE_BOTH,
        );
        assert_eq!(outgoing.len(), 1, "{:?}", outgoing);
        assert_eq!(outgoing[0].to.name, "Check");
        assert_eq!(outgoing[0].to.uri.as_str(), base_uri);
        let mut base_decl_pos = position_of(base_code, "void Check()");
        base_decl_pos.character += "void ".len() as u32;
        assert_eq!(outgoing[0].to.selection_range.start, base_decl_pos);
        assert_eq!(
            outgoing[0]
                .from_ranges
                .iter()
                .map(|range| range.start.line)
                .collect::<Vec<_>>(),
            vec![4]
        );

        // Incoming for the shared identity includes the modded override caller.
        let incoming =
            call_hierarchy_incoming_calls(&index, "m:X:Check", &scope, PROFILE_BOTH);
        assert_eq!(incoming.len(), 1, "{:?}", incoming);
        assert_eq!(incoming[0].from.name, "Check");
        assert_eq!(incoming[0].from.uri.as_str(), mod_uri);
    }

    #[test]
    fn test_dependency_close_reindex_keeps_usages_when_configured() {
        let mut launch = LaunchConfig {
            root: PathBuf::new(),
            dependency_roots: Vec::new(),
            default_defines: Vec::new(),
            server_defines: Vec::new(),
            client_defines: Vec::new(),
            active_profile: "client".to_string(),
            index_dependency_usages: false,
            cache_enabled: false,
        };
        assert!(!dependency_usages_enabled(&None));
        assert!(!dependency_usages_enabled(&Some(launch.clone())));
        launch.index_dependency_usages = true;
        assert!(dependency_usages_enabled(&Some(launch.clone())));

        let uri = "file:///dep/Dep.c";
        let code = "class Dep\n{\n    void F()\n    {\n        Helper();\n    }\n    void Helper() {}\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            uri,
            code,
            &empty,
            true,
            Some("depMod".to_string()),
        );
        index.resolve_identities();
        assert_eq!(index.outgoing_calls_for(uri, 3, None).len(), 1);

        index.remove_file(uri);
        index.index_text_multi(
            uri,
            code,
            std::slice::from_ref(&empty),
            dependency_usages_enabled(&Some(launch)),
            Some("depMod".to_string()),
        );
        index.resolve_identities();
        assert!(
            index.by_usage.contains_key("Helper"),
            "did_close reindex must keep dependency usages when configured"
        );
        let outgoing = index.outgoing_calls_for(uri, 3, None);
        assert_eq!(outgoing.len(), 1, "{:?}", outgoing);
        assert_eq!(outgoing[0].identity, "m:Dep:Helper");
    }

    #[test]
    fn test_call_hierarchy_identity_validation_and_outgoing_caller_line() {
        let uri = "file:///test.c";
        let code = r#"class A
{
    void Run()
    {
        Helper();
    }
    void Helper() {}
}
"#;
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(uri, code, &empty, true, None);
        index.index_text_with_options(
            "file:///other.c",
            "void Other() {}\n",
            &empty,
            true,
            None,
        );
        index.resolve_identities();
        let occ = index
            .declaration_for_identity("m:A:Run", None)
            .expect("Run declaration");
        let item = call_hierarchy_item(&index, "m:A:Run", &occ).expect("item");
        assert_eq!(
            call_hierarchy_identity_from_item(&index, &item).as_deref(),
            Some("m:A:Run")
        );
        assert_eq!(
            call_hierarchy_outgoing_caller_line(&index, &item, None),
            Some(3)
        );

        let mut bad_identity = item.clone();
        bad_identity.data =
            Some(serde_json::json!({"identity": "l:file:///test.c:3:Run", "line": 3}));
        assert!(call_hierarchy_identity_from_item(&index, &bad_identity).is_none());
        // Invalid data.identity is ignored for outgoing: line fallback still works.
        assert_eq!(
            call_hierarchy_outgoing_caller_line(&index, &bad_identity, None),
            Some(3)
        );

        let mut wrong_kind = item.clone();
        wrong_kind.kind = tower_lsp::lsp_types::SymbolKind::FUNCTION;
        assert!(
            call_hierarchy_outgoing_caller_line(&index, &wrong_kind, None).is_none()
        );

        let mut wrong_uri = item.clone();
        wrong_uri.data = Some(serde_json::json!({"identity": "g:Other", "line": 3}));
        assert!(
            call_hierarchy_outgoing_caller_line(&index, &wrong_uri, None).is_none()
        );

        let mut no_data = item.clone();
        no_data.data = None;
        assert_eq!(
            call_hierarchy_identity_from_item(&index, &no_data).as_deref(),
            Some("m:A:Run")
        );
        assert_eq!(
            call_hierarchy_outgoing_caller_line(&index, &no_data, None),
            Some(3)
        );
    }

    #[test]
    fn test_class_root_declaration_spans_include_dependency_for_references() {
        let dep_uri = "file:///dep/enscript.c";
        let project_uri = "file:///project/OSD.c";
        let dep_code = "class Class { static Class Cast(Class from) { return from; } }\n";
        let project_code = "class ItemBase {}\nclass Hook { void F(ItemBase obj) { ItemBase.Cast(obj); } }\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(dep_uri, dep_code, &empty, true, None);
        index.index_text_with_options(
            project_uri,
            project_code,
            &empty,
            true,
            Some("project".to_string()),
        );
        index.resolve_identities();
        let mut lexer = Lexer::new(project_code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let doc = DocumentData {
            text: project_code.to_string(),
            program: Some(program),
            symbol_table: None,
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs: Vec::new(),
            alternate: None,
        };

        let decl = index
            .declaration_for_identity("m:Class:Cast", Some("project"))
            .expect("Class.Cast declaration");
        assert_eq!(decl.uri, dep_uri);
        let scope = index.global_scope();
        let spans = collect_identity_declaration_spans_in_scope(
            &index,
            None,
            &doc,
            project_uri,
            "m:Class:Cast",
            &scope,
            &scope,
            PROFILE_BOTH,
        );
        assert!(
            spans.iter().any(|(uri, _)| uri == dep_uri),
            "references must include implicit Class root declaration: {:?}",
            spans
        );
    }

    fn parse_doc_with_defines(code: &str, defines: &HashSet<String>) -> DocumentData {
        let mut lexer = Lexer::new(code);
        lexer.set_active_defines(defines);
        let mut parser = Parser::new(lexer.tokenize());
        let program = parser.parse().ok();
        let (symbol_table, widget_refs) = if let Some(ref prog) = program {
            let mut analyzer = SemanticAnalyzer::new();
            let _ = analyzer.analyze(prog);
            (
                Some(analyzer.get_symbol_table().clone()),
                analyzer.get_widget_refs().to_vec(),
            )
        } else {
            (None, Vec::new())
        };
        DocumentData {
            text: code.to_string(),
            program,
            symbol_table,
            diagnostics: Vec::new(),
            generation: 0,
            widget_refs,
            alternate: None,
        }
    }

    fn doc_with_alt_profile(
        code: &str,
        active_defines: &[&str],
        alt_defines: &[&str],
    ) -> DocumentData {
        let active: HashSet<String> = active_defines.iter().map(|s| s.to_string()).collect();
        let alt: HashSet<String> = alt_defines.iter().map(|s| s.to_string()).collect();
        let mut doc = parse_doc_with_defines(code, &active);
        doc.alternate = Some(Box::new(parse_doc_with_defines(code, &alt)));
        doc
    }

    fn is_empty_program(doc: &DocumentData) -> bool {
        doc.program
            .as_ref()
            .is_none_or(|program| program.declarations.is_empty())
    }

    #[test]
    fn test_alt_profile_navigation_in_inactive_server_branch() {
        let code = "#ifdef SERVER\nclass KillHook\n{\n    void Hook(ItemBase item)\n    {\n        ItemBase.Cast(item);\n        int local = 1;\n        local = local + 1;\n    }\n}\n#endif\n";
        let uri = "file:///test/OSD_KillHook.c";
        let doc = doc_with_alt_profile(code, &[], &["SERVER"]);
        let pos_local = position_of(code, "local = local + 1");
        let variants = nav_doc_variants(&doc, pos_local);
        assert_eq!(variants.len(), 2);
        let alt = variants[0];
        let active = variants[1];
        assert!(std::ptr::eq(
            alt,
            doc.alternate.as_deref().unwrap()
        ));
        assert!(!is_empty_program(alt));
        assert!(is_empty_program(active));

        let mut index = SymbolIndex::default();
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        index.index_text_with_options(
            "file:///dep/enscript.c",
            "class Class { static Class Cast(Class from) { return from; } }\n",
            &empty,
            true,
            None,
        );
        index.index_text_with_options(
            "file:///test/ItemBase.c",
            "class ItemBase {}\n",
            &empty,
            true,
            Some("project".to_string()),
        );
        index.index_text_multi(
            uri,
            code,
            &[empty.clone(), server],
            true,
            Some("project".to_string()),
        );
        index.resolve_identities();

        let view = ScopeView::global(&index);
        let scope = index.global_scope();
        let pos_cast = position_of(code, "Cast(item)");
        let local_identity = usage_identity_at_position(alt, &view, uri, pos_local)
            .expect("local identity via alt");
        assert!(local_identity.starts_with("l:"), "{local_identity}");
        assert!(local_identity.ends_with(":local"), "{local_identity}");
        let decl_line = position_of(code, "int local").line;
        let local_spans = collect_identity_declaration_spans_in_scope(
            &index,
            None,
            alt,
            uri,
            &local_identity,
            &scope,
            &scope,
            PROFILE_BOTH,
        );
        assert!(
            local_spans
                .iter()
                .any(|(u, span)| u == uri && span.start.line == decl_line as usize + 1),
            "{:?}",
            local_spans
        );
        let cast_identity = usage_identity_at_position(alt, &view, uri, pos_cast)
            .expect("member identity via alt");
        assert_eq!(cast_identity, "m:Class:Cast");
        assert!(
            index
                .by_identity
                .get(&local_identity)
                .is_some_and(|occs| occs.iter().any(|(u, _)| u == uri)),
            "local references via alt"
        );
        assert!(
            index
                .by_identity
                .get(&cast_identity)
                .is_some_and(|occs| occs.iter().any(|(u, _)| u == uri)),
            "member references via alt"
        );

        let (hover_local, trace_local) = Backend::get_hover_traced_in_doc(
            uri,
            alt,
            pos_local,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        );
        assert!(
            hover_local.is_some(),
            "branch={} reason={}",
            trace_local.branch,
            trace_local.reason
        );
        let (hover_cast, trace_cast) = Backend::get_hover_traced_in_doc(
            uri,
            alt,
            pos_cast,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        );
        assert!(
            hover_cast.is_some(),
            "branch={} reason={}",
            trace_cast.branch,
            trace_cast.reason
        );
        let uri_url = Url::parse(uri).unwrap();
        let local_location = Backend::goto_definition_in_doc(
            &uri_url,
            uri,
            alt,
            pos_local,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        )
        .expect("goto local via alt");
        assert_eq!(local_location.uri.as_str(), uri);
        assert_eq!(local_location.range.start.line, decl_line);
        let cast_location = Backend::goto_definition_in_doc(
            &uri_url,
            uri,
            alt,
            pos_cast,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        )
        .expect("goto member via alt");
        assert_eq!(cast_location.uri.as_str(), "file:///dep/enscript.c");
    }

    #[test]
    fn test_alt_profile_navigation_in_client_only_branch() {
        let code = "#ifndef SERVER\nclass ClientHook\n{\n    void Run()\n    {\n        int count = 0;\n        count = count + 1;\n    }\n}\n#endif\n";
        let uri = "file:///test/ClientHook.c";
        let doc = doc_with_alt_profile(code, &["SERVER"], &[]);
        let pos_count = position_of(code, "count = count + 1");
        let variants = nav_doc_variants(&doc, pos_count);
        assert_eq!(variants.len(), 2);
        let alt = variants[0];
        assert!(!is_empty_program(alt));
        assert!(std::ptr::eq(
            alt,
            doc.alternate.as_deref().unwrap()
        ));

        let mut index = SymbolIndex::default();
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        index.index_text_multi(
            uri,
            code,
            &[empty, server],
            true,
            Some("project".to_string()),
        );
        index.resolve_identities();
        let (hover, trace) = Backend::get_hover_traced_in_doc(
            uri,
            alt,
            pos_count,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        );
        assert!(
            hover.is_some(),
            "branch={} reason={}",
            trace.branch,
            trace.reason
        );
        let uri_url = Url::parse(uri).unwrap();
        let location = Backend::goto_definition_in_doc(
            &uri_url,
            uri,
            alt,
            pos_count,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        )
        .expect("goto local via alt");
        assert_eq!(location.range.start.line, position_of(code, "int count").line);
    }

    #[test]
    fn test_alt_profile_selects_branch_by_position() {
        let code = "class Common\n{\n    void Go() { int shared = 1; }\n}\n#ifdef SERVER\nclass ServerBranch\n{\n    void S() { int x = 1; }\n}\n#else\nclass ClientBranch\n{\n    void C() { int y = 2; }\n}\n#endif\n";
        let uri = "file:///test/Branches.c";
        let doc = doc_with_alt_profile(code, &[], &["SERVER"]);
        let alt = doc.alternate.as_deref().unwrap();

        let pos_server = position_of(code, "x = 1");
        let server_variants = nav_doc_variants(&doc, pos_server);
        assert!(std::ptr::eq(server_variants[0], alt));

        let pos_client = position_of(code, "y = 2");
        let client_variants = nav_doc_variants(&doc, pos_client);
        assert!(std::ptr::eq(client_variants[0], &doc));

        let pos_common = position_of(code, "shared = 1");
        let common_variants = nav_doc_variants(&doc, pos_common);
        assert!(std::ptr::eq(common_variants[0], &doc));

        let (hover_x, trace_x) = Backend::get_hover_traced_in_doc(
            uri,
            server_variants[0],
            pos_server,
            None,
            None,
            PROFILE_BOTH,
            false,
        );
        assert!(
            hover_x.is_some(),
            "server branch: branch={} reason={}",
            trace_x.branch,
            trace_x.reason
        );
        let (hover_y, trace_y) = Backend::get_hover_traced_in_doc(
            uri,
            client_variants[0],
            pos_client,
            None,
            None,
            PROFILE_BOTH,
            false,
        );
        assert!(
            hover_y.is_some(),
            "client branch: branch={} reason={}",
            trace_y.branch,
            trace_y.reason
        );
        let (hover_shared, trace_shared) = Backend::get_hover_traced_in_doc(
            uri,
            common_variants[0],
            pos_common,
            None,
            None,
            PROFILE_BOTH,
            false,
        );
        assert!(
            hover_shared.is_some(),
            "common part: branch={} reason={}",
            trace_shared.branch,
            trace_shared.reason
        );
    }

    #[test]
    fn test_document_symbols_fallback_to_alternate_profile() {
        let code = "#ifdef SERVER\nclass KillHook\n{\n    void Hook() {}\n}\n#endif\n";
        let doc = doc_with_alt_profile(code, &[], &["SERVER"]);
        assert!(is_empty_program(&doc));
        let symbols = document_symbols_for_doc(&doc);
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].name, "KillHook");
    }

    #[test]
    fn test_alternate_document_never_stores_diagnostics() {
        let code = "#ifdef SERVER\nclass Bad\n{\n    void F()\n    {\n        UnknownType x = 1;\n        x = missingIdent;\n    }\n}\n#endif\n";
        let defines: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        let alt = build_alternate_document(code, &defines, 7, SemanticAnalyzer::new);
        assert!(alt.diagnostics.is_empty());
        assert!(alt.program.is_some());
        assert!(alt.symbol_table.is_some());
        assert_eq!(alt.generation, 7);
        assert!(alt.alternate.is_none());

        let broken = "#ifdef SERVER\nclass Broken {\n    void F( {\n#endif\n";
        let alt_broken = build_alternate_document(broken, &defines, 8, SemanticAnalyzer::new);
        assert!(alt_broken.diagnostics.is_empty());
    }

    #[test]
    fn test_alternate_profile_needed_gate() {
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        let server_code = "#ifdef SERVER\nint x;\n#endif\n";
        assert!(alternate_profile_needed(server_code, &empty, &server));
        assert!(!alternate_profile_needed(
            "#ifdef UNRELATED\nint x;\n#endif\n",
            &empty,
            &server
        ));
        assert!(!alternate_profile_needed("int SERVER;\n", &empty, &server));
        assert!(!alternate_profile_needed(server_code, &server, &server.clone()));
    }

    #[test]
    fn test_mixed_class_inactive_branch_navigation() {
        let code = "class Hook\n{\n    void Common()\n    {\n        int shared = 1;\n        shared = shared + 1;\n    }\n#ifdef SERVER\n    void S()\n    {\n        int x = 1;\n        x = x + 1;\n    }\n#endif\n}\n";
        let uri = "file:///test/MixedHook.c";
        let doc = doc_with_alt_profile(code, &[], &["SERVER"]);
        let alt = doc.alternate.as_deref().unwrap();
        let pos_x = position_of(code, "x = x + 1");
        let pos_common = position_of(code, "shared = shared + 1");

        let variants = nav_doc_variants(&doc, pos_x);
        assert_eq!(variants.len(), 2);
        assert!(std::ptr::eq(variants[0], alt));
        let common_variants = nav_doc_variants(&doc, pos_common);
        assert!(std::ptr::eq(common_variants[0], &doc));

        let mut index = SymbolIndex::default();
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        index.index_text_multi(
            uri,
            code,
            &[empty, server],
            true,
            Some("project".to_string()),
        );
        index.resolve_identities();

        let view = ScopeView::global(&index);
        // Active AST sees only the enclosing class span and yields a fake
        // `l:<uri>:0:x` identity; references must use the alt identity instead.
        let active_identity = usage_identity_at_position(&doc, &view, uri, pos_x);
        assert!(
            active_identity
                .as_deref()
                .is_some_and(|id| id.ends_with(":0:x")),
            "{:?}",
            active_identity
        );
        let locations =
            reference_locations_for_doc(&doc, &index, None, uri, pos_x, false, PROFILE_BOTH)
                .expect("references x via alt");
        assert!(!locations.is_empty());
        assert!(locations.iter().all(|loc| loc.uri.as_str() == uri), "{:?}", locations);
        let decl_line = position_of(code, "int x = 1").line;
        let with_decl =
            reference_locations_for_doc(&doc, &index, None, uri, pos_x, true, PROFILE_BOTH)
                .expect("references x with declaration");
        assert!(
            with_decl.iter().any(|loc| loc.range.start.line == decl_line),
            "{:?}",
            with_decl
        );

        let selected = preferred_nav_doc(&doc, pos_x);
        assert!(std::ptr::eq(selected, alt));
        let local_names: Vec<String> = local_completion_symbols(selected, pos_x)
            .iter()
            .map(|symbol| symbol.name.clone())
            .collect();
        assert!(local_names.contains(&"x".to_string()), "{:?}", local_names);

        let pos_s = position_of(code, "S()");
        let item = prepare_call_hierarchy_for_doc(&doc, &index, None, uri, pos_s, PROFILE_BOTH)
            .expect("call hierarchy S via alt");
        assert_eq!(item.name, "S");
        assert!(
            prepare_call_hierarchy_for_doc(&doc, &index, None, uri, pos_x, PROFILE_BOTH)
                .is_none()
        );

        let (hover, trace) = Backend::get_hover_traced_in_doc(
            uri,
            selected,
            pos_x,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        );
        assert!(
            hover.is_some(),
            "branch={} reason={}",
            trace.branch,
            trace.reason
        );
        let uri_url = Url::parse(uri).unwrap();
        let location = Backend::goto_definition_in_doc(
            &uri_url,
            uri,
            selected,
            pos_x,
            Some(&index),
            None,
            PROFILE_BOTH,
            false,
        )
        .expect("goto x via alt");
        assert_eq!(location.uri.as_str(), uri);
        assert_eq!(location.range.start.line, decl_line);
    }

    #[test]
    fn test_mixed_profile_merged_outline_tokens_folding_hints() {
        let code = "class Hook\n{\n    void Common(int a)\n    {\n        Common(1);\n    }\n#ifdef SERVER\n    void ServerOnly(int b)\n    {\n        ServerOnly(2);\n    }\n#else\n    void ClientOnly(int c)\n    {\n        ClientOnly(3);\n    }\n#endif\n}\n#ifdef SERVER\nclass S\n{\n    void F()\n    {\n    }\n}\n#else\nclass C\n{\n    void G()\n    {\n    }\n}\n#endif\n";
        let doc = doc_with_alt_profile(code, &[], &["SERVER"]);

        let symbols = document_symbols_for_doc(&doc);
        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(symbols.len(), 3, "{:?}", names);
        assert!(names.contains(&"Hook"));
        assert!(names.contains(&"S"));
        assert!(names.contains(&"C"));
        let hook = symbols.iter().find(|s| s.name == "Hook").unwrap();
        let child_names: Vec<&str> = hook
            .children
            .as_ref()
            .unwrap()
            .iter()
            .map(|child| child.name.as_str())
            .collect();
        assert_eq!(
            child_names.iter().filter(|name| **name == "Common").count(),
            1,
            "{:?}",
            child_names
        );
        assert!(child_names.contains(&"ServerOnly"), "{:?}", child_names);
        assert!(child_names.contains(&"ClientOnly"), "{:?}", child_names);

        let ranges = folding_ranges_for_doc(&doc);
        let range_keys: HashSet<(u32, Option<u32>, u32, Option<u32>)> = ranges
            .iter()
            .map(|range| {
                (
                    range.start_line,
                    range.start_character,
                    range.end_line,
                    range.end_character,
                )
            })
            .collect();
        assert_eq!(ranges.len(), 3, "{:?}", ranges);
        assert_eq!(range_keys.len(), ranges.len());

        let tokens = raw_semantic_tokens_for_doc(&doc).expect("semantic tokens");
        let unique_tokens: HashSet<(u32, u32, u32, u32)> = tokens.iter().copied().collect();
        assert_eq!(unique_tokens.len(), tokens.len());
        let token_lines: HashSet<u32> = tokens.iter().map(|token| token.0).collect();
        assert!(token_lines.contains(&position_of(code, "class S").line));
        assert!(token_lines.contains(&position_of(code, "class C").line));
        let hook_line = position_of(code, "class Hook").line;
        assert_eq!(
            tokens.iter().filter(|token| token.0 == hook_line).count(),
            1,
            "{:?}",
            tokens
        );

        let range = Range::new(
            Position::new(0, 0),
            Position::new(code.lines().count() as u32 + 1, 0),
        );
        let hints = inlay_hints_for_doc("file:///test/Mixed.c", &doc, None, None, range, PROFILE_BOTH)
            .expect("inlay hints");
        let labels: Vec<String> = hints
            .iter()
            .map(|hint| inlay_hint_label_key(&hint.label))
            .collect();
        assert_eq!(labels.len(), 3, "{:?}", labels);
        for expected in ["a:", "b:", "c:"] {
            assert_eq!(
                labels.iter().filter(|label| label.as_str() == expected).count(),
                1,
                "{:?}",
                labels
            );
        }
    }

    fn dup_workspace(
        configs: &[(&str, &[&str], &[&str])],
        dep_roots: &[&str],
    ) -> Workspace {
        use crate::workspace::ModuleConfig;
        let mut ws = Workspace::default();
        ws.root = PathBuf::from("/proj");
        ws.dependency_roots = dep_roots.iter().map(PathBuf::from).collect();
        for &(config_path, required, dirs) in configs {
            ws.configs.push(ModuleConfig {
                path: PathBuf::from(config_path),
                dir: None,
                files: Vec::new(),
                defines: Vec::new(),
                required_addons: Vec::new(),
                addon_names: Vec::new(),
            });
            if !required.is_empty() {
                ws.module_dependencies.insert(
                    config_path.to_string(),
                    required.iter().map(|dep| (*dep).to_string()).collect(),
                );
            }
            for dir in dirs {
                ws.compiled_dirs.insert(PathBuf::from(*dir));
            }
        }
        ws
    }

    fn dup_uri(path: &str) -> String {
        Url::from_file_path(path).unwrap().to_string()
    }

    fn dup_parse(code: &str, defines: &HashSet<String>) -> Program {
        let mut lexer = Lexer::new(code);
        lexer.set_active_defines(defines);
        let mut parser = Parser::new(lexer.tokenize());
        parser.parse().unwrap()
    }

    #[test]
    fn test_duplicate_plain_class_project_project_both_flagged() {
        let ws = dup_workspace(
            &[
                ("/proj/modA/config.cpp", &[], &["/proj/modA/4_World"]),
                (
                    "/proj/modB/config.cpp",
                    &["/proj/modA/config.cpp"],
                    &["/proj/modB/4_World"],
                ),
            ],
            &[],
        );
        let uri_a = dup_uri("/proj/modA/4_World/A.c");
        let uri_b = dup_uri("/proj/modB/4_World/B.c");
        let code_a = "class DupClass {}\n";
        let code_b = "\nclass DupClass {}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            &uri_a,
            code_a,
            &empty,
            true,
            Some("/proj/modA/config.cpp".to_string()),
        );
        index.index_text_with_options(
            &uri_b,
            code_b,
            &empty,
            true,
            Some("/proj/modB/config.cpp".to_string()),
        );
        let program_a = dup_parse(code_a, &empty);
        let diags_a = duplicate_class_diagnostics(
            &program_a,
            &uri_a,
            &ws,
            &index,
            PROFILE_BOTH,
            false,
        );
        assert_eq!(diags_a.len(), 1, "{:?}", diags_a);
        assert_eq!(diags_a[0].severity, Some(DiagnosticSeverity::ERROR));
        assert!(
            diags_a[0].message.contains("Duplicate plain class 'DupClass'"),
            "{}",
            diags_a[0].message
        );
        assert!(
            diags_a[0].message.contains("/proj/modB/4_World/B.c:2"),
            "{}",
            diags_a[0].message
        );
        assert!(diags_a[0].message.contains("(modB)"), "{}", diags_a[0].message);

        let program_b = dup_parse(code_b, &empty);
        let diags_b = duplicate_class_diagnostics(
            &program_b,
            &uri_b,
            &ws,
            &index,
            PROFILE_BOTH,
            false,
        );
        assert_eq!(diags_b.len(), 1, "{:?}", diags_b);
        assert!(
            diags_b[0].message.contains("/proj/modA/4_World/A.c:1"),
            "{}",
            diags_b[0].message
        );
        assert!(diags_b[0].message.contains("(modA)"), "{}", diags_b[0].message);
    }

    #[test]
    fn test_duplicate_plain_class_project_dependency_only_project_flagged() {
        let ws = dup_workspace(
            &[
                ("/proj/modA/config.cpp", &[], &["/proj/modA/4_World"]),
                ("/dep/vanilla/config.cpp", &[], &[]),
            ],
            &["/dep"],
        );
        let project_uri = dup_uri("/proj/modA/4_World/A.c");
        let dep_uri = dup_uri("/dep/vanilla/4_World/V.c");
        let code = "class DupDep {}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.set_dependency_roots_for_test(vec![PathBuf::from("/dep")]);
        index.index_text_with_options(
            &project_uri,
            code,
            &empty,
            true,
            Some("/proj/modA/config.cpp".to_string()),
        );
        index.index_text_with_options(
            &dep_uri,
            code,
            &empty,
            true,
            Some("/dep/vanilla/config.cpp".to_string()),
        );
        let program = dup_parse(code, &empty);
        let diags = duplicate_class_diagnostics(
            &program,
            &project_uri,
            &ws,
            &index,
            PROFILE_BOTH,
            false,
        );
        assert_eq!(diags.len(), 1, "{:?}", diags);
        assert!(
            diags[0].message.contains("/dep/vanilla/4_World/V.c:1"),
            "{}",
            diags[0].message
        );
        assert!(diags[0].message.contains("(vanilla)"), "{}", diags[0].message);

        let dep_diags = duplicate_class_diagnostics(
            &program,
            &dep_uri,
            &ws,
            &index,
            PROFILE_BOTH,
            false,
        );
        assert!(dep_diags.is_empty(), "{:?}", dep_diags);
        let suppressed = duplicate_class_diagnostics(
            &program,
            &project_uri,
            &ws,
            &index,
            PROFILE_BOTH,
            true,
        );
        assert!(suppressed.is_empty(), "{:?}", suppressed);
    }

    #[test]
    fn test_duplicate_plain_class_modded_and_ifdef_are_not_duplicates() {
        let ws = dup_workspace(
            &[
                ("/proj/modA/config.cpp", &[], &["/proj/modA/4_World"]),
                ("/proj/modB/config.cpp", &[], &["/proj/modB/4_World"]),
            ],
            &[],
        );
        let uri_a = dup_uri("/proj/modA/4_World/A.c");
        let uri_b = dup_uri("/proj/modB/4_World/B.c");
        let modded = "modded class X {}\n";
        let ifdef = "#ifdef SERVER\nclass X : ServerBase {}\n#else\nclass X : ClientBase {}\n#endif\n";
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        let profiles = vec![
            (empty.clone(), PROFILE_CLIENT),
            (server.clone(), PROFILE_SERVER),
        ];
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            &uri_a,
            modded,
            &empty,
            true,
            Some("/proj/modA/config.cpp".to_string()),
        );
        index.index_text_multi_profiles(
            &uri_b,
            "class X {}\n",
            &[(empty.clone(), PROFILE_BOTH)],
            true,
            Some("/proj/modB/config.cpp".to_string()),
        );
        let modded_program = dup_parse(modded, &empty);
        assert!(
            duplicate_class_diagnostics(
                &modded_program,
                &uri_a,
                &ws,
                &index,
                PROFILE_BOTH,
                false,
            )
            .is_empty()
        );

        let ifdef_uri = dup_uri("/proj/modA/4_World/Ifdef.c");
        let mut ifdef_index = SymbolIndex::default();
        ifdef_index.index_text_multi_profiles(
            &ifdef_uri,
            ifdef,
            &profiles,
            true,
            Some("/proj/modA/config.cpp".to_string()),
        );
        let client_program = dup_parse(ifdef, &empty);
        assert!(
            duplicate_class_diagnostics(
                &client_program,
                &ifdef_uri,
                &ws,
                &ifdef_index,
                PROFILE_CLIENT,
                false,
            )
            .is_empty()
        );
        let server_program = dup_parse(ifdef, &server);
        assert!(
            duplicate_class_diagnostics(
                &server_program,
                &ifdef_uri,
                &ws,
                &ifdef_index,
                PROFILE_SERVER,
                false,
            )
            .is_empty()
        );
    }

    #[test]
    fn test_duplicate_plain_class_scope_profile_and_compiled_filters() {
        let ws = dup_workspace(
            &[
                ("/proj/modA/config.cpp", &[], &["/proj/modA/4_World"]),
                (
                    "/proj/modB/config.cpp",
                    &["/proj/modA/config.cpp"],
                    &["/proj/modB/4_World"],
                ),
                ("/proj/modC/config.cpp", &[], &["/proj/modC/4_World"]),
            ],
            &[],
        );
        let uri_a = dup_uri("/proj/modA/4_World/A.c");
        let uri_b = dup_uri("/proj/modB/4_World/B.c");
        let uri_c = dup_uri("/proj/modC/4_World/C.c");
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        let profiles = vec![
            (empty.clone(), PROFILE_CLIENT),
            (server.clone(), PROFILE_SERVER),
        ];
        let code_a = "class X {}\n";
        let code_b = "#ifdef SERVER\nclass X {}\n#endif\n";
        let code_c = "class X {}\n";
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            &uri_a,
            code_a,
            &empty,
            true,
            Some("/proj/modA/config.cpp".to_string()),
        );
        index.index_text_multi_profiles(
            &uri_b,
            code_b,
            &profiles,
            true,
            Some("/proj/modB/config.cpp".to_string()),
        );
        index.index_text_with_options(
            &uri_c,
            code_c,
            &empty,
            true,
            Some("/proj/modC/config.cpp".to_string()),
        );
        let program_a = dup_parse(code_a, &empty);
        // Active client profile: the server-only duplicate in modB is hidden.
        assert!(
            duplicate_class_diagnostics(
                &program_a,
                &uri_a,
                &ws,
                &index,
                PROFILE_CLIENT,
                false,
            )
            .is_empty()
        );
        // Active server profile: the duplicate in the dependent module is visible.
        let server_diags = duplicate_class_diagnostics(
            &program_a,
            &uri_a,
            &ws,
            &index,
            PROFILE_SERVER,
            false,
        );
        assert_eq!(server_diags.len(), 1, "{:?}", server_diags);
        assert!(
            server_diags[0].message.contains("/proj/modB/4_World/B.c:2"),
            "{}",
            server_diags[0].message
        );
        assert!(
            !server_diags[0].message.contains("/proj/modC/4_World/C.c"),
            "unrelated sibling leaked: {}",
            server_diags[0].message
        );

        // File outside compiled dirs: no new noise.
        let uncompiled_uri = dup_uri("/proj/modA/other/U.c");
        assert!(
            duplicate_class_diagnostics(
                &program_a,
                &uncompiled_uri,
                &ws,
                &index,
                PROFILE_BOTH,
                false,
            )
            .is_empty()
        );
    }

    #[test]
    fn test_duplicate_plain_class_within_same_program() {
        let ws = dup_workspace(
            &[("/proj/modA/config.cpp", &[], &["/proj/modA/4_World"])],
            &[],
        );
        let uri = dup_uri("/proj/modA/4_World/T.c");
        let code = "class Twin {}\nclass Twin {}\n";
        let empty: HashSet<String> = HashSet::new();
        let index = SymbolIndex::default();
        let program = dup_parse(code, &empty);
        let diags = duplicate_class_diagnostics(
            &program,
            &uri,
            &ws,
            &index,
            PROFILE_BOTH,
            false,
        );
        assert_eq!(diags.len(), 2, "{:?}", diags);
        assert!(
            diags.iter().any(|d| d.message.contains("/proj/modA/4_World/T.c:2")),
            "{:?}",
            diags
        );
        assert!(
            diags.iter().any(|d| d.message.contains("/proj/modA/4_World/T.c:1")),
            "{:?}",
            diags
        );
    }

    #[test]
    fn test_scoped_input_resolution_hides_invisible_sibling_module() {
        let mod_a = "/proj/modA/config.cpp";
        let mod_dep = "/proj/modDep/config.cpp";
        let mod_c = "/proj/modC/config.cpp";
        let ws = dup_workspace(
            &[
                (mod_a, &[mod_dep], &["/proj/modA/4_World"]),
                (mod_dep, &[], &["/proj/modDep/4_World"]),
                (mod_c, &[], &["/proj/modC/4_World"]),
            ],
            &[],
        );
        let dep_uri = dup_uri("/proj/modDep/4_World/Dep.c");
        let hidden_uri = dup_uri("/proj/modC/4_World/Hidden.c");
        let use_uri = dup_uri("/proj/modA/4_World/Use.c");
        let dep_code = "class DepBase { void Pulse() {} }\n";
        let hidden_code = "class Hidden { void Secret() {} }\n";
        let use_code = "class Use\n{\n    void F(DepBase d, Hidden h)\n    {\n        d.Pulse();\n        h.Secret();\n    }\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(&dep_uri, dep_code, &empty, true, Some(mod_dep.to_string()));
        index.index_text_with_options(&hidden_uri, hidden_code, &empty, true, Some(mod_c.to_string()));
        index.index_text_with_options(&use_uri, use_code, &empty, true, Some(mod_a.to_string()));
        index.resolve_identities();

        let input_scope = ws.input_scope_for_path(std::path::Path::new("/proj/modA/4_World/Use.c"));
        let view = ScopeView::new(&index, input_scope, PROFILE_BOTH);
        assert!(!view.lookup("DepBase").is_empty());
        assert!(view.lookup("Hidden").is_empty());
        assert!(view.is_class_type("DepBase"));
        assert!(!view.is_class_type("Hidden"));

        let doc = parse_doc_with_defines(use_code, &empty);
        let program = doc.program.as_ref().unwrap();
        let pulse_pos = position_of(use_code, "Pulse()");
        let (pulse_obj, _) = find_member_access_at(program, pulse_pos).unwrap();
        assert_eq!(
            resolve_expr_type(pulse_obj, &doc, &view, Some("Use")),
            Some("DepBase".to_string())
        );
        let secret_pos = position_of(use_code, "Secret()");
        let (secret_obj, _) = find_member_access_at(program, secret_pos).unwrap();
        assert_eq!(resolve_expr_type(secret_obj, &doc, &view, Some("Use")), None);

        let visible_members = collect_members("DepBase", &view, &doc, "");
        assert!(visible_members.iter().any(|m| m.label == "Pulse"));
        let hidden_members = collect_members("Hidden", &view, &doc, "");
        assert!(hidden_members.is_empty(), "{:?}", hidden_members);

        let index_guard = Some(&index);
        let (pulse_hover, pulse_trace) = Backend::get_hover_traced_in_doc(
            &use_uri,
            &doc,
            pulse_pos,
            index_guard,
            Some(&ws),
            PROFILE_BOTH,
            false,
        );
        assert!(
            pulse_hover.is_some(),
            "branch={} reason={}",
            pulse_trace.branch,
            pulse_trace.reason
        );
        let (secret_hover, _) = Backend::get_hover_traced_in_doc(
            &use_uri,
            &doc,
            secret_pos,
            index_guard,
            Some(&ws),
            PROFILE_BOTH,
            false,
        );
        assert!(secret_hover.is_none(), "hidden sibling must not resolve");

        let uri_url = Url::parse(&use_uri).unwrap();
        let pulse_def = Backend::goto_definition_in_doc(
            &uri_url,
            &use_uri,
            &doc,
            pulse_pos,
            index_guard,
            Some(&ws),
            PROFILE_BOTH,
            false,
        )
        .expect("visible dependency member resolves");
        assert_eq!(pulse_def.uri.as_str(), dep_uri.as_str());
        let secret_def = Backend::goto_definition_in_doc(
            &uri_url,
            &use_uri,
            &doc,
            secret_pos,
            index_guard,
            Some(&ws),
            PROFILE_BOTH,
            false,
        );
        assert!(secret_def.is_none(), "hidden sibling member must not resolve");
    }

    #[test]
    fn test_profile_aware_parents_members_and_alt_profile_resolution() {
        let mod_cfg = "/proj/mod/config.cpp";
        let ws = dup_workspace(&[(mod_cfg, &[], &["/proj/mod/4_World"])], &[]);
        let man_code = "#ifdef SERVER\nclass ManBase { void ServerMember() {} }\nclass Man : ManBase { void ServerOnly() {} }\n#else\nclass InventoryBase { void ClientMember() {} }\nclass Man : InventoryBase { void ClientOnly() {} }\n#endif\n";
        let hook_code = "#ifdef SERVER\nclass Hook\n{\n    void F(Man m)\n    {\n        m.ServerMember();\n    }\n}\n#endif\n";
        let man_uri = dup_uri("/proj/mod/4_World/Man.c");
        let hook_uri = dup_uri("/proj/mod/4_World/Hook.c");
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        let profiles = vec![
            (empty.clone(), PROFILE_CLIENT),
            (server.clone(), PROFILE_SERVER),
        ];
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(&man_uri, man_code, &profiles, true, Some(mod_cfg.to_string()));
        index.index_text_multi_profiles(&hook_uri, hook_code, &profiles, true, Some(mod_cfg.to_string()));
        index.resolve_identities();

        let scope = ws.input_scope_for_path(std::path::Path::new("/proj/mod/4_World/Man.c"));
        let server_view = ScopeView::new(&index, scope.clone(), PROFILE_SERVER);
        let client_view = ScopeView::new(&index, scope, PROFILE_CLIENT);
        assert_eq!(server_view.class_parent("Man").as_deref(), Some("ManBase"));
        assert_eq!(client_view.class_parent("Man").as_deref(), Some("InventoryBase"));
        assert!(server_view.find_member_in_hierarchy("Man", "ServerMember").is_some());
        assert!(server_view.find_member_in_hierarchy("Man", "ClientMember").is_none());
        assert!(client_view.find_member_in_hierarchy("Man", "ClientMember").is_some());
        assert!(client_view.find_member_in_hierarchy("Man", "ServerMember").is_none());
        assert!(!server_view.lookup("ServerOnly").is_empty());
        assert!(server_view.lookup("ClientOnly").is_empty());
        assert!(!client_view.lookup("ClientOnly").is_empty());
        assert!(client_view.lookup("ServerOnly").is_empty());

        // Alternate-profile document (server AST while active profile is
        // client) resolves the server-only member through the server profile.
        let hook_doc = doc_with_alt_profile(hook_code, &[], &["SERVER"]);
        let alt = hook_doc.alternate.as_deref().unwrap();
        let server_pos = position_of(hook_code, "ServerMember()");
        let (hover_server, server_trace) = Backend::get_hover_traced_in_doc(
            &hook_uri,
            alt,
            server_pos,
            Some(&index),
            Some(&ws),
            PROFILE_SERVER,
            false,
        );
        assert!(
            hover_server.is_some(),
            "branch={} reason={}",
            server_trace.branch,
            server_trace.reason
        );
        let (hover_client, _) = Backend::get_hover_traced_in_doc(
            &hook_uri,
            alt,
            server_pos,
            Some(&index),
            Some(&ws),
            PROFILE_CLIENT,
            false,
        );
        assert!(
            hover_client.is_none(),
            "server-only member must not resolve in the client profile"
        );

        // Active client profile + position in the `#ifdef SERVER` branch uses
        // the alternate-profile AST and its server profile.
        let variants = nav_doc_variants(&hook_doc, server_pos);
        let selected = variants[0];
        assert!(std::ptr::eq(selected, alt));
        let profile = nav_candidate_profile(&hook_doc, selected, PROFILE_CLIENT);
        assert_eq!(profile, PROFILE_SERVER);
        let input_scope =
            ws.input_scope_for_path(std::path::Path::new("/proj/mod/4_World/Hook.c"));
        let view = ScopeView::new(&index, input_scope, profile);
        assert_eq!(
            usage_identity_at_position(selected, &view, &hook_uri, server_pos).as_deref(),
            Some("m:ManBase:ServerMember")
        );
    }

    const REVERSE_BASE_CODE: &str = "class Base\n{\n    void Check() {}\n}\n";
    const REVERSE_USER_CODE: &str = "class User\n{\n    void Run(Base b)\n    {\n        b.Check();\n    }\n}\n";
    const REVERSE_OVERRIDE_CODE: &str = "modded class Base\n{\n    override void Check()\n    {\n        super.Check();\n    }\n}\nclass Caller\n{\n    void Call(Base b)\n    {\n        b.Check();\n    }\n}\n";
    const REVERSE_OTHER_CODE: &str = "class Base\n{\n    void Check() {}\n}\nclass Other\n{\n    void Call(Base b)\n    {\n        b.Check();\n    }\n}\n";

    struct ReverseScopeFixture {
        ws: Workspace,
        index: SymbolIndex,
        mod_a: String,
        mod_b: String,
        base_uri: String,
        user_uri: String,
        override_uri: String,
        other_uri: String,
        base_doc: DocumentData,
        override_doc: DocumentData,
        check_pos: Position,
        override_check_pos: Position,
    }

    fn reverse_scope_fixture() -> ReverseScopeFixture {
        let mod_a = "/proj/modA/config.cpp".to_string();
        let mod_b = "/proj/modB/config.cpp".to_string();
        let mod_c = "/proj/modC/config.cpp".to_string();
        let ws = dup_workspace(
            &[
                (mod_a.as_str(), &[], &["/proj/modA/4_World"]),
                (mod_b.as_str(), &[mod_a.as_str()], &["/proj/modB/4_World"]),
                (mod_c.as_str(), &[], &["/proj/modC/4_World"]),
            ],
            &[],
        );
        let base_uri = dup_uri("/proj/modA/4_World/Base.c");
        let user_uri = dup_uri("/proj/modA/4_World/User.c");
        let override_uri = dup_uri("/proj/modB/4_World/Override.c");
        let other_uri = dup_uri("/proj/modC/4_World/Other.c");
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(&base_uri, REVERSE_BASE_CODE, &empty, true, Some(mod_a.clone()));
        index.index_text_with_options(&user_uri, REVERSE_USER_CODE, &empty, true, Some(mod_a.clone()));
        index.index_text_with_options(
            &override_uri,
            REVERSE_OVERRIDE_CODE,
            &empty,
            true,
            Some(mod_b.clone()),
        );
        index.index_text_with_options(&other_uri, REVERSE_OTHER_CODE, &empty, true, Some(mod_c));
        index.resolve_identities();
        let base_doc = parse_doc_with_defines(REVERSE_BASE_CODE, &empty);
        let override_doc = parse_doc_with_defines(REVERSE_OVERRIDE_CODE, &empty);
        let check_pos = position_of(REVERSE_BASE_CODE, "Check()");
        let override_check_pos = {
            let mut pos = position_of(REVERSE_OVERRIDE_CODE, "Check()");
            // `override void Check()` is the first `Check()` in the override file.
            pos.character += 0;
            pos
        };
        ReverseScopeFixture {
            ws,
            index,
            mod_a,
            mod_b,
            base_uri,
            user_uri,
            override_uri,
            other_uri,
            base_doc,
            override_doc,
            check_pos,
            override_check_pos,
        }
    }

    #[test]
    fn test_references_reverse_scope_profile_and_include_declaration() {
        let fx = reverse_scope_fixture();
        let locations = reference_locations_for_doc(
            &fx.base_doc,
            &fx.index,
            Some(&fx.ws),
            &fx.base_uri,
            fx.check_pos,
            false,
            PROFILE_BOTH,
        )
        .expect("references from base");
        let uris: HashSet<&str> = locations.iter().map(|l| l.uri.as_str()).collect();
        assert!(uris.contains(fx.user_uri.as_str()), "{:?}", uris);
        assert!(uris.contains(fx.override_uri.as_str()), "{:?}", uris);
        assert!(!uris.contains(fx.other_uri.as_str()), "unrelated sibling leaked: {:?}", uris);
        assert!(
            locations.iter().all(|l| l.uri.as_str() != fx.base_uri.as_str()),
            "declaration must be omitted without include_declaration: {:?}",
            locations
        );
        let with_decl = reference_locations_for_doc(
            &fx.base_doc,
            &fx.index,
            Some(&fx.ws),
            &fx.base_uri,
            fx.check_pos,
            true,
            PROFILE_BOTH,
        )
        .expect("references from base with declaration");
        assert!(
            with_decl.iter().any(|l| l.uri.as_str() == fx.base_uri.as_str()),
            "base declaration expected with include_declaration: {:?}",
            with_decl
        );
        assert!(
            with_decl.iter().any(|l| l.uri.as_str() == fx.override_uri.as_str()),
            "modded override in dependent module expected: {:?}",
            with_decl
        );
        assert!(
            with_decl.iter().all(|l| l.uri.as_str() != fx.other_uri.as_str()),
            "unrelated sibling leaked: {:?}",
            with_decl
        );

        // Querying from the modded override in the dependent module still
        // includes the base declaration in the dependency module.
        let from_override = reference_locations_for_doc(
            &fx.override_doc,
            &fx.index,
            Some(&fx.ws),
            &fx.override_uri,
            fx.override_check_pos,
            true,
            PROFILE_BOTH,
        )
        .expect("references from override");
        let override_uris: HashSet<&str> =
            from_override.iter().map(|l| l.uri.as_str()).collect();
        assert!(override_uris.contains(fx.base_uri.as_str()), "{:?}", override_uris);
        assert!(override_uris.contains(fx.override_uri.as_str()), "{:?}", override_uris);
        assert!(!override_uris.contains(fx.other_uri.as_str()), "{:?}", override_uris);
    }

    #[test]
    fn test_references_profile_filter_excludes_inactive_ifdef_usage() {
        let mod_cfg = "/proj/mod/config.cpp";
        let ws = dup_workspace(&[(mod_cfg, &[], &["/proj/mod/4_World"])], &[]);
        let uri = dup_uri("/proj/mod/4_World/Profile.c");
        let code = "class X\n{\n    void Check() {}\n}\nclass Caller\n{\n    void Common()\n    {\n        X x;\n        x.Check();\n    }\n#ifdef SERVER\n    void ServerOnly()\n    {\n        X x;\n        x.Check();\n    }\n#endif\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        let profiles = vec![
            (empty.clone(), PROFILE_CLIENT),
            (server.clone(), PROFILE_SERVER),
        ];
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(&uri, code, &profiles, true, Some(mod_cfg.to_string()));
        index.resolve_identities();
        let doc = parse_doc_with_defines(code, &empty);
        let check_pos = position_of(code, "Check() {}");

        let client_locs = reference_locations_for_doc(
            &doc,
            &index,
            Some(&ws),
            &uri,
            check_pos,
            false,
            PROFILE_CLIENT,
        )
        .expect("client references");
        assert_eq!(client_locs.len(), 1, "{:?}", client_locs);
        let server_usage_line = code
            .lines()
            .enumerate()
            .filter(|(_, line)| line.contains("x.Check();"))
            .map(|(line, _)| line as u32)
            .last()
            .unwrap();
        assert!(
            client_locs.iter().all(|loc| loc.range.start.line != server_usage_line),
            "server-only usage leaked into client references: {:?}",
            client_locs
        );

        let server_locs = reference_locations_for_doc(
            &doc,
            &index,
            Some(&ws),
            &uri,
            check_pos,
            false,
            PROFILE_SERVER,
        )
        .expect("server references");
        assert_eq!(server_locs.len(), 2, "{:?}", server_locs);
        assert!(
            server_locs
                .iter()
                .any(|loc| loc.range.start.line == server_usage_line),
            "server-only usage missing in server references: {:?}",
            server_locs
        );
    }

    #[test]
    fn test_implementation_and_call_hierarchy_reverse_scope() {
        let fx = reverse_scope_fixture();

        let impl_locs = implementation_locations(
            &fx.base_doc,
            &fx.index,
            Some(&fx.ws),
            &fx.base_uri,
            fx.check_pos,
            PROFILE_BOTH,
        );
        assert_eq!(impl_locs.len(), 1, "{:?}", impl_locs);
        assert_eq!(impl_locs[0].uri.as_str(), fx.override_uri.as_str());

        let query_scope = fx.ws.symbol_query_scope_for_module(&fx.mod_a);
        assert!(query_scope.modules.contains(&fx.mod_b));
        let incoming = call_hierarchy_incoming_calls(
            &fx.index,
            "m:Base:Check",
            &query_scope,
            PROFILE_BOTH,
        );
        assert!(!incoming.is_empty(), "incoming calls expected");
        assert!(
            incoming
                .iter()
                .any(|call| call.from.uri.as_str() == fx.user_uri.as_str()),
            "{:?}",
            incoming
        );
        assert!(
            incoming
                .iter()
                .any(|call| call.from.uri.as_str() == fx.override_uri.as_str()),
            "dependent module callers must be included: {:?}",
            incoming
        );
        assert!(
            incoming
                .iter()
                .all(|call| call.from.uri.as_str() != fx.other_uri.as_str()),
            "unrelated sibling caller leaked: {:?}",
            incoming
        );

        let mod_b_input_scope =
            fx.ws
                .input_scope_for_path(std::path::Path::new("/proj/modB/4_World/Override.c"));
        let override_method_line = REVERSE_OVERRIDE_CODE
            .lines()
            .position(|line| line.contains("override void Check"))
            .unwrap() as usize
            + 1;
        let outgoing = call_hierarchy_outgoing_calls(
            &fx.index,
            &fx.override_uri,
            override_method_line,
            Some(&fx.mod_b),
            &mod_b_input_scope,
            PROFILE_BOTH,
        );
        assert_eq!(outgoing.len(), 1, "{:?}", outgoing);
        assert_eq!(outgoing[0].to.name, "Check");
        assert_eq!(outgoing[0].to.uri.as_str(), fx.base_uri.as_str());
        assert!(
            outgoing
                .iter()
                .all(|call| call.to.uri.as_str() != fx.other_uri.as_str())
        );
    }

    #[test]
    fn test_rename_reverse_scope_and_dependency_refusal() {
        let fx = reverse_scope_fixture();
        let documents: Arc<DashMap<String, DocumentData>> = Arc::new(DashMap::new());
        for (uri, code) in [
            (&fx.base_uri, REVERSE_BASE_CODE),
            (&fx.user_uri, REVERSE_USER_CODE),
            (&fx.override_uri, REVERSE_OVERRIDE_CODE),
            (&fx.other_uri, REVERSE_OTHER_CODE),
        ] {
            documents.insert(
                uri.clone(),
                DocumentData {
                    text: code.to_string(),
                    program: None,
                    symbol_table: None,
                    diagnostics: Vec::new(),
                    generation: 0,
                    widget_refs: Vec::new(),
                    alternate: None,
                },
            );
        }
        let workspace = Arc::new(RwLock::new(Some(fx.ws.clone())));
        let edit = build_rename_edit(
            &fx.base_doc,
            &fx.index,
            &fx.base_uri,
            fx.check_pos,
            "RenamedCheck",
            &documents,
            &workspace,
            PROFILE_BOTH,
        )
        .expect("rename from base")
        .expect("edits");
        let changes = edit.changes.unwrap();
        let changed: HashSet<String> = changes.keys().map(|url| url.to_string()).collect();
        assert!(changed.contains(&fx.base_uri), "{:?}", changed);
        assert!(changed.contains(&fx.user_uri), "{:?}", changed);
        assert!(changed.contains(&fx.override_uri), "{:?}", changed);
        assert!(!changed.contains(&fx.other_uri), "unrelated sibling edited: {:?}", changed);

        let override_edit = build_rename_edit(
            &fx.override_doc,
            &fx.index,
            &fx.override_uri,
            fx.override_check_pos,
            "RenamedCheck",
            &documents,
            &workspace,
            PROFILE_BOTH,
        )
        .expect("rename from override")
        .expect("edits");
        let override_changes = override_edit.changes.unwrap();
        let override_changed: HashSet<String> =
            override_changes.keys().map(|url| url.to_string()).collect();
        assert!(override_changed.contains(&fx.base_uri), "{:?}", override_changed);
        assert!(override_changed.contains(&fx.override_uri), "{:?}", override_changed);
        assert!(!override_changed.contains(&fx.other_uri), "{:?}", override_changed);

        // Renaming a symbol declared only in a dependency root is refused.
        let dep_mod = "/proj/mod/config.cpp";
        let dep_root = "/dep";
        let dep_ws = dup_workspace(&[(dep_mod, &[], &["/proj/mod/4_World"])], &[dep_root]);
        let dep_uri = dup_uri("/dep/scripts/Dep.c");
        let use_uri = dup_uri("/proj/mod/4_World/UseDep.c");
        let dep_code = "class Dep { void M() {} }\n";
        let use_code = "class UseDep\n{\n    void F(Dep d)\n    {\n        d.M();\n    }\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut dep_index = SymbolIndex::default();
        dep_index.set_dependency_roots_for_test(vec![PathBuf::from(dep_root)]);
        dep_index.index_text_with_options(&dep_uri, dep_code, &empty, true, Some("/dep/scripts/config.cpp".to_string()));
        dep_index.index_text_with_options(&use_uri, use_code, &empty, true, Some(dep_mod.to_string()));
        dep_index.resolve_identities();
        let use_doc = parse_doc_with_defines(use_code, &empty);
        let dep_documents: Arc<DashMap<String, DocumentData>> = Arc::new(DashMap::new());
        dep_documents.insert(
            use_uri.clone(),
            DocumentData {
                text: use_code.to_string(),
                program: None,
                symbol_table: None,
                diagnostics: Vec::new(),
                generation: 0,
                widget_refs: Vec::new(),
                alternate: None,
            },
        );
        let dep_workspace = Arc::new(RwLock::new(Some(dep_ws)));
        let m_pos = position_of(use_code, "M();");
        let err = build_rename_edit(
            &use_doc,
            &dep_index,
            &use_uri,
            m_pos,
            "RenamedM",
            &dep_documents,
            &dep_workspace,
            PROFILE_BOTH,
        )
        .expect_err("dependency-root symbol rename must be refused");
        assert!(err.contains("dependency roots"), "{err}");
    }

    fn symbol_search_query(query: &str) -> WorkspaceSymbolQuery {
        WorkspaceSymbolQuery::default_search(query)
    }

    fn symbol_search_with(
        query: &str,
        class: Option<&str>,
        container: Option<&str>,
        module: Option<&str>,
    ) -> WorkspaceSymbolQuery {
        let mut parsed = symbol_search_query(query);
        parsed.class = class.map(str::to_string);
        parsed.container = container.map(str::to_string);
        parsed.module = module.map(str::to_string);
        parsed
    }

    fn symbol_workspace(configs: &[(&str, &[&str])], dep_roots: &[&str]) -> Workspace {
        let entries: Vec<(&str, &[&str], &[&str])> = configs
            .iter()
            .map(|(config, deps)| (*config, *deps, &[] as &[&str]))
            .collect();
        dup_workspace(&entries, dep_roots)
    }

    fn index_symbol_module_file(
        index: &mut SymbolIndex,
        module: &str,
        path: &str,
        code: &str,
    ) -> String {
        let uri = dup_uri(path);
        index.index_text_with_options(
            &uri,
            code,
            &HashSet::new(),
            true,
            Some(module.to_string()),
        );
        uri
    }

    fn symbol_entry_tuples(
        entries: &[WorkspaceSymbolEntry],
    ) -> Vec<(String, String, String, String, String, String)> {
        entries
            .iter()
            .map(|entry| {
                (
                    entry.info.name.clone(),
                    entry.info.container_name.clone().unwrap_or_default(),
                    entry.module.clone(),
                    entry.origin.to_string(),
                    entry.relation.unwrap_or("").to_string(),
                    entry.declaration.unwrap_or("").to_string(),
                )
            })
            .collect()
    }

    fn symbol_class_fixture() -> (Workspace, SymbolIndex) {
        let mod_a = "/proj/src/mods/OneShotDevaliada/config.cpp";
        let mod_b = "/proj/src/mods/tR_Custom/config.cpp";
        let ws = symbol_workspace(&[(mod_a, &[]), (mod_b, &[mod_a])], &["/dep"]);
        let mut index = SymbolIndex::default();
        index.set_dependency_roots_for_test(vec![PathBuf::from("/dep")]);
        index_symbol_module_file(
            &mut index,
            "/dep/config.cpp",
            "/dep/enscript.c",
            "class Class\n{\n    static Class Cast(Class from) { return from; }\n    void MethodA() {}\n}\nclass ExpansionZone\n{\n    void Check() {}\n}\n",
        );
        index_symbol_module_file(
            &mut index,
            mod_a,
            "/proj/src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c",
            "class OSD_Base\n{\n    void BaseMethod() {}\n    void Check() {}\n}\nclass OSD_ObjectiveDispatch extends OSD_Base\n{\n    void Check() {}\n    void CHECK_BACKWARD_OK() {}\n    int m_Field;\n}\nclass ItemBase\n{\n}\nclass PlayerBase extends ItemBase\n{\n}\n",
        );
        index_symbol_module_file(
            &mut index,
            mod_b,
            "/proj/src/mods/tR_Custom/4_World/BanditCamp/OSD_ObjectiveDispatch_BanditCamp.c",
            "modded class OSD_ObjectiveDispatch\n{\n    override void Check() {}\n}\n",
        );
        index.resolve_identities();
        (ws, index)
    }

    #[test]
    fn test_workspace_symbols_project_first_and_match_quality() {
        let ws = symbol_workspace(&[("/proj/src/mods/ModA/config.cpp", &[])], &["/dep"]);
        let mut index = SymbolIndex::default();
        index.set_dependency_roots_for_test(vec![PathBuf::from("/dep")]);
        let dep_uri = index_symbol_module_file(
            &mut index,
            "/dep/config.cpp",
            "/dep/scripts/Check.c",
            "class Check {}\n",
        );
        let project_uri = index_symbol_module_file(
            &mut index,
            "/proj/src/mods/ModA/config.cpp",
            "/proj/src/mods/ModA/4_World/Check.c",
            "class Check {}\nclass CheckPrefix {}\nclass MyCheck {}\n",
        );

        let result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("Check"),
        );
        let summary: Vec<(String, String, &'static str)> = result
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.info.name.clone(),
                    entry.info.location.uri.to_string(),
                    entry.origin,
                )
            })
            .collect();
        assert_eq!(
            summary[0],
            ("Check".to_string(), project_uri.clone(), "project")
        );
        assert_eq!(summary[1], ("Check".to_string(), dep_uri.clone(), "dep"));
        assert_eq!(summary[2].0, "CheckPrefix");
        assert_eq!(summary[3].0, "MyCheck");
        assert!(result.hint.is_none());
        assert_eq!(result.entries[0].module, "ModA");
        assert_eq!(result.entries[1].module, "dep");
    }

    #[test]
    fn test_workspace_symbols_limit_applies_after_filters_and_ranking() {
        let ws = symbol_workspace(&[("/proj/src/mods/ModA/config.cpp", &[])], &["/dep"]);
        let mut index = SymbolIndex::default();
        index.set_dependency_roots_for_test(vec![PathBuf::from("/dep")]);
        let mut dep_code = String::new();
        for index_value in 0..250 {
            dep_code.push_str(&format!("class CheckDep{index_value} {{}}\n"));
        }
        index_symbol_module_file(
            &mut index,
            "/dep/config.cpp",
            "/dep/scripts/Many.c",
            &dep_code,
        );
        let project_uri = index_symbol_module_file(
            &mut index,
            "/proj/src/mods/ModA/config.cpp",
            "/proj/src/mods/ModA/4_World/Check.c",
            "class Check {}\n",
        );

        let result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("Check"),
        );
        assert_eq!(result.entries.len(), WORKSPACE_SYMBOL_LIMIT);
        assert_eq!(result.entries[0].info.name, "Check");
        assert_eq!(result.entries[0].info.location.uri.to_string(), project_uri);
        assert_eq!(result.entries[0].origin, "project");

        let mut limited = symbol_search_query("Check");
        limited.limit = 5;
        let limited_result =
            workspace_symbol_search(&index, Some(&ws), PROFILE_BOTH, &limited);
        assert_eq!(limited_result.entries.len(), 5);
        assert_eq!(limited_result.entries[0].info.name, "Check");
        assert_eq!(limited_result.entries[0].origin, "project");

        let mut root_only = symbol_search_query("Check");
        root_only.scope = SymbolScopeFilter::Root;
        let root_result = workspace_symbol_search(&index, Some(&ws), PROFILE_BOTH, &root_only);
        assert_eq!(root_result.entries.len(), 1);
        assert_eq!(
            root_result.entries[0].info.location.uri.to_string(),
            project_uri
        );
    }

    #[test]
    fn test_workspace_symbols_class_method_hierarchy_and_filters() {
        let (ws, index) = symbol_class_fixture();

        let dispatch = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("OSD_ObjectiveDispatch.Check"),
        );
        let dispatch_tuples = symbol_entry_tuples(&dispatch.entries);
        let expected_exact = vec![
            (
                "Check".to_string(),
                "OSD_ObjectiveDispatch".to_string(),
                "OneShotDevaliada".to_string(),
                "project".to_string(),
                "origin".to_string(),
                "inherit".to_string(),
            ),
            (
                "Check".to_string(),
                "OSD_ObjectiveDispatch".to_string(),
                "tR_Custom".to_string(),
                "project".to_string(),
                "origin".to_string(),
                "modded".to_string(),
            ),
            (
                "Check".to_string(),
                "OSD_Base".to_string(),
                "OneShotDevaliada".to_string(),
                "project".to_string(),
                "parent".to_string(),
                "inherit".to_string(),
            ),
        ];
        assert_eq!(dispatch_tuples.len(), 4, "{:?}", dispatch_tuples);
        assert_eq!(&dispatch_tuples[..3], expected_exact.as_slice());
        assert_eq!(
            dispatch_tuples[3],
            (
                "CHECK_BACKWARD_OK".to_string(),
                "OSD_ObjectiveDispatch".to_string(),
                "OneShotDevaliada".to_string(),
                "project".to_string(),
                "origin".to_string(),
                "inherit".to_string(),
            )
        );
        assert!(dispatch.hint.is_none());

        let mut exact_dispatch_query = symbol_search_query("OSD_ObjectiveDispatch.Check");
        exact_dispatch_query.exact = true;
        let exact_dispatch = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &exact_dispatch_query,
        );
        assert_eq!(
            symbol_entry_tuples(&exact_dispatch.entries),
            expected_exact
        );

        let class_check = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("Class.Check"),
        );
        assert!(class_check.entries.is_empty());
        assert_eq!(
            class_check.hint.as_deref(),
            Some("Check не объявлен в Class (включая modded Class). Для глобального поиска: symbols Check --exact [--scope root|deps]; для точного класса: symbols Check --container <ClassName>; для override-семейства: implementation.")
        );

        let other_missing = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("OSD_ObjectiveDispatch.NoSuch"),
        );
        assert!(other_missing.entries.is_empty());
        assert_eq!(
            other_missing.hint.as_deref(),
            Some("NoSuch не объявлен в OSD_ObjectiveDispatch (включая modded OSD_ObjectiveDispatch и предков). Для глобального поиска: symbols NoSuch --exact [--scope root|deps]; для точного класса: symbols NoSuch --container OSD_ObjectiveDispatch; для override-семейства: implementation.")
        );

        let missing_class = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("NoSuchClass.Check"),
        );
        assert!(missing_class.entries.is_empty());
        assert_eq!(
            missing_class.hint.as_deref(),
            Some("Класс 'NoSuchClass' не найден в выбранном scope/module.")
        );

        let item_cast = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("ItemBase.Cast"),
        );
        assert_eq!(
            symbol_entry_tuples(&item_cast.entries),
            vec![(
                "Cast".to_string(),
                "Class".to_string(),
                "dep".to_string(),
                "dep".to_string(),
                "parent".to_string(),
                "inherit".to_string(),
            )]
        );

        let player_cast = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_with("Cast", Some("PlayerBase"), None, None),
        );
        assert_eq!(
            symbol_entry_tuples(&player_cast.entries),
            vec![(
                "Cast".to_string(),
                "Class".to_string(),
                "dep".to_string(),
                "dep".to_string(),
                "parent".to_string(),
                "inherit".to_string(),
            )]
        );

        let all_members = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_with("", Some("OSD_ObjectiveDispatch"), None, None),
        );
        let all_tuples = symbol_entry_tuples(&all_members.entries);
        assert!(all_tuples.iter().any(|tuple| {
            tuple.0 == "Cast"
                && tuple.1 == "Class"
                && tuple.3 == "dep"
                && tuple.4 == "parent"
                && tuple.5 == "inherit"
        }));
        assert!(all_tuples
            .iter()
            .any(|tuple| tuple.0 == "BaseMethod" && tuple.1 == "OSD_Base"));
        assert!(all_tuples
            .iter()
            .any(|tuple| tuple.0 == "m_Field" && tuple.1 == "OSD_ObjectiveDispatch"));

        let mut container_query =
            symbol_search_with("Check", None, Some("OSD_ObjectiveDispatch"), None);
        container_query.exact = true;
        let container_result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &container_query,
        );
        let container_tuples = symbol_entry_tuples(&container_result.entries);
        assert_eq!(container_tuples.len(), 2, "{:?}", container_tuples);
        assert!(container_tuples
            .iter()
            .all(|tuple| tuple.1 == "OSD_ObjectiveDispatch"));
        assert!(container_tuples
            .iter()
            .all(|tuple| tuple.4.is_empty() && tuple.5.is_empty()));
        assert!(container_result
            .entries
            .iter()
            .all(|entry| entry.relation.is_none() && entry.declaration.is_none()));

        let mut exact_query = symbol_search_query("Check");
        exact_query.exact = true;
        let exact_result =
            workspace_symbol_search(&index, Some(&ws), PROFILE_BOTH, &exact_query);
        assert!(!exact_result.entries.is_empty());
        assert!(exact_result
            .entries
            .iter()
            .all(|entry| entry.info.name == "Check"));

        let mut exact_empty = symbol_search_query("");
        exact_empty.exact = true;
        let exact_empty_result =
            workspace_symbol_search(&index, Some(&ws), PROFILE_BOTH, &exact_empty);
        assert!(exact_empty_result.entries.is_empty());

        let mut kind_query = symbol_search_with("", Some("OSD_ObjectiveDispatch"), None, None);
        kind_query.kind = Some(SymbolKind::Method);
        let methods_result =
            workspace_symbol_search(&index, Some(&ws), PROFILE_BOTH, &kind_query);
        assert!(!methods_result.entries.is_empty());
        assert!(methods_result
            .entries
            .iter()
            .all(|entry| entry.info.kind == tower_lsp::lsp_types::SymbolKind::METHOD));
        assert!(methods_result
            .entries
            .iter()
            .all(|entry| entry.info.name != "m_Field"));

        let mut module_a_query = symbol_search_with(
            "OSD_ObjectiveDispatch.Check",
            None,
            None,
            Some("OneShotDevaliada"),
        );
        module_a_query.exact = true;
        let module_a_result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &module_a_query,
        );
        let module_a_tuples = symbol_entry_tuples(&module_a_result.entries);
        assert_eq!(module_a_tuples.len(), 2, "{:?}", module_a_tuples);
        assert!(module_a_tuples
            .iter()
            .all(|tuple| tuple.2 == "OneShotDevaliada"));

        let module_b_result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_with("OSD_ObjectiveDispatch.Check", None, None, Some("tR_Custom")),
        );
        assert_eq!(
            symbol_entry_tuples(&module_b_result.entries),
            vec![(
                "Check".to_string(),
                "OSD_ObjectiveDispatch".to_string(),
                "tR_Custom".to_string(),
                "project".to_string(),
                "origin".to_string(),
                "modded".to_string(),
            )]
        );

        let global_module_a = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_with("Check", None, None, Some("OneShotDevaliada")),
        );
        assert!(global_module_a
            .entries
            .iter()
            .all(|entry| entry.module == "OneShotDevaliada"));

        let missing_module = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_with(
                "Check",
                Some("OSD_ObjectiveDispatch"),
                None,
                Some("NoSuchModule"),
            ),
        );
        assert!(missing_module.entries.is_empty());
        assert!(missing_module
            .hint
            .as_deref()
            .is_some_and(|hint| hint.contains("NoSuchModule")));

        let expansion_zone = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("ExpansionZone.Check"),
        );
        assert_eq!(expansion_zone.entries.len(), 1);
        assert_eq!(expansion_zone.entries[0].origin, "dep");
        assert_eq!(expansion_zone.entries[0].module, "dep");

        let mut root_only = symbol_search_query("Check");
        root_only.scope = SymbolScopeFilter::Root;
        let root_result =
            workspace_symbol_search(&index, Some(&ws), PROFILE_BOTH, &root_only);
        assert!(!root_result.entries.is_empty());
        assert!(root_result
            .entries
            .iter()
            .all(|entry| entry.origin == "project"));

        let mut deps_only = symbol_search_query("Check");
        deps_only.scope = SymbolScopeFilter::Deps;
        let deps_result =
            workspace_symbol_search(&index, Some(&ws), PROFILE_BOTH, &deps_only);
        assert_eq!(deps_result.entries.len(), 1);
        assert_eq!(deps_result.entries[0].info.name, "Check");
        assert_eq!(
            deps_result.entries[0].info.container_name.as_deref(),
            Some("ExpansionZone")
        );
    }

    #[test]
    fn test_workspace_symbols_duplicate_class_candidates_and_container() {
        let mod_a = "/proj/src/mods/ModA/config.cpp";
        let mod_b = "/proj/src/mods/ModB/config.cpp";
        let ws = symbol_workspace(&[(mod_a, &[]), (mod_b, &[])], &[]);
        let mut index = SymbolIndex::default();
        index_symbol_module_file(
            &mut index,
            mod_a,
            "/proj/src/mods/ModA/4_World/DupA.c",
            "class BaseA\n{\n    void ParentMethod() {}\n}\nclass Dup extends BaseA\n{\n    void Method() {}\n}\n",
        );
        index_symbol_module_file(
            &mut index,
            mod_b,
            "/proj/src/mods/ModB/4_World/DupB.c",
            "class BaseB\n{\n    void OtherParent() {}\n}\nclass Dup extends BaseB\n{\n    void Method() {}\n    void Extra() {}\n}\n",
        );

        let method_result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("Dup.Method"),
        );
        let method_tuples = symbol_entry_tuples(&method_result.entries);
        assert_eq!(method_tuples.len(), 3, "{:?}", method_tuples);
        assert_eq!(method_tuples[0].0, "Method");
        assert_eq!(method_tuples[1].0, "Method");
        assert!(method_tuples[..2]
            .iter()
            .any(|tuple| tuple.2 == "ModA" && tuple.4 == "origin" && tuple.5 == "inherit"));
        assert!(method_tuples[..2]
            .iter()
            .any(|tuple| tuple.2 == "ModB" && tuple.4 == "origin" && tuple.5 == "inherit"));
        assert_eq!(
            method_tuples[2],
            (
                "ParentMethod".to_string(),
                "BaseA".to_string(),
                "ModA".to_string(),
                "project".to_string(),
                "parent".to_string(),
                "inherit".to_string(),
            )
        );

        let mut exact_method_query = symbol_search_query("Dup.Method");
        exact_method_query.exact = true;
        let exact_method = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &exact_method_query,
        );
        let exact_method_tuples = symbol_entry_tuples(&exact_method.entries);
        assert_eq!(exact_method_tuples.len(), 2, "{:?}", exact_method_tuples);
        assert!(exact_method_tuples
            .iter()
            .any(|tuple| tuple.0 == "Method"
                && tuple.2 == "ModA"
                && tuple.4 == "origin"
                && tuple.5 == "inherit"));
        assert!(exact_method_tuples
            .iter()
            .any(|tuple| tuple.0 == "Method"
                && tuple.2 == "ModB"
                && tuple.4 == "origin"
                && tuple.5 == "inherit"));

        let mut narrowed_query = symbol_search_with("Dup.Method", None, None, Some("ModA"));
        narrowed_query.exact = true;
        let narrowed = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &narrowed_query,
        );
        let narrowed_tuples = symbol_entry_tuples(&narrowed.entries);
        assert_eq!(narrowed_tuples.len(), 1, "{:?}", narrowed_tuples);
        assert_eq!(narrowed_tuples[0].0, "Method");
        assert_eq!(narrowed_tuples[0].2, "ModA");

        let parent_a = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_with("ParentMethod", Some("Dup"), None, None),
        );
        let parent_a_tuples = symbol_entry_tuples(&parent_a.entries);
        assert_eq!(parent_a_tuples.len(), 1, "{:?}", parent_a_tuples);
        assert_eq!(parent_a_tuples[0].1, "BaseA");
        assert_eq!(parent_a_tuples[0].2, "ModA");
        assert_eq!(parent_a_tuples[0].4, "parent");

        let parent_b = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_with("OtherParent", Some("Dup"), None, None),
        );
        let parent_b_tuples = symbol_entry_tuples(&parent_b.entries);
        assert_eq!(parent_b_tuples.len(), 1, "{:?}", parent_b_tuples);
        assert_eq!(parent_b_tuples[0].1, "BaseB");
        assert_eq!(parent_b_tuples[0].2, "ModB");

        let container = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_with("", None, Some("Dup"), None),
        );
        let container_tuples = symbol_entry_tuples(&container.entries);
        assert_eq!(container_tuples.len(), 3, "{:?}", container_tuples);
        assert!(container_tuples.iter().all(|tuple| tuple.1 == "Dup"));
        assert!(container_tuples
            .iter()
            .any(|tuple| tuple.0 == "Extra" && tuple.2 == "ModB"));
        assert!(container_tuples
            .iter()
            .all(|tuple| tuple.0 != "ParentMethod" && tuple.0 != "OtherParent"));
    }

    #[test]
    fn test_parse_workspace_symbol_query_validation() {
        let defaults = parse_workspace_symbol_query(None).unwrap();
        assert_eq!(defaults.query, "");
        assert_eq!(defaults.scope, SymbolScopeFilter::All);
        assert!(defaults.class.is_none());
        assert!(defaults.container.is_none());
        assert!(defaults.module.is_none());
        assert!(!defaults.exact);
        assert!(defaults.kind.is_none());
        assert_eq!(defaults.limit, WORKSPACE_SYMBOL_LIMIT);

        let value = serde_json::json!({
            "query": " Check ",
            "scope": "ROOT",
            "class": " OSD_ObjectiveDispatch ",
            "exact": true,
            "kind": "Method",
            "module": " OneShotDevaliada ",
            "limit": 5,
        });
        let parsed = parse_workspace_symbol_query(Some(&value)).unwrap();
        assert_eq!(parsed.query, "Check");
        assert_eq!(parsed.scope, SymbolScopeFilter::Root);
        assert_eq!(parsed.class.as_deref(), Some("OSD_ObjectiveDispatch"));
        assert_eq!(parsed.module.as_deref(), Some("OneShotDevaliada"));
        assert!(parsed.exact);
        assert_eq!(parsed.kind, Some(SymbolKind::Method));
        assert_eq!(parsed.limit, 5);

        let matching_class_query = serde_json::json!({
            "query": "osd_objectivedispatch.check",
            "class": "OSD_ObjectiveDispatch",
        });
        assert!(parse_workspace_symbol_query(Some(&matching_class_query)).is_ok());

        let zero_limit = serde_json::json!({"limit": 0});
        assert_eq!(
            parse_workspace_symbol_query(Some(&zero_limit))
                .unwrap()
                .limit,
            WORKSPACE_SYMBOL_LIMIT
        );
        let max_limit = serde_json::json!({"limit": 1000});
        assert_eq!(
            parse_workspace_symbol_query(Some(&max_limit))
                .unwrap()
                .limit,
            1000
        );

        let invalid_cases = vec![
            serde_json::json!({"class": "A", "container": "B"}),
            serde_json::json!({"class": "A", "query": "B.M"}),
            serde_json::json!({"scope": "unknown"}),
            serde_json::json!({"scope": ""}),
            serde_json::json!({"kind": "parameter"}),
            serde_json::json!({"kind": "constructor"}),
            serde_json::json!({"limit": 1001}),
            serde_json::json!({"limit": -1}),
            serde_json::json!({"limit": 1.5}),
            serde_json::json!({"limit": "5"}),
            serde_json::json!({"class": ""}),
            serde_json::json!({"container": "  "}),
            serde_json::json!({"module": ""}),
            serde_json::json!({"query": 123}),
            serde_json::json!({"exact": "yes"}),
            serde_json::json!("not-an-object"),
        ];
        for value in invalid_cases {
            assert!(
                parse_workspace_symbol_query(Some(&value)).is_err(),
                "expected error for {value}"
            );
        }

        let kinds = [
            ("class", SymbolKind::Class),
            ("enum", SymbolKind::Enum),
            ("function", SymbolKind::Function),
            ("method", SymbolKind::Method),
            ("field", SymbolKind::Field),
            ("variable", SymbolKind::Variable),
            ("enumvariant", SymbolKind::EnumVariant),
        ];
        for (raw, expected) in kinds {
            let value = serde_json::json!({"kind": raw});
            assert_eq!(
                parse_workspace_symbol_query(Some(&value)).unwrap().kind,
                Some(expected)
            );
        }
    }

    #[test]
    fn test_workspace_symbols_profile_visibility() {
        let mod_a = "/proj/src/mods/ModA/config.cpp";
        let ws = symbol_workspace(&[(mod_a, &[])], &[]);
        let uri = dup_uri("/proj/src/mods/ModA/4_World/Profile.c");
        let code = "class ProfileClass\n{\n    void Common() {}\n#ifdef SERVER\n    void ServerOnly() {}\n#endif\n#ifndef SERVER\n    void ClientOnly() {}\n#endif\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        let profiles = vec![(empty, PROFILE_CLIENT), (server, PROFILE_SERVER)];
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(&uri, code, &profiles, true, Some(mod_a.to_string()));
        index.resolve_identities();

        let client_server_only = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_CLIENT,
            &symbol_search_query("ServerOnly"),
        );
        assert!(client_server_only.entries.is_empty());
        let server_server_only = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_SERVER,
            &symbol_search_query("ServerOnly"),
        );
        assert_eq!(server_server_only.entries.len(), 1);
        assert_eq!(server_server_only.entries[0].info.name, "ServerOnly");

        let client_only = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_CLIENT,
            &symbol_search_query("ClientOnly"),
        );
        assert_eq!(client_only.entries.len(), 1);
        let server_client_only = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_SERVER,
            &symbol_search_query("ClientOnly"),
        );
        assert!(server_client_only.entries.is_empty());

        let client_hierarchy = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_CLIENT,
            &symbol_search_query("ProfileClass.ServerOnly"),
        );
        assert!(client_hierarchy.entries.is_empty());
        assert!(client_hierarchy.hint.is_some());
        let server_hierarchy = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_SERVER,
            &symbol_search_query("ProfileClass.ServerOnly"),
        );
        assert_eq!(server_hierarchy.entries.len(), 1);
        assert_eq!(server_hierarchy.entries[0].info.name, "ServerOnly");
        assert_eq!(server_hierarchy.entries[0].relation, Some("origin"));
        assert_eq!(server_hierarchy.entries[0].declaration, Some("inherit"));
    }

    #[test]
    fn test_workspace_symbols_json_shapes() {
        let (ws, index) = symbol_class_fixture();

        let standard = workspace_symbols(&index, "Check");
        assert!(!standard.is_empty());
        let standard_json = serde_json::to_value(&standard[0]).unwrap();
        let standard_object = standard_json.as_object().unwrap();
        for field in ["origin", "module", "relation", "declaration", "hint"] {
            assert!(
                !standard_object.contains_key(field),
                "unexpected {field} in standard symbol"
            );
        }
        assert!(standard_object.contains_key("name"));
        assert!(standard_object.contains_key("kind"));
        assert!(standard_object.contains_key("location"));

        let global_result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("Check"),
        );
        let global_json = workspace_symbol_response_json(global_result);
        let first = &global_json["symbols"][0];
        assert_eq!(first["name"], "Check");
        assert!(first["kind"].is_number());
        assert!(first["origin"].is_string());
        assert!(first["module"].is_string());
        assert!(first["relation"].is_null());
        assert!(first["declaration"].is_null());
        assert!(first["location"]["uri"].is_string());
        assert!(first["location"]["range"]["start"]["line"].is_number());
        assert!(global_json["hint"].is_null());

        let hierarchy_result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("PlayerBase.Cast"),
        );
        let hierarchy_json = workspace_symbol_response_json(hierarchy_result);
        let cast = &hierarchy_json["symbols"][0];
        assert_eq!(cast["name"], "Cast");
        assert_eq!(cast["containerName"], "Class");
        assert_eq!(cast["origin"], "dep");
        assert_eq!(cast["module"], "dep");
        assert_eq!(cast["relation"], "parent");
        assert_eq!(cast["declaration"], "inherit");

        let empty_result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("Class.Check"),
        );
        let empty_json = workspace_symbol_response_json(empty_result);
        assert!(empty_json["symbols"].as_array().unwrap().is_empty());
        assert!(empty_json["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("не объявлен в Class")));
    }

    #[test]
    fn test_duplicate_plain_class_one_way_dependency_flags_both_and_excludes_unrelated() {
        let ws = dup_workspace(
            &[
                (
                    "/proj/modA/config.cpp",
                    &["/proj/modB/config.cpp"],
                    &["/proj/modA/4_World"],
                ),
                ("/proj/modB/config.cpp", &[], &["/proj/modB/4_World"]),
                ("/proj/modC/config.cpp", &[], &["/proj/modC/4_World"]),
            ],
            &[],
        );
        let uri_a = dup_uri("/proj/modA/4_World/A.c");
        let uri_b = dup_uri("/proj/modB/4_World/B.c");
        let uri_c = dup_uri("/proj/modC/4_World/C.c");
        let code = "class Dup {}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            &uri_a,
            code,
            &empty,
            true,
            Some("/proj/modA/config.cpp".to_string()),
        );
        index.index_text_with_options(
            &uri_b,
            code,
            &empty,
            true,
            Some("/proj/modB/config.cpp".to_string()),
        );
        index.index_text_with_options(
            &uri_c,
            code,
            &empty,
            true,
            Some("/proj/modC/config.cpp".to_string()),
        );
        let program = dup_parse(code, &empty);
        let diags_a = duplicate_class_diagnostics(
            &program,
            &uri_a,
            &ws,
            &index,
            PROFILE_BOTH,
            false,
        );
        assert_eq!(diags_a.len(), 1, "{:?}", diags_a);
        assert!(diags_a[0].message.contains("/proj/modB/4_World/B.c:1"));
        let diags_b = duplicate_class_diagnostics(
            &program,
            &uri_b,
            &ws,
            &index,
            PROFILE_BOTH,
            false,
        );
        assert_eq!(diags_b.len(), 1, "{:?}", diags_b);
        assert!(diags_b[0].message.contains("/proj/modA/4_World/A.c:1"));
        let diags_c = duplicate_class_diagnostics(
            &program,
            &uri_c,
            &ws,
            &index,
            PROFILE_BOTH,
            false,
        );
        assert!(diags_c.is_empty(), "{:?}", diags_c);
    }

    #[test]
    fn test_duplicate_class_same_uri_percent_encoded_is_not_self_duplicate() {
        let ws = dup_workspace(
            &[(
                "/proj/My Mod/config.cpp",
                &[],
                &["/proj/My Mod/4_World"],
            )],
            &[],
        );
        let doc_uri = dup_uri("/proj/My Mod/4_World/A.b.c");
        let index_uri = "file:///proj/My%20Mod/4_World/A%2eb.c".to_string();
        let code = "class X {}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            &index_uri,
            code,
            &empty,
            true,
            Some("/proj/My Mod/config.cpp".to_string()),
        );
        let program = dup_parse(code, &empty);
        let diags = duplicate_class_diagnostics(
            &program,
            &doc_uri,
            &ws,
            &index,
            PROFILE_BOTH,
            false,
        );
        assert!(diags.is_empty(), "{:?}", diags);
    }

    #[test]
    fn test_references_and_rename_follow_scoped_profile_parents() {
        let mod_cfg = "/proj/mod/config.cpp";
        let ws = dup_workspace(&[(mod_cfg, &[], &["/proj/mod/4_World"])], &[]);
        let uri = dup_uri("/proj/mod/4_World/Man.c");
        let code = "#ifdef SERVER\nclass ServerBase\n{\n    void Foo() {}\n}\nclass Man extends ServerBase {}\n#else\nclass ClientBase\n{\n    void Foo() {}\n}\nclass Man extends ClientBase {}\n#endif\nclass Use\n{\n    void Run(Man m)\n    {\n        m.Foo();\n    }\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        let profiles = vec![
            (empty.clone(), PROFILE_CLIENT),
            (server.clone(), PROFILE_SERVER),
        ];
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(
            &uri,
            code,
            &profiles,
            true,
            Some(mod_cfg.to_string()),
        );
        index.resolve_identities();
        let foo_positions: Vec<Position> = code
            .lines()
            .enumerate()
            .filter_map(|(line, text)| {
                text.find("void Foo()").map(|idx| {
                    Position::new(line as u32, (idx + "void ".len()) as u32)
                })
            })
            .collect();
        assert_eq!(foo_positions.len(), 2);
        let use_line = code
            .lines()
            .position(|line| line.contains("m.Foo();"))
            .unwrap() as u32;
        let server_doc = parse_doc_with_defines(code, &server);
        let client_doc = parse_doc_with_defines(code, &empty);

        let server_locs = reference_locations_for_doc(
            &server_doc,
            &index,
            Some(&ws),
            &uri,
            foo_positions[0],
            false,
            PROFILE_SERVER,
        )
        .expect("server references");
        assert_eq!(server_locs.len(), 1, "{:?}", server_locs);
        assert_eq!(server_locs[0].range.start.line, use_line);
        let server_in_client = reference_locations_for_doc(
            &server_doc,
            &index,
            Some(&ws),
            &uri,
            foo_positions[0],
            false,
            PROFILE_CLIENT,
        )
        .unwrap_or_default();
        assert!(
            server_in_client
                .iter()
                .all(|loc| loc.range.start.line != use_line),
            "{:?}",
            server_in_client
        );

        let client_locs = reference_locations_for_doc(
            &client_doc,
            &index,
            Some(&ws),
            &uri,
            foo_positions[1],
            false,
            PROFILE_CLIENT,
        )
        .expect("client references");
        assert_eq!(client_locs.len(), 1, "{:?}", client_locs);
        assert_eq!(client_locs[0].range.start.line, use_line);
        let client_in_server = reference_locations_for_doc(
            &client_doc,
            &index,
            Some(&ws),
            &uri,
            foo_positions[1],
            false,
            PROFILE_SERVER,
        )
        .unwrap_or_default();
        assert!(
            client_in_server
                .iter()
                .all(|loc| loc.range.start.line != use_line),
            "{:?}",
            client_in_server
        );

        let documents: Arc<DashMap<String, DocumentData>> = Arc::new(DashMap::new());
        documents.insert(
            uri.clone(),
            DocumentData {
                text: code.to_string(),
                program: None,
                symbol_table: None,
                diagnostics: Vec::new(),
                generation: 0,
                widget_refs: Vec::new(),
                alternate: None,
            },
        );
        let workspace = Arc::new(RwLock::new(Some(ws)));
        let server_edit = build_rename_edit(
            &server_doc,
            &index,
            &uri,
            foo_positions[0],
            "RenamedFoo",
            &documents,
            &workspace,
            PROFILE_SERVER,
        )
        .expect("server rename")
        .expect("edits");
        let server_edits = server_edit.changes.unwrap().into_values().next().unwrap();
        let server_lines: HashSet<u32> = server_edits
            .iter()
            .map(|edit| edit.range.start.line)
            .collect();
        assert!(server_lines.contains(&foo_positions[0].line), "{:?}", server_edits);
        assert!(server_lines.contains(&use_line), "{:?}", server_edits);
        assert!(
            !server_lines.contains(&foo_positions[1].line),
            "{:?}",
            server_edits
        );
        let client_edit = build_rename_edit(
            &client_doc,
            &index,
            &uri,
            foo_positions[1],
            "RenamedFoo",
            &documents,
            &workspace,
            PROFILE_CLIENT,
        )
        .expect("client rename")
        .expect("edits");
        let client_edits = client_edit.changes.unwrap().into_values().next().unwrap();
        let client_lines: HashSet<u32> = client_edits
            .iter()
            .map(|edit| edit.range.start.line)
            .collect();
        assert!(client_lines.contains(&foo_positions[1].line), "{:?}", client_edits);
        assert!(client_lines.contains(&use_line), "{:?}", client_edits);
        assert!(
            !client_lines.contains(&foo_positions[0].line),
            "{:?}",
            client_edits
        );
    }

    #[test]
    fn test_references_and_rename_follow_scoped_duplicate_class_parents() {
        let mod_a = "/proj/modA/config.cpp";
        let mod_b = "/proj/modB/config.cpp";
        let ws = dup_workspace(
            &[
                (mod_a, &[], &["/proj/modA/4_World"]),
                (mod_b, &[], &["/proj/modB/4_World"]),
            ],
            &[],
        );
        let uri_a = dup_uri("/proj/modA/4_World/Use.c");
        let uri_b = dup_uri("/proj/modB/4_World/Use.c");
        let code_a = "class BaseA\n{\n    void Foo() {}\n}\nclass Dup extends BaseA {}\nclass UseA\n{\n    void Run(Dup d)\n    {\n        d.Foo();\n    }\n}\n";
        let code_b = "class BaseB\n{\n    void Foo() {}\n}\nclass Dup extends BaseB {}\nclass UseB\n{\n    void Run(Dup d)\n    {\n        d.Foo();\n    }\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(&uri_a, code_a, &empty, true, Some(mod_a.to_string()));
        index.index_text_with_options(&uri_b, code_b, &empty, true, Some(mod_b.to_string()));
        index.resolve_identities();
        let doc_a = parse_doc_with_defines(code_a, &empty);
        let doc_b = parse_doc_with_defines(code_b, &empty);
        let foo_a_pos = position_of(code_a, "Foo()");
        let foo_b_pos = position_of(code_b, "Foo()");
        let use_line_a = code_a
            .lines()
            .position(|line| line.contains("d.Foo();"))
            .unwrap() as u32;
        let use_line_b = code_b
            .lines()
            .position(|line| line.contains("d.Foo();"))
            .unwrap() as u32;

        let locs_a = reference_locations_for_doc(
            &doc_a,
            &index,
            Some(&ws),
            &uri_a,
            foo_a_pos,
            false,
            PROFILE_BOTH,
        )
        .expect("references modA");
        assert!(!locs_a.is_empty(), "{:?}", locs_a);
        assert!(locs_a.iter().all(|loc| loc.uri.as_str() == uri_a), "{:?}", locs_a);
        assert!(locs_a.iter().any(|loc| loc.range.start.line == use_line_a), "{:?}", locs_a);
        let locs_b = reference_locations_for_doc(
            &doc_b,
            &index,
            Some(&ws),
            &uri_b,
            foo_b_pos,
            false,
            PROFILE_BOTH,
        )
        .expect("references modB");
        assert!(!locs_b.is_empty(), "{:?}", locs_b);
        assert!(locs_b.iter().all(|loc| loc.uri.as_str() == uri_b), "{:?}", locs_b);
        assert!(locs_b.iter().any(|loc| loc.range.start.line == use_line_b), "{:?}", locs_b);

        let documents: Arc<DashMap<String, DocumentData>> = Arc::new(DashMap::new());
        for (uri, code) in [(&uri_a, code_a), (&uri_b, code_b)] {
            documents.insert(
                uri.to_string(),
                DocumentData {
                    text: code.to_string(),
                    program: None,
                    symbol_table: None,
                    diagnostics: Vec::new(),
                    generation: 0,
                    widget_refs: Vec::new(),
                    alternate: None,
                },
            );
        }
        let workspace = Arc::new(RwLock::new(Some(ws)));
        let edit_a = build_rename_edit(
            &doc_a,
            &index,
            &uri_a,
            foo_a_pos,
            "RenamedFoo",
            &documents,
            &workspace,
            PROFILE_BOTH,
        )
        .expect("rename modA")
        .expect("edits");
        let changes_a = edit_a.changes.unwrap();
        let changed_a: HashSet<String> = changes_a.keys().map(|url| url.to_string()).collect();
        assert!(changed_a.contains(&uri_a), "{:?}", changed_a);
        assert!(!changed_a.contains(&uri_b), "modB edited from modA rename: {:?}", changed_a);
        let edits_a = changes_a.get(&Url::parse(&uri_a).unwrap()).unwrap();
        let lines_a: HashSet<u32> = edits_a.iter().map(|edit| edit.range.start.line).collect();
        assert!(lines_a.contains(&foo_a_pos.line), "{:?}", edits_a);
        assert!(lines_a.contains(&use_line_a), "{:?}", edits_a);

        let edit_b = build_rename_edit(
            &doc_b,
            &index,
            &uri_b,
            foo_b_pos,
            "RenamedFoo",
            &documents,
            &workspace,
            PROFILE_BOTH,
        )
        .expect("rename modB")
        .expect("edits");
        let changes_b = edit_b.changes.unwrap();
        let changed_b: HashSet<String> = changes_b.keys().map(|url| url.to_string()).collect();
        assert!(changed_b.contains(&uri_b), "{:?}", changed_b);
        assert!(!changed_b.contains(&uri_a), "modA edited from modB rename: {:?}", changed_b);
        let edits_b = changes_b.get(&Url::parse(&uri_b).unwrap()).unwrap();
        let lines_b: HashSet<u32> = edits_b.iter().map(|edit| edit.range.start.line).collect();
        assert!(lines_b.contains(&foo_b_pos.line), "{:?}", edits_b);
        assert!(lines_b.contains(&use_line_b), "{:?}", edits_b);
    }

    #[test]
    fn test_workspace_symbol_hierarchy_classification_uses_member_span() {
        let mod_cfg = "/proj/mod/config.cpp";
        let ws = dup_workspace(&[(mod_cfg, &[], &["/proj/mod/4_World"])], &[]);
        let uri = dup_uri("/proj/mod/4_World/X.c");
        let code = "class X\n{\n    void a() {}\n}\nmodded class X\n{\n    override void b() {}\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(&uri, code, &empty, true, Some(mod_cfg.to_string()));
        let a = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("X.a"),
        );
        assert_eq!(a.entries.len(), 1, "{:?}", a.entries);
        assert_eq!(a.entries[0].declaration, Some("inherit"));
        let b = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("X.b"),
        );
        assert_eq!(b.entries.len(), 1, "{:?}", b.entries);
        assert_eq!(b.entries[0].declaration, Some("modded"));
    }

    #[test]
    fn test_workspace_symbol_search_dotted_enum_variant_falls_back_to_global() {
        let mod_cfg = "/proj/mod/config.cpp";
        let ws = dup_workspace(&[(mod_cfg, &[], &["/proj/mod/4_World"])], &[]);
        let uri = dup_uri("/proj/mod/4_World/Enums.c");
        let code = "enum ObjIntersect\n{\n    View,\n    Fire,\n}\nclass Class\n{\n    void Other() {}\n}\n";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(&uri, code, &empty, true, Some(mod_cfg.to_string()));
        let standard = workspace_symbols(&index, "ObjIntersect.View");
        assert_eq!(standard.len(), 1, "{:?}", standard);
        assert_eq!(standard[0].name, "ObjIntersect.View");
        let custom = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("ObjIntersect.View"),
        );
        assert_eq!(custom.entries.len(), 1, "{:?}", custom.entries);
        assert_eq!(custom.entries[0].info.name, "ObjIntersect.View");
        assert_eq!(
            custom.entries[0].info.container_name.as_deref(),
            Some("ObjIntersect")
        );
        assert!(custom.hint.is_none(), "{:?}", custom.hint);
        let mut exact = symbol_search_query("ObjIntersect.View");
        exact.exact = true;
        let exact_result =
            workspace_symbol_search(&index, Some(&ws), PROFILE_BOTH, &exact);
        assert_eq!(exact_result.entries.len(), 1, "{:?}", exact_result.entries);
        assert!(exact_result.hint.is_none(), "{:?}", exact_result.hint);

        let class_check = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &symbol_search_query("Class.Check"),
        );
        assert!(class_check.entries.is_empty());
        assert!(class_check.hint.is_some());

        let explicit = symbol_search_with(
            "ObjIntersect.View",
            Some("ObjIntersect"),
            None,
            None,
        );
        let explicit_result =
            workspace_symbol_search(&index, Some(&ws), PROFILE_BOTH, &explicit);
        assert!(explicit_result.entries.is_empty());
        assert!(explicit_result.hint.is_some());

        let mut exact_empty_class = symbol_search_with("", Some("Class"), None, None);
        exact_empty_class.exact = true;
        let exact_empty_result = workspace_symbol_search(
            &index,
            Some(&ws),
            PROFILE_BOTH,
            &exact_empty_class,
        );
        assert!(exact_empty_result.entries.is_empty());
        assert!(exact_empty_result.hint.is_none());
    }

    #[test]
    fn test_env_cache_layers_base_once_per_profile_and_clears_both() {
        let ws = dup_workspace(
            &[
                ("/proj/modA/config.cpp", &[], &["/proj/modA/4_World"]),
                ("/proj/modB/config.cpp", &[], &["/proj/modB/4_World"]),
            ],
            &["/dep"],
        );
        let mut index = SymbolIndex::default();
        index.set_dependency_roots_for_test(vec![PathBuf::from("/dep")]);
        let _dep_uri = index_symbol_module_file(
            &mut index,
            "/dep/scripts/config.cpp",
            "/dep/scripts/Dep.c",
            "class DepOnly { int depField; }\n",
        );
        let uri_a = index_symbol_module_file(
            &mut index,
            "/proj/modA/config.cpp",
            "/proj/modA/4_World/A.c",
            "class AClass { int aField; }\n",
        );
        let uri_b = index_symbol_module_file(
            &mut index,
            "/proj/modB/config.cpp",
            "/proj/modB/4_World/B.c",
            "class BClass { int bField; }\n",
        );
        let workspace = Arc::new(RwLock::new(Some(ws)));
        let symbol_index = Arc::new(RwLock::new(Some(index)));
        let env_cache = Arc::new(Mutex::new(EnvCacheState::default()));
        let index_generation = Arc::new(AtomicU64::new(0));

        let (env_a, hit, _) = cached_global_environment(
            &uri_a,
            &workspace,
            &symbol_index,
            &env_cache,
            &index_generation,
            PROFILE_SERVER,
        );
        let env_a = env_a.expect("env for modA");
        assert!(!hit);
        assert!(env_a.contains_global("DepOnly"));
        assert!(env_a.contains_type("DepOnly"));
        assert!(env_a.contains_global("AClass"));
        assert!(!env_a.contains_global("BClass"));
        assert!(env_a.has_member("DepOnly", "depField"));
        {
            let state = env_cache.lock().unwrap();
            assert_eq!(state.base_builds, 1, "base built once");
            assert_eq!(state.builds, 1, "one overlay");
            assert_eq!(state.base_entries.len(), 1);
        }

        let (env_a2, hit, _) = cached_global_environment(
            &uri_a,
            &workspace,
            &symbol_index,
            &env_cache,
            &index_generation,
            PROFILE_SERVER,
        );
        assert!(hit);
        assert!(env_a2.is_some());
        {
            let state = env_cache.lock().unwrap();
            assert_eq!(state.base_builds, 1);
            assert_eq!(state.builds, 1);
            assert_eq!(state.hits, 1);
        }

        let (env_b, hit, _) = cached_global_environment(
            &uri_b,
            &workspace,
            &symbol_index,
            &env_cache,
            &index_generation,
            PROFILE_SERVER,
        );
        let env_b = env_b.expect("env for modB");
        assert!(!hit);
        assert!(env_b.contains_global("BClass"));
        assert!(!env_b.contains_global("AClass"));
        assert!(env_b.contains_global("DepOnly"));
        {
            let state = env_cache.lock().unwrap();
            assert_eq!(state.base_builds, 1, "switching module reuses base");
            assert_eq!(state.builds, 2, "one overlay per module");
        }

        let (env_a3, hit, _) = cached_global_environment(
            &uri_a,
            &workspace,
            &symbol_index,
            &env_cache,
            &index_generation,
            PROFILE_SERVER,
        );
        assert!(hit, "overlay for modA stays cached");
        assert!(env_a3.is_some());

        let (client_env, hit, _) = cached_global_environment(
            &uri_a,
            &workspace,
            &symbol_index,
            &env_cache,
            &index_generation,
            PROFILE_CLIENT,
        );
        let client_env = client_env.expect("client env");
        assert!(!hit);
        assert!(client_env.contains_global("AClass"));
        {
            let state = env_cache.lock().unwrap();
            assert_eq!(state.base_builds, 2, "base is per profile");
            assert_eq!(state.builds, 3);
            assert_eq!(state.base_entries.len(), 2);
        }

        let cleared = clear_env_cache(&env_cache, "test_clear");
        assert_eq!(cleared, 3 + 2, "overlays + bases cleared");
        {
            let state = env_cache.lock().unwrap();
            assert!(state.entries.is_empty());
            assert!(state.base_entries.is_empty());
        }

        let (_, hit, _) = cached_global_environment(
            &uri_a,
            &workspace,
            &symbol_index,
            &env_cache,
            &index_generation,
            PROFILE_SERVER,
        );
        assert!(!hit);
        {
            let state = env_cache.lock().unwrap();
            assert_eq!(state.base_builds, 3, "base rebuilt after clear");
        }
    }
}
