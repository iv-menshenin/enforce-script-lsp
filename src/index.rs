use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::cache;
use crate::perf_log::{event, ms};
use crate::lexer::Lexer;
use crate::parser::{
    format_parameters, literal_value, type_ref_base_name, type_ref_display, Declaration, Expression,
    Parser, Program, Span, Statement, TypeRef,
};
use crate::semantic::{GlobalEnvironment, Symbol, SymbolKind};
use crate::workspace::{ModuleScope, Workspace};

/// Visibility profile bitmasks: declarations parsed with the client define set
/// are visible only in the client profile, server-branch declarations only in
/// the server profile, and declarations valid in both (files without profile
/// directives, shared code) are `PROFILE_BOTH`.
pub const PROFILE_CLIENT: u8 = 1;
pub const PROFILE_SERVER: u8 = 2;
pub const PROFILE_BOTH: u8 = PROFILE_CLIENT | PROFILE_SERVER;

/// A symbol occurrence together with its defining file.
#[derive(Debug, Clone)]
pub struct IndexedSymbol {
    pub uri: String,
    pub symbol: Symbol,
    pub profiles: u8,
}

impl IndexedSymbol {
    #[allow(dead_code)] // used by profile-filtered navigation (next step)
    pub fn visible_in_profile(&self, profile: u8) -> bool {
        profile_matches(self.profiles, profile)
    }
}

/// Whether a declaration/usage with visibility `mask` is visible in the
/// requested `profile` (`PROFILE_BOTH` matches any visible declaration).
pub fn profile_matches(mask: u8, profile: u8) -> bool {
    (mask & profile) != 0
}

/// Position of a found class member relative to the queried class: declared
/// in the class itself (`Origin`) or inherited from an ancestor (`Parent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // used by workspace symbols hierarchy lookup (next step)
pub enum MemberRelation {
    Origin,
    Parent,
}

/// Whether a member declaration comes from a plain (`class A`) or `modded`
/// (`modded class A`) class declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // used by workspace symbols hierarchy lookup (next step)
pub enum DeclarationKind {
    Inherit,
    Modded,
}

/// One member declaration found while walking a class and its ancestors.
#[derive(Debug, Clone)]
#[allow(dead_code)] // used by workspace symbols hierarchy lookup (next step)
pub struct ClassMemberHit {
    /// Declaration occurrence (cloned, including its profile mask).
    pub occ: IndexedSymbol,
    /// Class in which the member is declared (the queried class or an ancestor).
    pub class_name: String,
    pub relation: MemberRelation,
    pub declaration: DeclarationKind,
    /// `0` for the queried class itself, `1` for its nearest parent, ...
    pub depth: usize,
}

/// Role of an identifier occurrence within the AST.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageRole {
    /// A bare identifier in an expression (e.g. `foo` in `foo + 1`, `GetGame()`).
    Bare,
    /// The object of a member access (e.g. `obj` in `obj.member`).
    MemberObject,
    /// The member of a member access (e.g. `member` in `obj.member`).
    MemberMember,
    /// An identifier in a type position (parameter/field/return/base type, enum-extends).
    Type,
}

/// A single identifier usage: where it appears and its resolution context.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)] // Populated now; read by scope-aware find-references (next step).
pub struct IndexedUsage {
    /// The identifier text — keyed under this name in `SymbolIndex::by_usage`.
    pub name: String,
    pub uri: String,
    pub span: Span,
    pub role: UsageRole,
    /// Enclosing class name (None at module level).
    pub enclosing_class: Option<String>,
    /// Start line of the enclosing method/function (None at module level) —
    /// used later to disambiguate same-named locals across methods.
    pub enclosing_method_line: Option<usize>,
    /// The object identifier of a `MemberMember` usage (`obj` in `obj.member`),
    /// so the member's declaring class can be resolved from the object's type.
    /// `None` for other roles and when the object is not a plain identifier.
    pub object_name: Option<String>,
    /// Visibility profile bitmask of the AST branch that produced this usage.
    pub profiles: u8,
}

impl IndexedUsage {
    #[allow(dead_code)] // used by profile-filtered navigation (next step)
    pub fn visible_in_profile(&self, profile: u8) -> bool {
        profile_matches(self.profiles, profile)
    }
}

/// A call edge target/caller grouped for LSP call hierarchy: its canonical
/// identity, the declaration symbol and the usage spans inside the other
/// function (caller for incoming, callee calls for outgoing).
#[derive(Debug, Clone)]
pub struct CallTarget {
    pub identity: String,
    pub declaration: IndexedSymbol,
    pub spans: Vec<Span>,
}

/// Finalize call hierarchy targets deterministically: sort/dedup spans and
/// sort targets by declaration location and identity.
fn finish_call_targets(mut targets: Vec<CallTarget>) -> Vec<CallTarget> {
    for target in &mut targets {
        target.spans.sort_by(|a, b| {
            (a.start.line, a.start.column, a.start.offset).cmp(&(
                b.start.line,
                b.start.column,
                b.start.offset,
            ))
        });
        target.spans.dedup_by(|a, b| {
            a.start.offset == b.start.offset && a.end.offset == b.end.offset
        });
    }
    targets.sort_by(|a, b| {
        (
            a.declaration.uri.as_str(),
            a.declaration.symbol.span.start.line,
            a.declaration.symbol.span.start.column,
            a.identity.as_str(),
        )
            .cmp(&(
                b.declaration.uri.as_str(),
                b.declaration.symbol.span.start.line,
                b.declaration.symbol.span.start.column,
                b.identity.as_str(),
            ))
    });
    targets
}

/// Canonical identity of a callable declaration (`Method`/`Function`).
pub(crate) fn identity_for_callable(symbol: &Symbol) -> Option<String> {
    match symbol.kind {
        SymbolKind::Method => symbol
            .parent
            .as_ref()
            .map(|class| format!("m:{}:{}", class, symbol.name)),
        SymbolKind::Function => Some(format!("g:{}", symbol.name)),
        _ => None,
    }
}

/// Cross-file symbol index: name → occurrences across the whole project.
#[derive(Debug, Default)]
pub struct SymbolIndex {
    pub by_name: HashMap<String, Vec<IndexedSymbol>>,
    /// class name → parent class name (from `class X : Parent`). Union across
    /// profiles; use `class_parent_in_profile` for profile-aware resolution.
    pub class_parents: HashMap<String, Option<String>>,
    /// Per-profile effective class parent maps: index 0 = client, 1 = server.
    /// Populated/recomputed from `class_ops_by_name` respecting profile masks.
    class_parents_by_profile: [HashMap<String, Option<String>>; 2],
    /// class name → generic template parameter names (e.g. `["T"]`), from
    /// `class Foo<Class T>`.
    pub class_template_params: HashMap<String, Vec<String>>,
    /// typedef alias name → underlying type (`typedef array<string> TStringArray`).
    pub type_aliases: HashMap<String, TypeRef>,
    /// Identifier usages (references), keyed by name — collected from the AST.
    /// Populated during `index_file` alongside `by_name`.
    #[allow(dead_code)] // Read by scope-aware find-references (next step).
    pub by_usage: HashMap<String, Vec<IndexedUsage>>,
    /// Canonical scope-aware identity → occurrences `(uri, span)`. Identity is
    /// `g:<name>` (global), `m:<class>:<name>` (member) or
    /// `l:<uri>:<method_line>:<name>` (local). Populated during `index_file`.
    pub by_identity: HashMap<String, Vec<(String, Span)>>,
    /// Per-file local variable/parameter types (uri → name → base type name),
    /// used to resolve a `MemberMember` object's type during the second pass.
    by_local_types: HashMap<String, HashMap<String, String>>,
    /// `(uri, enclosing_method_line)` → identifier names used in that method.
    /// Lightweight in-memory index for call-hierarchy outgoing requests (avoids
    /// scanning the whole `by_usage` map per request); rebuilt by
    /// `apply_file_data` and cleared by `remove_file`.
    usage_names_by_method: HashMap<(String, usize), HashSet<String>>,
    /// Indexed file URI → owning module key (`config.cpp` path). Used to
    /// prefer same-module declarations when classes are duplicated across mods.
    module_by_uri: HashMap<String, String>,
    /// Dependency-root directories (vanilla/Expansion/...): files under these
    /// roots are visible to every scope with `all_dependency_roots`.
    dependency_roots: Vec<PathBuf>,
    /// Per-file hash of declarations relevant to `GlobalEnvironment` (types,
    /// members, parameters, class parents, module key — not body/spans except
    /// class declaration positions). Used to keep the env cache valid across
    /// body-only edits/reindex.
    file_env_signatures: HashMap<String, u64>,
    /// Exact name-token spans of declarations: `(uri, symbol name, full span
    /// start offset, full span end offset)` → name span. Used by rename (and
    /// later precise navigation); intentionally not part of `Symbol` so the
    /// existing full declaration span for hover/outline stays unchanged.
    symbol_name_spans: HashMap<(String, String, usize, usize), Span>,
    /// Local-variable/parameter declaration name spans keyed by identity
    /// `l:<uri>:<method_line>:<name>`.
    local_def_spans: HashMap<String, Vec<(String, Span)>>,
    /// Names of local variables/parameters visible in `(uri, method_line)`.
    local_scope_names: HashMap<(String, usize), HashSet<String>>,
    /// class name → declaration metadata (declaring file URI, parent class,
    /// profile mask) per class declaration. Keeps the extends relation of
    /// conflicting duplicate class declarations resolvable per module and
    /// profile (class_parents stores only one value per name).
    class_decl_parents: HashMap<String, Vec<ClassDeclParent>>,
    /// module config path → module config paths of its `requiredAddons[]`
    /// (from Workspace; used to pick dependency-module duplicates).
    module_dependencies: HashMap<String, HashSet<String>>,
    /// Per-name class/alias parent operations for all indexed files. In-memory
    /// only (not part of the persistent dependency cache); used to recompute
    /// the effective `class_parents` when one of several files declaring the
    /// same class is removed/reindexed.
    class_ops_by_name: HashMap<String, Vec<ClassOpEntry>>,
    /// Per-name generic template-parameter declarations `(uri, params, profile
    /// mask)`, used to restore `class_template_params` when another file sharing
    /// the class name (e.g. `modded class Box`) is removed/reindexed.
    template_params_by_name: HashMap<String, Vec<(String, Vec<String>, u8)>>,
    /// Per-name typedef alias declarations `(uri, underlying type, profile
    /// mask)`, used to restore `type_aliases` on remove/reindex.
    type_aliases_by_name: HashMap<String, Vec<(String, TypeRef, u8)>>,
    /// URI → class/alias names contributed by that file's `class_parent_ops`
    /// (fast reverse lookup for `apply_file_data`/`remove_file`).
    class_op_names_by_uri: HashMap<String, HashSet<String>>,
    /// URI → names with generic template parameters.
    template_params_names_by_uri: HashMap<String, HashSet<String>>,
    /// URI → typedef alias names.
    type_alias_names_by_uri: HashMap<String, HashSet<String>>,
    /// Set when a file is re-indexed: `by_identity` is out of date and must be
    /// recomputed before find-references reads it.
    by_identity_stale: bool,
    /// Non-dependency (project/fallback) occurrences indexed by name. Scope
    /// overlays iterate this small map instead of the dependency-heavy
    /// `by_name`.
    project_occurrences_by_name: HashMap<String, Vec<IndexedSymbol>>,
    /// Per project file URI: names contributed to `project_occurrences_by_name`.
    project_names_by_uri: HashMap<String, HashSet<String>>,
}

#[derive(Debug, Clone)]
struct ClassOpEntry {
    uri: String,
    op: ClassParentOp,
    profile_mask: u8,
}

#[derive(Debug, Clone)]
struct ClassDeclParent {
    uri: String,
    parent: Option<String>,
    profiles: u8,
}

/// Fold class/alias parent ops visible in `profile_mask` into one effective
/// parent value (same precedence rules as the legacy union reduction).
fn fold_class_parent_ops(entries: &[ClassOpEntry], profile_mask: u8) -> Option<Option<String>> {
    let mut effective: Option<Option<String>> = None;
    for entry in entries {
        if !profile_matches(entry.profile_mask, profile_mask) {
            continue;
        }
        match &entry.op {
            ClassParentOp::Class {
                extends, is_modded, ..
            } => {
                if *is_modded && extends.is_none() {
                    if effective.is_none() {
                        effective = Some(None);
                    }
                } else {
                    effective = Some(extends.clone());
                }
            }
            ClassParentOp::Alias { target, .. } => {
                if effective.is_none() {
                    effective = Some(Some(target.clone()));
                }
            }
        }
    }
    effective
}

/// Fold one visible declaration occurrence into an environment layer.
fn apply_environment_occurrence(env: &mut GlobalEnvironment, name: &str, occ: &IndexedSymbol) {
    match &occ.symbol.parent {
        None => {
            env.globals.insert(name.to_string());
            if matches!(occ.symbol.kind, SymbolKind::Class | SymbolKind::Enum) {
                env.types.insert(name.to_string());
            }
            if occ.symbol.kind == SymbolKind::Function {
                if env.global_function_params.contains_key(name)
                    || env.global_function_types.contains_key(name)
                {
                    env.ambiguous_functions.insert(name.to_string());
                    env.global_function_params.remove(name);
                    env.global_function_types.remove(name);
                } else {
                    if let Some(t) = &occ.symbol.type_ref {
                        env.global_function_types.insert(name.to_string(), t.clone());
                    }
                    env.global_function_params
                        .insert(name.to_string(), occ.symbol.parameters.clone());
                }
            }
        }
        Some(parent) => {
            let member_name = if occ.symbol.kind == SymbolKind::EnumVariant {
                name.strip_prefix(&format!("{}.", parent))
                    .unwrap_or(name)
                    .to_string()
            } else {
                name.to_string()
            };
            env.class_members
                .entry(parent.clone())
                .or_default()
                .insert(member_name.clone());
            env.all_members.insert(member_name.clone());
            if matches!(
                occ.symbol.kind,
                SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
            ) && let Some(t) = &occ.symbol.type_ref
            {
                env.class_member_types
                    .entry(parent.clone())
                    .or_default()
                    .insert(member_name.clone(), t.clone());
            }
            if occ.symbol.kind == SymbolKind::Method {
                let overloaded = env
                    .class_member_params
                    .get(parent)
                    .is_some_and(|methods| methods.contains_key(&member_name));
                if overloaded {
                    env.ambiguous_members
                        .insert((parent.clone(), member_name.clone()));
                    if let Some(methods) = env.class_member_params.get_mut(parent) {
                        methods.remove(&member_name);
                    }
                } else {
                    env.class_member_params
                        .entry(parent.clone())
                        .or_default()
                        .insert(member_name, occ.symbol.parameters.clone());
                }
            }
        }
    }
}

/// File URI → local path (if the URI is a `file://` URL).
fn uri_to_path(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri).ok()?.to_file_path().ok()
}

/// Primitive types are not indexed as `g:` identities.
fn is_primitive_type(name: &str) -> bool {
    matches!(name, "int" | "float" | "bool" | "string" | "vector" | "void")
}

/// Precomputed lookup structures derived from `by_name` once, so per-usage
/// identity resolution is O(chain depth) with O(1) member lookups instead of
/// linear scans over every occurrence of a name.
struct ResolveContext {
    /// class/enum name → member bare names (fields, methods, enum variants).
    class_members: HashMap<String, HashSet<String>>,
    /// Global names (classes, enums, functions, global variables).
    globals: HashSet<String>,
    /// Class/enum names (static-access targets).
    types: HashSet<String>,
    /// class name → field name → base type name.
    class_field_types: HashMap<String, HashMap<String, String>>,
    /// Effective class parent chain restricted to the context's scope/profile.
    class_parents: HashMap<String, Option<String>>,
}

/// Scope/profile view over a `SymbolIndex` for navigation queries: every
/// lookup, class parent and member/ancestry walk only sees declarations visible
/// in `scope` and `profile`. Visibility results are cached per URI, and the
/// scoped identity resolve context is built lazily once per view.
pub struct ScopeView<'a> {
    index: &'a SymbolIndex,
    scope: ModuleScope,
    profile: u8,
    visibility: RefCell<HashMap<String, bool>>,
    resolve_ctx: OnceCell<ResolveContext>,
}

pub(crate) fn same_uri(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (uri_to_path(a), uri_to_path(b)) {
        (Some(pa), Some(pb)) => pa == pb,
        _ => false,
    }
}

impl<'a> ScopeView<'a> {
    pub fn new(index: &'a SymbolIndex, scope: ModuleScope, profile: u8) -> Self {
        ScopeView {
            index,
            scope,
            profile,
            visibility: RefCell::new(HashMap::new()),
            resolve_ctx: OnceCell::new(),
        }
    }

    pub fn with_scope(index: &'a SymbolIndex, scope: &ModuleScope, profile: u8) -> Self {
        Self::new(index, scope.clone(), profile)
    }

    /// View over the whole index in both profiles (legacy/tooling default).
    pub fn global(index: &'a SymbolIndex) -> Self {
        let scope = index.global_scope();
        Self::new(index, scope, PROFILE_BOTH)
    }

    pub fn index(&self) -> &'a SymbolIndex {
        self.index
    }

    pub fn scope(&self) -> &ModuleScope {
        &self.scope
    }

    pub fn profile(&self) -> u8 {
        self.profile
    }

    fn uri_visible(&self, uri: &str) -> bool {
        if let Some(&visible) = self.visibility.borrow().get(uri) {
            return visible;
        }
        let visible = self.index.uri_visible_in_scope(uri, &self.scope);
        self.visibility.borrow_mut().insert(uri.to_string(), visible);
        visible
    }

    pub fn is_visible(&self, occ: &IndexedSymbol) -> bool {
        occ.visible_in_profile(self.profile) && self.uri_visible(&occ.uri)
    }

    pub fn usage_visible(&self, usage: &IndexedUsage) -> bool {
        usage.visible_in_profile(self.profile) && self.uri_visible(&usage.uri)
    }

    pub fn lookup(&self, name: &str) -> Vec<&'a IndexedSymbol> {
        self.index
            .lookup(name)
            .iter()
            .filter(|occ| self.is_visible(occ))
            .collect()
    }

    fn class_parent_entry(&self, class: &str) -> Option<Option<String>> {
        let mut visibility = self.visibility.borrow_mut();
        self.index
            .class_parent_entry_in_scope(class, &self.scope, self.profile, &mut *visibility)
    }

    pub fn class_parent(&self, class: &str) -> Option<String> {
        self.class_parent_entry(class).flatten()
    }

    pub fn is_class_type(&self, name: &str) -> bool {
        if self.class_parent_entry(name).is_some() {
            return true;
        }
        self.lookup(name)
            .iter()
            .any(|occ| occ.symbol.kind == SymbolKind::Class)
    }

    pub fn is_enum_type(&self, name: &str) -> bool {
        self.lookup(name)
            .iter()
            .any(|occ| occ.symbol.kind == SymbolKind::Enum)
    }

    pub fn class_exists(&self, name: &str) -> bool {
        self.lookup(name)
            .iter()
            .any(|occ| occ.symbol.kind == SymbolKind::Class)
    }

    pub fn ancestry_chain(&self, class: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut current = Some(class.to_string());
        let implicit_class = class != "Class" && self.is_class_type("Class");
        let mut guard = 0;
        while let Some(c) = current {
            chain.push(c.clone());
            let explicit = self.class_parent(&c);
            current = explicit.or_else(|| {
                if implicit_class && c != "Class" && !chain.iter().any(|x| x == "Class") {
                    Some("Class".to_string())
                } else {
                    None
                }
            });
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        chain
    }

    pub fn find_member_in_hierarchy(&self, class: &str, name: &str) -> Option<&'a IndexedSymbol> {
        let chain = self.ancestry_chain(class);
        self.lookup(name)
            .into_iter()
            .find(|occ| occ.symbol.parent.as_ref().is_some_and(|p| chain.contains(p)))
            .or_else(|| {
                self.lookup(&format!("{}.{}", class, name))
                    .into_iter()
                    .next()
            })
    }

    pub fn find_member_in_hierarchy_skip_uri(
        &self,
        class: &str,
        name: &str,
        skip_uri: &str,
    ) -> Option<&'a IndexedSymbol> {
        let chain = self.ancestry_chain(class);
        self.lookup(name)
            .into_iter()
            .find(|occ| {
                !same_uri(&occ.uri, skip_uri)
                    && occ.symbol.parent.as_ref().is_some_and(|p| chain.contains(p))
            })
            .or_else(|| {
                self.lookup(&format!("{}.{}", class, name))
                    .into_iter()
                    .find(|occ| !same_uri(&occ.uri, skip_uri))
            })
    }

    /// Visible classes that transitively derive from `base` (deterministic).
    pub fn derived_classes(&self, base: &str) -> Vec<String> {
        if base == "Class" {
            return Vec::new();
        }
        let mut candidates: HashSet<String> = self.index.class_parents.keys().cloned().collect();
        for occs in self.index.by_name.values() {
            for occ in occs {
                if occ.symbol.kind == SymbolKind::Class
                    && occ.symbol.parent.is_none()
                    && self.is_visible(occ)
                {
                    candidates.insert(occ.symbol.name.clone());
                }
            }
        }
        let mut derived: Vec<String> = candidates
            .into_iter()
            .filter(|name| {
                name.as_str() != base
                    && self.is_class_type(name)
                    && self
                        .ancestry_chain(name)
                        .iter()
                        .skip(1)
                        .any(|ancestor| ancestor == base)
            })
            .collect();
        derived.sort();
        derived
    }

    fn resolve_context(&self) -> &ResolveContext {
        self.resolve_ctx.get_or_init(|| {
            self.index
                .build_resolve_context_in_scope(&self.scope, self.profile)
        })
    }

    /// Scope- and profile-aware usage identity resolution.
    pub fn resolve_usage_identity(
        &self,
        usage: &IndexedUsage,
        local_types: &HashMap<String, String>,
    ) -> Option<String> {
        if usage.role == UsageRole::Type {
            if is_primitive_type(&usage.name) {
                return None;
            }
            return Some(format!("g:{}", usage.name));
        }
        if matches!(usage.role, UsageRole::Bare | UsageRole::MemberObject) {
            let method_line = usage.enclosing_method_line.unwrap_or(0);
            if self
                .index
                .local_scope_names
                .get(&(usage.uri.clone(), method_line))
                .is_some_and(|names| names.contains(&usage.name))
            {
                return Some(format!("l:{}:{}:{}", usage.uri, method_line, usage.name));
            }
        }
        self.index.resolve_usage_identity_ctx(
            usage,
            local_types,
            self.resolve_context(),
            self.profile,
        )
    }
}

impl SymbolIndex {
    /// Parse every compiled `.c` file (project + dependency roots) and collect
    /// its symbols ("лайтово": signatures straight from the AST, no semantic pass).
    pub fn build(workspace: &Workspace) -> SymbolIndex {
        Self::build_lenient(std::slice::from_ref(workspace))
    }

    /// Build the index across several define profiles (e.g. client + server):
    /// each source file is parsed once per distinct active-defines set, so
    /// symbols from both server and client `#ifdef` branches are present while
    /// each individual parse remains syntactically valid.
    ///
    /// Performance notes:
    /// - files without any preprocessor directive are parsed once (defines do
    ///   not affect their token stream), not once per profile;
    /// - files are read/parsed/collected in parallel (scoped threads), then
    ///   merged sequentially in deterministic path order.
    pub fn build_lenient(workspaces: &[Workspace]) -> SymbolIndex {
        Self::build_lenient_with_options(workspaces, true, false)
    }

    /// Like `build_lenient`, with control over whether identifier usages are
    /// collected for dependency roots (vanilla/Expansion/COT/CF). Usages are
    /// only needed by find-references; skipping them for the ~5k dependency
    /// files cuts `by_usage`/`by_identity` and `resolve_identities` by an order
    /// of magnitude.
    pub fn build_lenient_with_options(
        workspaces: &[Workspace],
        index_dependency_usages: bool,
        cache_enabled: bool,
    ) -> SymbolIndex {
        let total_start = Instant::now();
        let mut index = SymbolIndex::default();
        for workspace in workspaces {
            for (module, deps) in &workspace.module_dependencies {
                index
                    .module_dependencies
                    .entry(module.clone())
                    .or_default()
                    .extend(deps.iter().cloned());
            }
        }
        let Some(first) = workspaces.first() else {
            return index;
        };
        index.dependency_roots = first.dependency_roots.clone();

        // Sort roots/dirs so indexing (and therefore duplicate-name precedence)
        // is deterministic across runs and processes.
        let walk_start = Instant::now();
        let mut compiled_dirs: Vec<&PathBuf> = first.compiled_dirs.iter().collect();
        compiled_dirs.sort();
        let mut project_files: Vec<PathBuf> = Vec::new();
        for dir in compiled_dirs {
            collect_c_files(dir, &mut project_files);
        }
        let mut seen = HashSet::new();
        project_files.retain(|path| seen.insert(path.clone()));
        let compiled_files = project_files.len();

        let mut dependency_roots: Vec<&PathBuf> = first.dependency_roots.iter().collect();
        dependency_roots.sort();
        let mut dep_paths: Vec<PathBuf> = Vec::new();
        for root in dependency_roots {
            collect_c_files(root, &mut dep_paths);
        }
        dep_paths.retain(|path| seen.insert(path.clone()));
        let dep_file_count = dep_paths.len();
        let total_files = compiled_files + dep_file_count;
        let walk_ms = ms(walk_start);

        // Persistent dependency snapshot: cache only the dependency roots
        // (rarely change); project files are always parsed fresh.
        let mut cache_lookup = if cache_enabled && dep_file_count > 0 {
            Some(cache::lookup_dependency_snapshot(
                workspaces,
                &dep_paths,
                index_dependency_usages,
            ))
        } else {
            if !cache_enabled {
                event(
                    "cache.disabled",
                    serde_json::json!({"reason": "cacheEnabled=false"}),
                );
            }
            None
        };
        let cache_hit = cache_lookup.as_ref().is_some_and(|l| l.hit);

        // Project files always collect usages (open-file references); dependency
        // roots only when explicitly requested (and not loaded from cache).
        let files: Vec<(PathBuf, bool, bool)> = if cache_hit {
            project_files
                .into_iter()
                .map(|p| (p, true, false))
                .collect()
        } else {
            project_files
                .into_iter()
                .map(|p| (p, true, false))
                .chain(
                    dep_paths
                        .iter()
                        .cloned()
                        .map(|p| (p, index_dependency_usages, true)),
                )
                .collect()
        };
        let parse_file_count = files.len();

        let parallel_start = Instant::now();
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(1, 16)
            .min(parse_file_count.max(1));
        let chunk_size = parse_file_count.div_ceil(threads).max(1);
        let results: Vec<ParsedFile> = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for chunk in files.chunks(chunk_size) {
                handles.push(scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(path, collect_usages, is_dependency)| {
                            index_file_lenient(
                                path,
                                workspaces,
                                *collect_usages,
                                *is_dependency,
                            )
                        })
                        .collect::<Vec<_>>()
                }));
            }
            let mut all = Vec::with_capacity(parse_file_count);
            for handle in handles {
                match handle.join() {
                    Ok(mut part) => all.append(&mut part),
                    Err(_) => {}
                }
            }
            all
        });
        let parse_wall_ms = ms(parallel_start);

        let merge_start = Instant::now();
        let mut parse_attempts = 0usize;
        let mut parse_ok = 0usize;
        let mut parse_fail = 0usize;
        let mut lex_ms_sum = 0.0f64;
        let mut parse_ms_sum = 0.0f64;
        let mut collect_ms_sum = 0.0f64;
        let mut no_directive_files = 0usize;
        let mut skipped_profile_parses = 0usize;
        let mut directive_scan_skipped_parses = 0usize;
        let mut read_errors = 0usize;
        let mut stats_for_log: Vec<FileStat> = Vec::with_capacity(results.len());
        // Incrementally serialize fresh dependency files while merging them, so
        // a cache miss never holds a second cloned copy of all dependency data.
        let mut snapshot_builder = if let Some(lookup) = cache_lookup.as_ref()
            && !lookup.hit
            && cache_enabled
            && dep_file_count > 0
        {
            Some(cache::DependencySnapshotBuilder::new(lookup, dep_file_count))
        } else {
            None
        };
        for parsed in results {
            let stat = parsed.stat;
            parse_attempts += stat.parse_attempts;
            parse_ok += stat.parse_ok;
            parse_fail += stat.parse_fail;
            lex_ms_sum += stat.lex_ms;
            parse_ms_sum += stat.parse_ms;
            collect_ms_sum += stat.collect_ms;
            if stat.no_directives {
                no_directive_files += 1;
            }
            skipped_profile_parses += stat.skipped_parses;
            directive_scan_skipped_parses += stat.directive_scan_skipped;
            if stat.read_error {
                read_errors += 1;
            }
            if let Some(data) = parsed.data {
                if stat.is_dependency
                    && let Some(builder) = snapshot_builder.as_mut()
                {
                    builder.add(&data);
                }
                index.apply_file_data(data);
            }
            stats_for_log.push(stat);
        }
        if cache_hit && let Some(lookup) = cache_lookup.as_mut() {
            // Consume the decoded dependency data instead of cloning it: on
            // warm start this avoids duplicating ~96k symbols and cuts merge
            // time / peak RSS.
            for data in lookup.files.drain(..) {
                index.apply_file_data(data);
            }
        }
        let merge_ms = ms(merge_start);

        // Save the freshly parsed dependency snapshot (after merge, still on the
        // background build thread). Skipped when the cache was hit/disabled or
        // any dependency file failed to read.
        if read_errors == 0
            && let Some(builder) = snapshot_builder
        {
            builder.finish();
        }

        let identities_start = Instant::now();
        // Legacy global `by_identity` map: LSP resolves identities per request
        // through the scoped `ScopeView`; only tests/tooling still inspect the
        // eager map, so skip the O(all usages) pass in production builds.
        #[cfg(test)]
        index.resolve_identities();
        let identities_ms = ms(identities_start);

        let by_name_symbols: usize = index.by_name.values().map(Vec::len).sum();
        let usage_count: usize = index.by_usage.values().map(Vec::len).sum();
        stats_for_log.sort_by(|a, b| {
            let a_total = a.lex_ms + a.parse_ms + a.collect_ms;
            let b_total = b.lex_ms + b.parse_ms + b.collect_ms;
            b_total
                .partial_cmp(&a_total)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let slowest: Vec<serde_json::Value> = stats_for_log
            .iter()
            .filter(|s| !s.read_error)
            .take(5)
            .map(|s| {
                serde_json::json!({
                    "path": s.path,
                    "bytes": s.bytes,
                    "lines": s.lines,
                    "attempts": s.parse_attempts,
                    "lex_ms": s.lex_ms,
                    "parse_ms": s.parse_ms,
                    "collect_ms": s.collect_ms,
                    "total_ms": s.lex_ms + s.parse_ms + s.collect_ms,
                })
            })
            .collect();

        event(
            "idx.parse",
            serde_json::json!({
                "walk_ms": walk_ms,
                "total_files": total_files,
                "compiled_files": compiled_files,
                "dep_files": dep_file_count,
                "dependency_usages": index_dependency_usages,
                "cache_hit": cache_hit,
                "cache_load_ms": cache_lookup.as_ref().map(|l| l.load_ms).unwrap_or(0.0),
                "cache_bytes": cache_lookup.as_ref().map(|l| l.bytes).unwrap_or(0),
                "cache_fingerprint_ms": cache_lookup.as_ref().map(|l| l.fingerprint_ms).unwrap_or(0.0),
                "parse_file_count": parse_file_count,
                "threads": threads,
                "parse_attempts": parse_attempts,
                "parse_ok": parse_ok,
                "parse_fail": parse_fail,
                "duplicate_parses": parse_attempts.saturating_sub(parse_file_count),
                "no_directive_files": no_directive_files,
                "skipped_profile_parses": skipped_profile_parses,
                "directive_scan_skipped_parses": directive_scan_skipped_parses,
                "read_errors": read_errors,
                "lex_ms_sum": lex_ms_sum,
                "parse_ms_sum": parse_ms_sum,
                "collect_ms_sum": collect_ms_sum,
                "parse_wall_ms": parse_wall_ms,
                "merge_ms": merge_ms,
                "slowest": slowest,
            }),
        );
        event(
            "idx.identities",
            serde_json::json!({
                "ms": identities_ms,
                "by_name_keys": index.by_name.len(),
                "by_name_symbols": by_name_symbols,
                "usage_count": usage_count,
                "by_identity_keys": index.by_identity.len(),
            }),
        );
        event(
            "idx.total",
            serde_json::json!({
                "ms": ms(total_start),
                "indexed_symbols": index.by_name.len(),
                "rss_mb": crate::perf_log::rss_mb(),
            }),
        );
        index
    }

    fn insert(&mut self, uri: &str, symbol: Symbol, profiles: u8) {
        // Per-file data is deduplicated in `FileIndexData::dedup()` before
        // merging (the same file may be parsed once per define profile), so
        // this is a plain push: scanning the whole name list here made merge
        // O(n^2) on common member names (10+ seconds on the vanilla index).
        self.by_name
            .entry(symbol.name.clone())
            .or_default()
            .push(IndexedSymbol {
                uri: uri.to_string(),
                symbol,
                profiles,
            });
    }

    pub fn lookup(&self, name: &str) -> &[IndexedSymbol] {
        self.by_name.get(name).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Occurrences of `name` visible in the requested profile mask
    /// (`PROFILE_CLIENT`, `PROFILE_SERVER` or `PROFILE_BOTH`).
    #[allow(dead_code)] // used by profile-filtered navigation (next step)
    pub fn lookup_in_profile(&self, name: &str, profile: u8) -> Vec<&IndexedSymbol> {
        self.lookup(name)
            .iter()
            .filter(|occ| occ.visible_in_profile(profile))
            .collect()
    }

    /// Effective parent of `class` in the requested profile. `PROFILE_BOTH`
    /// returns the union value (`class_parents`), a single profile bit selects
    /// its per-profile map, and mask `0` returns `None`.
    #[allow(dead_code)] // used by profile-aware hierarchy resolution (next step)
    pub fn class_parent_in_profile(&self, class: &str, profile: u8) -> Option<String> {
        if profile == 0 || profile & PROFILE_BOTH == 0 {
            return None;
        }
        if profile & PROFILE_BOTH == PROFILE_BOTH {
            return self.class_parents.get(class).cloned().flatten();
        }
        let map = if profile & PROFILE_CLIENT != 0 {
            &self.class_parents_by_profile[0]
        } else {
            &self.class_parents_by_profile[1]
        };
        map.get(class).cloned().flatten()
    }

    /// Full scope over every module known to the index plus all dependency
    /// roots; used when no workspace model is available.
    #[allow(dead_code)] // used by scope-aware navigation (next step)
    pub fn global_scope(&self) -> ModuleScope {
        ModuleScope {
            modules: self
                .module_by_uri
                .values()
                .cloned()
                .collect::<HashSet<String>>(),
            all_dependency_roots: true,
        }
    }

    fn module_visible_in_scope(&self, module: &str, scope: &ModuleScope) -> bool {
        if scope.modules.contains(module) {
            return true;
        }
        scope.all_dependency_roots
            && self
                .dependency_roots
                .iter()
                .any(|root| Path::new(module).starts_with(root))
    }

    /// Whether a file URI is visible in `scope`: files under a dependency root
    /// are visible iff `scope.all_dependency_roots`; other files follow their
    /// owning `config.cpp` module; files outside any `config.cpp` and non-file
    /// URIs stay visible (full-scope fallback).
    pub fn uri_visible_in_scope(&self, uri: &str, scope: &ModuleScope) -> bool {
        let Some(path) = uri_to_path(uri) else {
            return true;
        };
        if self
            .dependency_roots
            .iter()
            .any(|root| path.starts_with(root))
        {
            return scope.all_dependency_roots;
        }
        if let Some(module) = self.module_by_uri.get(uri) {
            return self.module_visible_in_scope(module, scope);
        }
        let canonical = url::Url::from_file_path(&path)
            .ok()
            .map(|url| url.to_string());
        if let Some(module) = canonical
            .as_deref()
            .and_then(|canonical_uri| self.module_by_uri.get(canonical_uri))
        {
            return self.module_visible_in_scope(module, scope);
        }
        true
    }

    /// Whether an indexed occurrence is visible in `scope` and `profile`.
    pub fn symbol_visible(
        &self,
        occ: &IndexedSymbol,
        scope: &ModuleScope,
        profile: u8,
    ) -> bool {
        occ.visible_in_profile(profile) && self.uri_visible_in_scope(&occ.uri, scope)
    }

    /// Whether an indexed usage is visible in `scope` and `profile`.
    #[allow(dead_code)] // used by scope-aware find-references (next step)
    pub fn usage_visible(
        &self,
        usage: &IndexedUsage,
        scope: &ModuleScope,
        profile: u8,
    ) -> bool {
        usage.visible_in_profile(profile) && self.uri_visible_in_scope(&usage.uri, scope)
    }

    /// Occurrences of `name` visible in `scope` and `profile`.
    pub fn lookup_in_scope(
        &self,
        name: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<&IndexedSymbol> {
        self.lookup(name)
            .iter()
            .filter(|occ| self.symbol_visible(occ, scope, profile))
            .collect()
    }

    fn uri_visible_cached(
        &self,
        uri: &str,
        scope: &ModuleScope,
        visibility: &mut HashMap<String, bool>,
    ) -> bool {
        if let Some(&visible) = visibility.get(uri) {
            return visible;
        }
        let visible = self.uri_visible_in_scope(uri, scope);
        visibility.insert(uri.to_string(), visible);
        visible
    }

    fn class_parent_entry_in_scope(
        &self,
        class: &str,
        scope: &ModuleScope,
        profile: u8,
        visibility: &mut HashMap<String, bool>,
    ) -> Option<Option<String>> {
        let Some(entries) = self.class_ops_by_name.get(class) else {
            return self.class_parents.get(class).cloned();
        };
        let mut visible_entries: Vec<&ClassOpEntry> = entries
            .iter()
            .filter(|entry| {
                profile_matches(entry.profile_mask, profile)
                    && self.uri_visible_cached(&entry.uri, scope, visibility)
            })
            .collect();
        if visible_entries.is_empty() {
            return None;
        }
        visible_entries.sort_by(|a, b| a.uri.cmp(&b.uri));
        let mut effective: Option<Option<String>> = None;
        for entry in visible_entries {
            match &entry.op {
                ClassParentOp::Class {
                    extends, is_modded, ..
                } => {
                    if *is_modded && extends.is_none() {
                        if effective.is_none() {
                            effective = Some(None);
                        }
                    } else {
                        effective = Some(extends.clone());
                    }
                }
                ClassParentOp::Alias { target, .. } => {
                    if effective.is_none() {
                        effective = Some(Some(target.clone()));
                    }
                }
            }
        }
        effective
    }

    /// Effective parent of `class` considering only declarations visible in
    /// `scope` and `profile`. Returns `None` when the class is not declared in
    /// the visible scope/profile; a visible class without a parent is `None`
    /// as well (use `class_decl_parents_in_scope` for per-declaration data).
    pub fn class_parent_in_scope(
        &self,
        class: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Option<String> {
        let mut visibility = HashMap::new();
        self.class_parent_entry_in_scope(class, scope, profile, &mut visibility)
            .flatten()
    }

    /// `(uri, parent)` class declarations of `class_name` visible in `scope`
    /// and `profile` (`PROFILE_BOTH` matches every declaration).
    pub fn class_decl_parents_in_scope(
        &self,
        class_name: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<(String, Option<String>)> {
        let mut visibility = HashMap::new();
        let mut result = Vec::new();
        let Some(decls) = self.class_decl_parents.get(class_name) else {
            return result;
        };
        for decl in decls {
            if profile != PROFILE_BOTH && !profile_matches(decl.profiles, profile) {
                continue;
            }
            if !self.uri_visible_cached(&decl.uri, scope, &mut visibility) {
                continue;
            }
            result.push((decl.uri.clone(), decl.parent.clone()));
        }
        result
    }

    /// Whether a class declaration named `name` (plain or `modded`, top-level)
    /// is visible in `scope` and `profile`.
    fn class_visible_in_scope(
        &self,
        name: &str,
        scope: &ModuleScope,
        profile: u8,
        visibility: &mut HashMap<String, bool>,
    ) -> bool {
        self.lookup(name).iter().any(|occ| {
            occ.symbol.kind == SymbolKind::Class
                && occ.symbol.parent.is_none()
                && occ.visible_in_profile(profile)
                && self.uri_visible_cached(&occ.uri, scope, visibility)
        })
    }

    /// Resolve a case-insensitive class name to its canonical indexed name.
    /// An exact-case match is preferred; otherwise candidates are sorted by
    /// lowercase name and then spelling for a deterministic choice. Returns
    /// `None` when no class declaration is visible in `scope` and `profile`.
    #[allow(dead_code)] // used by workspace symbols hierarchy lookup (next step)
    pub fn resolve_class_name_in_scope(
        &self,
        query: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Option<String> {
        if query.is_empty() {
            return None;
        }
        let mut visibility = HashMap::new();
        if self.class_visible_in_scope(query, scope, profile, &mut visibility) {
            return Some(query.to_string());
        }
        let lower = query.to_lowercase();
        let mut candidates: Vec<&String> = self
            .by_name
            .keys()
            .filter(|name| name.to_lowercase() == lower)
            .collect();
        candidates.sort_by(|a, b| {
            let a_lower = a.to_lowercase();
            let b_lower = b.to_lowercase();
            (a_lower, a.as_str()).cmp(&(b_lower, b.as_str()))
        });
        candidates
            .into_iter()
            .find(|name| {
                self.class_visible_in_scope(name.as_str(), scope, profile, &mut visibility)
            })
            .cloned()
    }

    /// Effective ancestor chain of `class_name` in `scope` and `profile`:
    /// `[A, parent, grandparent, ..., Class]`, deduplicated and cycle-safe.
    /// Any class except `Class` implicitly derives from the root `Class`,
    /// which is appended when it is declared and visible in the scope/profile.
    /// `Class` itself has no ancestors (`["Class"]`). Returns an empty vector
    /// when the class is not visible in `scope` and `profile`.
    #[allow(dead_code)] // used by workspace symbols hierarchy lookup (next step)
    pub fn class_chain_in_scope(
        &self,
        class_name: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<String> {
        let Some(canonical) = self.resolve_class_name_in_scope(class_name, scope, profile) else {
            return Vec::new();
        };
        let mut chain = Vec::new();
        let mut current = Some(canonical);
        let mut guard = 0;
        while let Some(class) = current {
            if chain.iter().any(|existing| existing == &class) {
                break;
            }
            chain.push(class.clone());
            guard += 1;
            if guard >= 100 {
                break;
            }
            if class == "Class" {
                break;
            }
            current = self.class_parent_in_scope(&class, scope, profile);
        }
        let has_implicit_root = !chain.iter().any(|class| class == "Class");
        if has_implicit_root {
            let mut visibility = HashMap::new();
            if self.class_visible_in_scope("Class", scope, profile, &mut visibility) {
                chain.push("Class".to_string());
            }
        }
        chain
    }

    /// Whether member declaration `occ` lies inside a visible `modded class`
    /// declaration of `class_name` in the same file/profile (span containment,
    /// not file-level classification: a file may contain both a plain class and
    /// a `modded class` with the same name).
    fn member_is_inside_modded_class(
        &self,
        class_name: &str,
        occ: &IndexedSymbol,
        scope: &ModuleScope,
        profile: u8,
        visibility: &mut HashMap<String, bool>,
    ) -> bool {
        let mut in_modded = false;
        let mut in_plain = false;
        for decl in self.lookup(class_name) {
            if decl.symbol.kind != SymbolKind::Class || decl.symbol.parent.is_some() {
                continue;
            }
            if !same_uri(&decl.uri, &occ.uri) {
                continue;
            }
            if !decl.visible_in_profile(profile)
                || !self.uri_visible_cached(&decl.uri, scope, visibility)
            {
                continue;
            }
            let contains = decl.symbol.span.start.offset <= occ.symbol.span.start.offset
                && occ.symbol.span.end.offset <= decl.symbol.span.end.offset;
            if !contains {
                continue;
            }
            if decl.symbol.modifiers.iter().any(|m| m == "modded") {
                in_modded = true;
            } else {
                in_plain = true;
            }
        }
        in_modded && !in_plain
    }

    /// All member declarations (`Field`, `Method`, `EnumVariant`) of
    /// `class_name` and its effective ancestors visible in `scope` and
    /// `profile`. Walk order/depth: the queried class first (`Origin`, depth
    /// 0), then ancestors (`Parent`, increasing depth); descendants are never
    /// included. Within a class: plain declarations before `modded`
    /// declarations, then by name, URI and source position.
    #[allow(dead_code)] // used by workspace symbols hierarchy lookup (next step)
    pub fn class_member_hierarchy_hits(
        &self,
        class_name: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<ClassMemberHit> {
        let chain = self.class_chain_in_scope(class_name, scope, profile);
        if chain.is_empty() {
            return Vec::new();
        }
        let chain_index: HashMap<&str, usize> = chain
            .iter()
            .enumerate()
            .map(|(depth, class)| (class.as_str(), depth))
            .collect();
        let mut visibility: HashMap<String, bool> = HashMap::new();
        let mut hits = Vec::new();
        for occs in self.by_name.values() {
            for occ in occs {
                let Some(parent) = occ.symbol.parent.as_deref() else {
                    continue;
                };
                let Some(&depth) = chain_index.get(parent) else {
                    continue;
                };
                if !matches!(
                    occ.symbol.kind,
                    SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
                ) {
                    continue;
                }
                if !occ.visible_in_profile(profile)
                    || !self.uri_visible_cached(&occ.uri, scope, &mut visibility)
                {
                    continue;
                }
                let declaration = if self.member_is_inside_modded_class(
                    parent,
                    occ,
                    scope,
                    profile,
                    &mut visibility,
                ) {
                    DeclarationKind::Modded
                } else {
                    DeclarationKind::Inherit
                };
                let relation = if depth == 0 {
                    MemberRelation::Origin
                } else {
                    MemberRelation::Parent
                };
                hits.push(ClassMemberHit {
                    occ: occ.clone(),
                    class_name: parent.to_string(),
                    relation,
                    declaration,
                    depth,
                });
            }
        }
        hits.sort_by(|a, b| {
            (
                a.depth,
                declaration_rank(a.declaration),
                symbol_kind_rank(&a.occ.symbol.kind),
                a.occ.symbol.name.as_str(),
                a.occ.uri.as_str(),
                a.occ.symbol.span.start.line,
                a.occ.symbol.span.start.column,
            )
                .cmp(&(
                    b.depth,
                    declaration_rank(b.declaration),
                    symbol_kind_rank(&b.occ.symbol.kind),
                    b.occ.symbol.name.as_str(),
                    b.occ.uri.as_str(),
                    b.occ.symbol.span.start.line,
                    b.occ.symbol.span.start.column,
                ))
        });
        hits
    }

    /// Exact member-name variant of `class_member_hierarchy_hits`
    /// (case-sensitive). Enum variants match both their indexed `Enum.Variant`
    /// name and the bare variant name.
    #[allow(dead_code)] // used by workspace symbols hierarchy lookup (next step)
    pub fn class_member_hierarchy_hits_by_name(
        &self,
        class_name: &str,
        member_name: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<ClassMemberHit> {
        self.class_member_hierarchy_hits(class_name, scope, profile)
            .into_iter()
            .filter(|hit| {
                if hit.occ.symbol.name == member_name {
                    return true;
                }
                hit.occ.symbol.kind == SymbolKind::EnumVariant
                    && hit
                        .occ
                        .symbol
                        .name
                        .rsplit_once('.')
                        .is_some_and(|(_, bare)| bare == member_name)
            })
            .collect()
    }

    /// Sorted unique module keys (`config.cpp` paths) that contain a visible
    /// declaration (plain or `modded`) of `class_name` in `scope` and
    /// `profile`. Files without a known module key are skipped.
    #[allow(dead_code)] // used by workspace symbols hierarchy lookup (next step)
    pub fn class_declaring_modules(
        &self,
        class_name: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<String> {
        let Some(canonical) = self.resolve_class_name_in_scope(class_name, scope, profile) else {
            return Vec::new();
        };
        let mut visibility: HashMap<String, bool> = HashMap::new();
        let mut modules: HashSet<String> = HashSet::new();
        for occ in self.lookup(&canonical) {
            if occ.symbol.kind != SymbolKind::Class || occ.symbol.parent.is_some() {
                continue;
            }
            if !occ.visible_in_profile(profile)
                || !self.uri_visible_cached(&occ.uri, scope, &mut visibility)
            {
                continue;
            }
            if let Some(module) = self.preferred_module_for_uri(&occ.uri) {
                modules.insert(module);
            }
        }
        let mut result: Vec<String> = modules.into_iter().collect();
        result.sort();
        result
    }

    fn class_decl_parent_for_uri_in_scope(
        &self,
        class_name: &str,
        uri: &str,
        scope: &ModuleScope,
        profile: u8,
        visibility: &mut HashMap<String, bool>,
    ) -> Option<Option<String>> {
        let Some(decls) = self.class_decl_parents.get(class_name) else {
            return None;
        };
        for decl in decls {
            if decl.uri == uri
                && (profile == PROFILE_BOTH || profile_matches(decl.profiles, profile))
                && self.uri_visible_cached(&decl.uri, scope, visibility)
            {
                return Some(decl.parent.clone());
            }
        }
        None
    }

    /// Whether a script class with this name exists in the index.
    pub fn class_exists(&self, name: &str) -> bool {
        self.lookup(name)
            .iter()
            .any(|occ| occ.symbol.kind == SymbolKind::Class)
    }

    /// Names of `reference` fields on `class` and its ancestors (used to
    /// validate `ScriptParamsClass` blocks in `.layout` files).
    pub fn reference_field_names(&self, class: &str) -> HashSet<String> {
        let mut chain = Vec::new();
        let mut current = Some(class.to_string());
        let mut guard = 0;
        while let Some(c) = current {
            chain.push(c.clone());
            current = self.class_parents.get(&c).cloned().flatten();
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        let mut names = HashSet::new();
        for (name, occs) in &self.by_name {
            if occs.iter().any(|occ| {
                occ.symbol.kind == SymbolKind::Field
                    && occ
                        .symbol
                        .parent
                        .as_ref()
                        .is_some_and(|parent| chain.contains(parent))
                    && occ.symbol.modifiers.iter().any(|m| m == "reference")
            }) {
                names.insert(name.clone());
            }
        }
        names
    }

    /// Derive the cross-file environment (globals + class hierarchy + members)
    /// used to resolve identifiers outside the current file.
    #[allow(dead_code)] // used by tests and bulk tooling; LSP uses environment_for_scope
    pub fn environment(&self) -> GlobalEnvironment {
        let scope = self.global_scope();
        let base = self.base_env_for_scope(&scope, PROFILE_BOTH);
        self.environment_overlay(None, &scope, PROFILE_BOTH, base)
    }

    /// Hash of the file's environment-relevant declarations (see
    /// `file_env_signatures`); `None` when the index has no file with that URI.
    pub fn file_env_signature(&self, uri: &str) -> Option<u64> {
        self.file_env_signatures.get(uri).copied()
    }

    /// Exact name-token span of an indexed declaration occurrence (`None` for
    /// cached dependency data or synthetic symbols).
    pub fn name_span_for_symbol(&self, uri: &str, symbol: &Symbol) -> Option<Span> {
        self.symbol_name_spans
            .get(&(
                uri.to_string(),
                symbol.name.clone(),
                symbol.span.start.offset,
                symbol.span.end.offset,
            ))
            .cloned()
    }

    /// Declaration name spans for a local identity (`l:<uri>:<method>:<name>`).
    pub fn local_declaration_spans(&self, identity: &str) -> &[(String, Span)] {
        self.local_def_spans
            .get(identity)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Module key (`config.cpp` path) that owns a given indexed file URI.
    pub fn module_for_uri(&self, uri: &str) -> Option<&str> {
        self.module_by_uri.get(uri).map(String::as_str)
    }

    /// Module key (`config.cpp` path) that owns the document, if known.
    pub fn preferred_module_for_uri(&self, uri: &str) -> Option<String> {
        let canonical = uri_to_path(uri)
            .and_then(|path| url::Url::from_file_path(path).ok())
            .map(|url| url.to_string());
        self.module_by_uri
            .get(uri)
            .or_else(|| canonical.as_deref().and_then(|u| self.module_by_uri.get(u)))
            .cloned()
    }

    /// Dependency-root directories known to the index (vanilla/Expansion/...).
    pub fn dependency_roots(&self) -> &[PathBuf] {
        &self.dependency_roots
    }

    /// Whether a file URI belongs to a dependency root (its file path or its
    /// owning module config path lies under one of `dependency_roots`).
    pub fn is_dependency_uri(&self, uri: &str) -> bool {
        if let Some(path) = uri_to_path(uri)
            && self
                .dependency_roots
                .iter()
                .any(|root| path.starts_with(root))
        {
            return true;
        }
        self.preferred_module_for_uri(uri).is_some_and(|module| {
            let module_path = Path::new(&module);
            self.dependency_roots
                .iter()
                .any(|root| module_path.starts_with(root))
        })
    }

    /// Whether `dependency` is a direct or transitive dependency of `module`
    /// (`requiredAddons[]` chain).
    pub(crate) fn is_transitive_dependency_of(&self, module: &str, dependency: &str) -> bool {
        module != dependency && self.transitive_module_dependencies(module).contains(dependency)
    }

    /// Whether `class_name` has a `modded class` declaration in `uri`.
    #[allow(dead_code)]
    pub(crate) fn class_decl_is_modded_in(&self, class_name: &str, uri: &str) -> bool {
        self.class_decl_is_modded_in_profile(class_name, uri, PROFILE_BOTH)
    }

    /// Profile-aware variant of `class_decl_is_modded_in`.
    pub(crate) fn class_decl_is_modded_in_profile(
        &self,
        class_name: &str,
        uri: &str,
        profile: u8,
    ) -> bool {
        self.by_name.get(class_name).is_some_and(|occs| {
            occs.iter().any(|occ| {
                occ.uri == uri
                    && occ.visible_in_profile(profile)
                    && occ.symbol.kind == SymbolKind::Class
                    && occ.symbol.parent.is_none()
                    && occ.symbol.modifiers.iter().any(|m| m == "modded")
            })
        })
    }

    /// Whether `class_name` has a plain (`!modded`) declaration in `uri`.
    #[allow(dead_code)]
    pub(crate) fn class_decl_is_plain_in(&self, class_name: &str, uri: &str) -> bool {
        self.class_decl_is_plain_in_profile(class_name, uri, PROFILE_BOTH)
    }

    /// Profile-aware variant of `class_decl_is_plain_in`.
    pub(crate) fn class_decl_is_plain_in_profile(
        &self,
        class_name: &str,
        uri: &str,
        profile: u8,
    ) -> bool {
        self.by_name.get(class_name).is_some_and(|occs| {
            occs.iter().any(|occ| {
                occ.uri == uri
                    && occ.visible_in_profile(profile)
                    && occ.symbol.kind == SymbolKind::Class
                    && occ.symbol.parent.is_none()
                    && !occ.symbol.modifiers.iter().any(|m| m == "modded")
            })
        })
    }

    /// Explicit `extends` parent of the class declaration in `uri`. When a
    /// file contains both a base and a `modded` declaration, prefer the last
    /// entry (source order usually puts the modded extension after the base).
    pub(crate) fn class_decl_parent_in_uri(
        &self,
        class_name: &str,
        uri: &str,
    ) -> Option<Option<String>> {
        self.class_decl_parent_in_uri_profile(class_name, uri, PROFILE_BOTH)
    }

    /// Profile-aware variant of `class_decl_parent_in_uri`.
    pub(crate) fn class_decl_parent_in_uri_profile(
        &self,
        class_name: &str,
        uri: &str,
        profile: u8,
    ) -> Option<Option<String>> {
        self.class_decl_parents.get(class_name).and_then(|decls| {
            decls
                .iter()
                .rev()
                .find(|decl| {
                    decl.uri == uri
                        && (profile == PROFILE_BOTH || profile_matches(decl.profiles, profile))
                })
                .map(|decl| decl.parent.clone())
        })
    }

    /// Profile mask of class declarations named `class_name` in `uri` (OR of
    /// all declarations of that class in the file; `0` when none).
    #[allow(dead_code)] // used by profile-aware duplicate checks (next step)
    pub fn class_decl_profiles_in_uri(&self, class_name: &str, uri: &str) -> u8 {
        self.class_decl_parents
            .get(class_name)
            .map_or(0, |decls| {
                decls
                    .iter()
                    .filter(|decl| decl.uri == uri)
                    .fold(0u8, |acc, decl| acc | decl.profiles)
            })
    }

    /// `(uri, parent)` declarations of `class_name` visible in `profile`
    /// (`PROFILE_BOTH` returns all declarations).
    #[allow(dead_code)] // used by profile-aware hierarchy resolution (next step)
    pub fn class_decl_parents_in_profile(
        &self,
        class_name: &str,
        profile: u8,
    ) -> Vec<(String, Option<String>)> {
        self.class_decl_parents
            .get(class_name)
            .map(|decls| {
                decls
                    .iter()
                    .filter(|decl| {
                        profile == PROFILE_BOTH || profile_matches(decl.profiles, profile)
                    })
                    .map(|decl| (decl.uri.clone(), decl.parent.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn set_module_dependencies_for_test(
        &mut self,
        deps: HashMap<String, HashSet<String>>,
    ) {
        self.module_dependencies = deps;
    }

    #[cfg(test)]
    pub(crate) fn set_dependency_roots_for_test(&mut self, roots: Vec<PathBuf>) {
        self.dependency_roots = roots;
    }

    /// Occurrences of an identity visible in `scope` and `profile`. Resolves
    /// candidate usages with the scoped/profile `ScopeView` (not the global
    /// `by_identity` table), so `#ifdef`-dependent class parents and duplicate
    /// classes with different ancestors resolve to their scoped identity.
    pub fn identity_occurrences_in_scope(
        &self,
        identity: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<(String, Span)> {
        let view = ScopeView::with_scope(self, scope, profile);
        self.identity_occurrences_in_scope_with_view(&view, identity)
    }

    /// Reusable-view variant of `identity_occurrences_in_scope`: the caller
    /// keeps one `ScopeView` (and its lazily built scoped `ResolveContext`)
    /// across several identities.
    pub fn identity_occurrences_in_scope_with_view(
        &self,
        view: &ScopeView<'_>,
        identity: &str,
    ) -> Vec<(String, Span)> {
        let name = identity.rsplit(':').next().unwrap_or(identity);
        let Some(usages) = self.by_usage.get(name) else {
            return Vec::new();
        };
        let empty = HashMap::new();
        let mut result = Vec::new();
        for usage in usages {
            if self.usage_matches_identity_with_view(view, identity, usage, &empty) {
                result.push((usage.uri.clone(), usage.span.clone()));
            }
        }
        result.sort_by(|a, b| {
            (a.0.as_str(), a.1.start.line, a.1.start.column, a.1.start.offset)
                .cmp(&(b.0.as_str(), b.1.start.line, b.1.start.column, b.1.start.offset))
        });
        result.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
        result
    }

    /// Usages whose resolved identity equals `identity` (legacy: requires
    /// fresh global `by_identity` — call `resolve_identities`/`ensure_identities`
    /// first; LSP uses the scoped `*_in_scope` variants instead).
    pub fn usages_for_identity(&self, identity: &str) -> Vec<IndexedUsage> {
        let occurrences = self
            .by_identity
            .get(identity)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        self.usages_matching_occurrences(identity, occurrences)
    }

    /// Usages whose resolved identity equals `identity`, restricted to
    /// occurrences visible in `scope` and `profile`.
    pub fn usages_for_identity_in_scope(
        &self,
        identity: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<IndexedUsage> {
        let view = ScopeView::with_scope(self, scope, profile);
        self.usages_for_identity_in_scope_with_view(&view, identity)
    }

    /// Reusable-view variant of `usages_for_identity_in_scope`. Resolves in a
    /// single pass over `by_usage[name]` (no occurrence rebuild + second match
    /// pass).
    pub fn usages_for_identity_in_scope_with_view(
        &self,
        view: &ScopeView<'_>,
        identity: &str,
    ) -> Vec<IndexedUsage> {
        let name = identity.rsplit(':').next().unwrap_or(identity);
        let Some(usages) = self.by_usage.get(name) else {
            return Vec::new();
        };
        let empty = HashMap::new();
        let mut result = Vec::new();
        for usage in usages {
            if self.usage_matches_identity_with_view(view, identity, usage, &empty) {
                result.push(usage.clone());
            }
        }
        result.sort_by(|a, b| {
            (
                a.uri.as_str(),
                a.span.start.line,
                a.span.start.column,
                a.span.start.offset,
            )
                .cmp(&(
                    b.uri.as_str(),
                    b.span.start.line,
                    b.span.start.column,
                    b.span.start.offset,
                ))
        });
        result.dedup_by(|a, b| {
            a.uri == b.uri
                && a.span.start.offset == b.span.start.offset
                && a.span.end.offset == b.span.end.offset
        });
        result
    }

    fn usage_matches_identity_with_view(
        &self,
        view: &ScopeView<'_>,
        identity: &str,
        usage: &IndexedUsage,
        empty: &HashMap<String, String>,
    ) -> bool {
        if !view.usage_visible(usage) {
            return false;
        }
        if identity.starts_with("l:") {
            let method_line = usage.enclosing_method_line.unwrap_or(0);
            let prefix = format!("l:{}:{}:", usage.uri, method_line);
            if !identity.starts_with(&prefix) {
                return false;
            }
        }
        let local_types = self.by_local_types.get(&usage.uri).unwrap_or(empty);
        view.resolve_usage_identity(usage, local_types).as_deref() == Some(identity)
    }

    fn usages_matching_occurrences(
        &self,
        identity: &str,
        occurrences: &[(String, Span)],
    ) -> Vec<IndexedUsage> {
        if occurrences.is_empty() {
            return Vec::new();
        }
        let name = identity.rsplit(':').next().unwrap_or(identity);
        let Some(usages) = self.by_usage.get(name) else {
            return Vec::new();
        };
        let keys: HashSet<(&str, usize, usize)> = occurrences
            .iter()
            .map(|(uri, span)| (uri.as_str(), span.start.offset, span.end.offset))
            .collect();
        let mut result: Vec<IndexedUsage> = usages
            .iter()
            .filter(|usage| {
                keys.contains(&(
                    usage.uri.as_str(),
                    usage.span.start.offset,
                    usage.span.end.offset,
                ))
            })
            .cloned()
            .collect();
        result.sort_by(|a, b| {
            (
                a.uri.as_str(),
                a.span.start.line,
                a.span.start.column,
                a.span.start.offset,
            )
                .cmp(&(
                    b.uri.as_str(),
                    b.span.start.line,
                    b.span.start.column,
                    b.span.start.offset,
                ))
        });
        result.dedup_by(|a, b| {
            a.uri == b.uri
                && a.span.start.offset == b.span.start.offset
                && a.span.end.offset == b.span.end.offset
        });
        result
    }

    /// Override family of a callable identity for call hierarchy:
    /// `m:Class:Member` expands to every class in the same inheritance family
    /// that declares `Member` (root implementation + overrides). `g:Name` is
    /// returned as-is. Call-hierarchy-only: references/rename keep lexical
    /// identities.
    pub fn call_hierarchy_family_identities(&self, identity: &str) -> Vec<String> {
        let scope = self.global_scope();
        self.call_hierarchy_family_identities_in_scope(identity, &scope, PROFILE_BOTH)
    }

    /// Scope/profile-aware variant of `call_hierarchy_family_identities`.
    pub fn call_hierarchy_family_identities_in_scope(
        &self,
        identity: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<String> {
        let view = ScopeView::with_scope(self, scope, profile);
        self.call_hierarchy_family_identities_with_view(&view, identity)
    }

    /// Reusable-view variant of `call_hierarchy_family_identities_in_scope`.
    pub fn call_hierarchy_family_identities_with_view(
        &self,
        view: &ScopeView<'_>,
        identity: &str,
    ) -> Vec<String> {
        let Some(rest) = identity.strip_prefix("m:") else {
            if identity.starts_with("g:") {
                return vec![identity.to_string()];
            }
            return Vec::new();
        };
        let Some((class_name, member)) = rest.split_once(':') else {
            return Vec::new();
        };
        let method_occs = view.lookup(member);
        if method_occs.is_empty() {
            return vec![identity.to_string()];
        }
        let declaring_classes: HashSet<String> = method_occs
            .iter()
            .filter(|occ| occ.symbol.kind == SymbolKind::Method)
            .filter_map(|occ| occ.symbol.parent.clone())
            .collect();
        if declaring_classes.is_empty() {
            return vec![identity.to_string()];
        }
        // Topmost declaring ancestor = root implementation of the family.
        let mut anchor = class_name.to_string();
        let mut current = Some(class_name.to_string());
        let mut guard = 0usize;
        while let Some(class) = current {
            guard += 1;
            if guard > 100 {
                break;
            }
            if declaring_classes.contains(class.as_str()) {
                anchor = class.clone();
            }
            current = view.class_parent(&class);
        }
        let mut result: HashSet<String> = HashSet::new();
        result.insert(identity.to_string());
        let mut classes: HashSet<String> = self.class_parents.keys().cloned().collect();
        for occs in self.by_name.values() {
            for occ in occs {
                if occ.symbol.kind == SymbolKind::Class
                    && occ.symbol.parent.is_none()
                    && view.is_visible(occ)
                {
                    classes.insert(occ.symbol.name.clone());
                }
            }
        }
        for candidate in classes {
            if !declaring_classes.contains(candidate.as_str()) {
                continue;
            }
            let mut is_family = candidate == anchor;
            if !is_family {
                let mut current = view.class_parent(&candidate);
                let mut guard = 0usize;
                while let Some(class) = current {
                    guard += 1;
                    if guard > 100 {
                        break;
                    }
                    if class == anchor {
                        is_family = true;
                        break;
                    }
                    current = view.class_parent(&class);
                }
            }
            if is_family {
                result.insert(format!("m:{}:{}", candidate, member));
            }
        }
        let mut family: Vec<String> = result.into_iter().collect();
        family.sort();
        family
    }

    /// Core declaration selection. `prefer_plain` (used for `super.Method`
    /// calls) ranks plain/non-modded declarations before modded overrides,
    /// then applies the usual module preference tiers. `scope` / `profile`
    /// optionally restrict the visible declarations.
    fn declaration_for_identity_with_preference(
        &self,
        identity: &str,
        preferred_module: Option<&str>,
        prefer_plain: bool,
        scope: Option<&ModuleScope>,
        profile: u8,
    ) -> Option<IndexedSymbol> {
        let dependency_modules: HashSet<String> = preferred_module
            .map(|module| self.transitive_module_dependencies(module))
            .unwrap_or_default();
        let module_tier = |uri: &str| -> u8 {
            let module = self.module_by_uri.get(uri).map(String::as_str);
            if preferred_module.is_some() && module == preferred_module {
                0
            } else if module.is_some_and(|m| dependency_modules.contains(m)) {
                1
            } else {
                2
            }
        };
        let plain_rank = |occ: &IndexedSymbol| -> u8 {
            if !prefer_plain {
                return 0;
            }
            let modded_only = occ.symbol.parent.as_deref().is_some_and(|class| {
                self.class_decl_is_modded_in_profile(class, &occ.uri, profile)
                    && !self.class_decl_is_plain_in_profile(class, &occ.uri, profile)
            });
            if modded_only { 1 } else { 0 }
        };
        let visible = |occ: &IndexedSymbol| -> bool {
            occ.visible_in_profile(profile)
                && scope.is_none_or(|scope| self.uri_visible_in_scope(&occ.uri, scope))
        };
        let mut matches: Vec<&IndexedSymbol> = Vec::new();
        if let Some(rest) = identity.strip_prefix("m:") {
            if let Some((class_name, member)) = rest.split_once(':') {
                for occ in self.lookup(member) {
                    if occ.symbol.parent.as_deref() == Some(class_name)
                        && occ.symbol.kind == SymbolKind::Method
                        && visible(occ)
                    {
                        matches.push(occ);
                    }
                }
            }
        } else if let Some(name) = identity.strip_prefix("g:") {
            for occ in self.lookup(name) {
                if occ.symbol.parent.is_none()
                    && occ.symbol.kind == SymbolKind::Function
                    && visible(occ)
                {
                    matches.push(occ);
                }
            }
        }
        matches.sort_by(|a, b| {
            (
                plain_rank(a),
                module_tier(&a.uri),
                a.uri.as_str(),
                a.symbol.span.start.line,
                a.symbol.span.start.column,
            )
                .cmp(&(
                    plain_rank(b),
                    module_tier(&b.uri),
                    b.uri.as_str(),
                    b.symbol.span.start.line,
                    b.symbol.span.start.column,
                ))
        });
        matches.first().map(|occ| (*occ).clone())
    }

    /// Callable (`Method`/`Function`) declaration for a `m:Class:Name` or
    /// `g:Name` identity, preferring the target module, then its transitive
    /// dependencies, then a deterministic URI order.
    pub fn declaration_for_identity(
        &self,
        identity: &str,
        preferred_module: Option<&str>,
    ) -> Option<IndexedSymbol> {
        self.declaration_for_identity_with_preference(
            identity,
            preferred_module,
            false,
            None,
            PROFILE_BOTH,
        )
    }

    /// Scope/profile-aware variant of `declaration_for_identity`.
    pub fn declaration_for_identity_in_scope(
        &self,
        identity: &str,
        preferred_module: Option<&str>,
        scope: &ModuleScope,
        profile: u8,
    ) -> Option<IndexedSymbol> {
        self.declaration_for_identity_with_preference(
            identity,
            preferred_module,
            false,
            Some(scope),
            profile,
        )
    }

    /// Callable (`Method`/`Function`) declaration starting at `line` (parser
    /// 1-based) in `uri`.
    pub fn callable_declaration_at_line(
        &self,
        uri: &str,
        line: usize,
    ) -> Option<IndexedSymbol> {
        for occs in self.by_name.values() {
            for occ in occs {
                if occ.uri == uri
                    && matches!(
                        occ.symbol.kind,
                        SymbolKind::Method | SymbolKind::Function
                    )
                    && occ.symbol.span.start.line == line
                {
                    return Some(occ.clone());
                }
            }
        }
        None
    }

    /// Scope/profile-aware variant of `callable_declaration_at_line`.
    pub fn callable_declaration_at_line_in_scope(
        &self,
        uri: &str,
        line: usize,
        scope: &ModuleScope,
        profile: u8,
    ) -> Option<IndexedSymbol> {
        for occs in self.by_name.values() {
            for occ in occs {
                if occ.uri == uri
                    && matches!(
                        occ.symbol.kind,
                        SymbolKind::Method | SymbolKind::Function
                    )
                    && occ.symbol.span.start.line == line
                    && self.symbol_visible(occ, scope, profile)
                {
                    return Some(occ.clone());
                }
            }
        }
        None
    }

    /// Incoming calls for `identity`: usages of the override family (root +
    /// overrides, incl. modded) grouped by caller declaration. Caller
    /// declarations are resolved once per `(uri, method_line)` in a single
    /// pass over `by_name`.
    pub fn incoming_calls_for(&self, identity: &str) -> Vec<CallTarget> {
        let scope = self.global_scope();
        self.incoming_calls_for_in_scope(identity, &scope, PROFILE_BOTH)
    }

    /// Scope/profile-aware variant of `incoming_calls_for`.
    pub fn incoming_calls_for_in_scope(
        &self,
        identity: &str,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<CallTarget> {
        let view = ScopeView::with_scope(self, scope, profile);
        let family = self.call_hierarchy_family_identities_with_view(&view, identity);
        let mut by_caller: HashMap<(String, usize), Vec<Span>> = HashMap::new();
        for family_identity in &family {
            for usage in self.usages_for_identity_in_scope_with_view(&view, family_identity) {
                let Some(method_line) = usage.enclosing_method_line else {
                    continue;
                };
                let spans = by_caller.entry((usage.uri, method_line)).or_default();
                if !spans.iter().any(|span| span == &usage.span) {
                    spans.push(usage.span);
                }
            }
        }
        if by_caller.is_empty() {
            return Vec::new();
        }
        let mut declarations: HashMap<(String, usize), IndexedSymbol> = HashMap::new();
        for occs in self.by_name.values() {
            for occ in occs {
                if !matches!(occ.symbol.kind, SymbolKind::Method | SymbolKind::Function) {
                    continue;
                }
                if !view.is_visible(occ) {
                    continue;
                }
                let key = (occ.uri.clone(), occ.symbol.span.start.line);
                if by_caller.contains_key(&key) && !declarations.contains_key(&key) {
                    declarations.insert(key, occ.clone());
                }
            }
        }
        let mut result = Vec::new();
        for ((uri, line), spans) in by_caller {
            let key = (uri, line);
            let Some(decl) = declarations.remove(&key) else {
                continue;
            };
            let Some(caller_identity) = identity_for_callable(&decl.symbol) else {
                continue;
            };
            result.push(CallTarget {
                identity: caller_identity,
                declaration: decl,
                spans,
            });
        }
        finish_call_targets(result)
    }

    /// Outgoing calls from the callable declared at `uri`/`method_line`:
    /// callee declarations grouped per identity with the usage spans in the
    /// caller. Iterates only usage names collected for that method (not the
    /// whole `by_usage` map) and builds the resolve context once per request.
    ///
    /// Limitation: member calls whose receiver is a call chain, literal or
    /// cast result (`GetGame().GetWorkspace().CreateWidgets(...)`,
    /// `TutorialTextWidget.Cast(...)`) have no `object_name` / resolved
    /// identity in the index and therefore do not appear in outgoing call
    /// hierarchy.
    pub fn outgoing_calls_for(
        &self,
        uri: &str,
        method_line: usize,
        preferred_module: Option<&str>,
    ) -> Vec<CallTarget> {
        let scope = self.global_scope();
        self.outgoing_calls_for_in_scope(
            uri,
            method_line,
            preferred_module,
            &scope,
            PROFILE_BOTH,
        )
    }

    /// Scope/profile-aware variant of `outgoing_calls_for`.
    pub fn outgoing_calls_for_in_scope(
        &self,
        uri: &str,
        method_line: usize,
        preferred_module: Option<&str>,
        scope: &ModuleScope,
        profile: u8,
    ) -> Vec<CallTarget> {
        let method_key = (uri.to_string(), method_line);
        let Some(names) = self.usage_names_by_method.get(&method_key) else {
            return Vec::new();
        };
        let view = ScopeView::with_scope(self, scope, profile);
        let empty = HashMap::new();
        let local_types = self.by_local_types.get(uri).unwrap_or(&empty);
        let mut groups: HashMap<String, (Vec<Span>, bool)> = HashMap::new();
        for name in names {
            let Some(usages) = self.by_usage.get(name) else {
                continue;
            };
            for usage in usages {
                if usage.uri != uri || usage.enclosing_method_line != Some(method_line) {
                    continue;
                }
                if !view.usage_visible(usage) {
                    continue;
                }
                if !matches!(usage.role, UsageRole::Bare | UsageRole::MemberMember) {
                    continue;
                }
                let Some(identity) = view.resolve_usage_identity(usage, local_types) else {
                    continue;
                };
                if !identity.starts_with("m:") && !identity.starts_with("g:") {
                    continue;
                }
                let prefer_base = usage.object_name.as_deref() == Some("super");
                let entry = groups
                    .entry(identity)
                    .or_insert_with(|| (Vec::new(), false));
                if prefer_base {
                    entry.1 = true;
                }
                if !entry.0.iter().any(|span| span == &usage.span) {
                    entry.0.push(usage.span.clone());
                }
            }
        }
        let mut result = Vec::new();
        for (identity, (spans, prefer_base)) in groups {
            let Some(declaration) = self.declaration_for_identity_with_preference(
                &identity,
                preferred_module,
                prefer_base,
                Some(scope),
                profile,
            ) else {
                continue;
            };
            result.push(CallTarget {
                identity,
                declaration,
                spans,
            });
        }
        finish_call_targets(result)
    }

    /// Modules that own a duplicate plain class declaration. When this set is
    /// empty, the preferred module never affects the environment, so all
    /// documents can share one cached `GlobalEnvironment`.
    pub fn conflicting_class_modules(&self) -> HashSet<String> {
        let mut modules = HashSet::new();
        for occs in self.by_name.values() {
            let plain_count = occs
                .iter()
                .filter(|o| {
                    o.symbol.kind == SymbolKind::Class
                        && o.symbol.parent.is_none()
                        && !o.symbol.modifiers.iter().any(|m| m == "modded")
                })
                .count();
            if plain_count > 1 {
                for occ in occs.iter().filter(|o| {
                    o.symbol.kind == SymbolKind::Class
                        && o.symbol.parent.is_none()
                        && !o.symbol.modifiers.iter().any(|m| m == "modded")
                }) {
                    if let Some(module) = self.module_by_uri.get(&occ.uri) {
                        modules.insert(module.clone());
                    }
                }
            }
        }
        modules
    }

    /// Cross-file environment for a specific document URI, preferring
    /// declarations from the same module (`config.cpp`) as that document when
    /// two mods define a class with the same name.
    #[allow(dead_code)] // test/tooling API; the LSP uses `environment_for_scope`
    pub fn environment_for_uri(&self, uri: &str) -> GlobalEnvironment {
        let preferred = self.preferred_module_for_uri(uri);
        let scope = self.global_scope();
        let base = self.base_env_for_scope(&scope, PROFILE_BOTH);
        self.environment_overlay(preferred.as_deref(), &scope, PROFILE_BOTH, base)
    }

    /// Shared, immutable environment for the given preferred module over the
    /// full index scope (used by tests/tooling).
    pub fn environment_for_preferred_module(
        &self,
        preferred: Option<&str>,
    ) -> Arc<GlobalEnvironment> {
        let scope = self.global_scope();
        let base = self.base_env_for_scope(&scope, PROFILE_BOTH);
        Arc::new(self.environment_overlay(preferred, &scope, PROFILE_BOTH, base))
    }

    /// Shared, immutable environment restricted to the declarations visible
    /// in `scope` and `profile`. `preferred_module` breaks ties between
    /// duplicate plain classes that are both visible.
    pub fn environment_for_scope(
        &self,
        preferred: Option<&str>,
        scope: &ModuleScope,
        profile: u8,
    ) -> Arc<GlobalEnvironment> {
        let base = self.base_env_for_scope(scope, profile);
        self.environment_overlay_for_scope(preferred, scope, profile, base)
    }

    /// Shared overlay environment for an already-cached dependency base.
    pub fn environment_overlay_for_scope(
        &self,
        preferred: Option<&str>,
        scope: &ModuleScope,
        profile: u8,
        base: Option<Arc<GlobalEnvironment>>,
    ) -> Arc<GlobalEnvironment> {
        Arc::new(self.environment_overlay(preferred, scope, profile, base))
    }

    fn base_env_for_scope(
        &self,
        scope: &ModuleScope,
        profile: u8,
    ) -> Option<Arc<GlobalEnvironment>> {
        if scope.all_dependency_roots && !self.dependency_roots.is_empty() {
            Some(self.environment_base(profile))
        } else {
            None
        }
    }

    /// Dependency-root base environment for `profile`, shared by every scope
    /// overlay (built once per profile and cache generation).
    pub fn environment_base(&self, profile: u8) -> Arc<GlobalEnvironment> {
        if self.dependency_roots.is_empty() {
            return Arc::new(GlobalEnvironment::default());
        }
        Arc::new(self.environment_dependency_base(profile))
    }

    fn transitive_module_dependencies(&self, module: &str) -> HashSet<String> {
        let mut result = HashSet::new();
        let mut stack = vec![module.to_string()];
        let mut guard = 0usize;
        while let Some(current) = stack.pop() {
            guard += 1;
            if guard > 1000 {
                break;
            }
            if let Some(deps) = self.module_dependencies.get(&current) {
                for dep in deps {
                    if result.insert(dep.clone()) {
                        stack.push(dep.clone());
                    }
                }
            }
        }
        result
    }

    fn is_dependency_uri_cached(&self, uri: &str, cache: &mut HashMap<String, bool>) -> bool {
        if let Some(&value) = cache.get(uri) {
            return value;
        }
        let value = self.is_dependency_uri(uri);
        cache.insert(uri.to_string(), value);
        value
    }

    /// Flat environment built from dependency-root occurrences only (one per
    /// profile). Duplicate plain class declarations among dependencies pick
    /// the declaration deterministically by URI (no preferred module).
    fn environment_dependency_base(&self, profile: u8) -> GlobalEnvironment {
        let mut env = GlobalEnvironment::default();
        let mut dependency_cache: HashMap<String, bool> = HashMap::new();
        let mut class_allowed_uris: HashMap<String, HashSet<String>> = HashMap::new();
        let mut chosen_class_uris: HashMap<String, String> = HashMap::new();

        for (name, occs) in &self.by_name {
            let mut class_occs: Vec<&IndexedSymbol> = Vec::new();
            for occ in occs {
                if occ.symbol.kind != SymbolKind::Class || occ.symbol.parent.is_some() {
                    continue;
                }
                if !occ.visible_in_profile(profile) {
                    continue;
                }
                if !self.is_dependency_uri_cached(&occ.uri, &mut dependency_cache) {
                    continue;
                }
                class_occs.push(occ);
            }
            let mut plain: Vec<&IndexedSymbol> = class_occs
                .iter()
                .copied()
                .filter(|o| !o.symbol.modifiers.iter().any(|m| m == "modded"))
                .collect();
            if plain.len() > 1 {
                plain.sort_by(|a, b| {
                    (
                        &a.uri,
                        a.symbol.span.start.line,
                        a.symbol.span.start.column,
                    )
                        .cmp(&(
                            &b.uri,
                            b.symbol.span.start.line,
                            b.symbol.span.start.column,
                        ))
                });
                let chosen = plain[0];
                let mut allowed: HashSet<String> = HashSet::new();
                allowed.insert(chosen.uri.clone());
                for occ in class_occs
                    .iter()
                    .filter(|o| o.symbol.modifiers.iter().any(|m| m == "modded"))
                {
                    allowed.insert(occ.uri.clone());
                }
                class_allowed_uris.insert(name.clone(), allowed);
                chosen_class_uris.insert(name.clone(), chosen.uri.clone());
            }
        }

        for (name, occs) in &self.by_name {
            let mut visible: Vec<&IndexedSymbol> = Vec::new();
            for occ in occs {
                if !occ.visible_in_profile(profile) {
                    continue;
                }
                if !self.is_dependency_uri_cached(&occ.uri, &mut dependency_cache) {
                    continue;
                }
                visible.push(occ);
            }
            if visible.is_empty() {
                continue;
            }
            visible.sort_by(|a, b| {
                (&a.uri, a.symbol.span.start.line, a.symbol.span.start.column).cmp(&(
                    &b.uri,
                    b.symbol.span.start.line,
                    b.symbol.span.start.column,
                ))
            });
            for occ in visible {
                if let Some(parent) = &occ.symbol.parent
                    && matches!(
                        occ.symbol.kind,
                        SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
                    )
                    && let Some(allowed) = class_allowed_uris.get(parent)
                    && !allowed.contains(&occ.uri)
                {
                    continue;
                }
                apply_environment_occurrence(&mut env, name, occ);
            }
        }

        let mut parent_names: Vec<&String> = self.class_ops_by_name.keys().collect();
        for name in self.class_parents.keys() {
            if !self.class_ops_by_name.contains_key(name) {
                parent_names.push(name);
            }
        }
        parent_names.sort();
        parent_names.dedup();
        for name in parent_names {
            if let Some(entries) = self.class_ops_by_name.get(name) {
                let mut visible_entries: Vec<&ClassOpEntry> = entries
                    .iter()
                    .filter(|entry| {
                        profile_matches(entry.profile_mask, profile)
                            && self.is_dependency_uri_cached(&entry.uri, &mut dependency_cache)
                    })
                    .collect();
                if visible_entries.is_empty() {
                    continue;
                }
                visible_entries.sort_by(|a, b| a.uri.cmp(&b.uri));
                let mut effective: Option<Option<String>> = None;
                for entry in visible_entries {
                    match &entry.op {
                        ClassParentOp::Class {
                            extends, is_modded, ..
                        } => {
                            if *is_modded && extends.is_none() {
                                if effective.is_none() {
                                    effective = Some(None);
                                }
                            } else {
                                effective = Some(extends.clone());
                            }
                        }
                        ClassParentOp::Alias { target, .. } => {
                            if effective.is_none() {
                                effective = Some(Some(target.clone()));
                            }
                        }
                    }
                }
                if let Some(parent) = effective {
                    env.class_parents.insert(name.clone(), parent);
                }
            } else if let Some(parent) = self.class_parents.get(name) {
                env.class_parents.insert(name.clone(), parent.clone());
            }
        }
        for (name, chosen_uri) in &chosen_class_uris {
            if let Some(decls) = self.class_decl_parents.get(name) {
                for decl in decls {
                    if decl.uri.as_str() == chosen_uri.as_str()
                        && profile_matches(decl.profiles, profile)
                    {
                        env.class_parents.insert(name.clone(), decl.parent.clone());
                        break;
                    }
                }
            }
        }

        for (name, entries) in &self.template_params_by_name {
            let mut visible_entries: Vec<&(String, Vec<String>, u8)> = entries
                .iter()
                .filter(|entry| {
                    profile_matches(entry.2, profile)
                        && self.is_dependency_uri_cached(&entry.0, &mut dependency_cache)
                })
                .collect();
            if !visible_entries.is_empty() {
                visible_entries.sort_by(|a, b| a.0.cmp(&b.0));
                if let Some((_, params, _)) = visible_entries.last() {
                    env.class_template_params
                        .insert(name.clone(), params.clone());
                }
            }
        }
        for (name, params) in &self.class_template_params {
            if !self.template_params_by_name.contains_key(name) {
                env.class_template_params
                    .insert(name.clone(), params.clone());
            }
        }
        for (name, entries) in &self.type_aliases_by_name {
            let mut visible_entries: Vec<&(String, TypeRef, u8)> = entries
                .iter()
                .filter(|entry| {
                    profile_matches(entry.2, profile)
                        && self.is_dependency_uri_cached(&entry.0, &mut dependency_cache)
                })
                .collect();
            if !visible_entries.is_empty() {
                visible_entries.sort_by(|a, b| a.0.cmp(&b.0));
                if let Some((_, ty, _)) = visible_entries.last() {
                    env.type_aliases.insert(name.clone(), ty.clone());
                }
            }
        }
        for (name, ty) in &self.type_aliases {
            if !self.type_aliases_by_name.contains_key(name) {
                env.type_aliases.insert(name.clone(), ty.clone());
            }
        }
        env
    }

    /// Overlay environment holding only non-dependency occurrences visible in
    /// `scope`/`profile`, layered over an optional dependency base.
    fn environment_overlay(
        &self,
        preferred_module: Option<&str>,
        scope: &ModuleScope,
        profile: u8,
        base: Option<Arc<GlobalEnvironment>>,
    ) -> GlobalEnvironment {
        let mut env = GlobalEnvironment::default();
        env.base = base;
        if self.project_occurrences_by_name.is_empty() {
            return env;
        }
        let dependency_modules: HashSet<String> = preferred_module
            .map(|module| self.transitive_module_dependencies(module))
            .unwrap_or_default();
        let mut visibility: HashMap<String, bool> = HashMap::new();
        let mut dependency_cache: HashMap<String, bool> = HashMap::new();

        let mut names: Vec<&String> = self.project_occurrences_by_name.keys().collect();
        names.sort();
        let mut visible_project: Vec<(&str, Vec<&IndexedSymbol>)> = Vec::new();
        let mut touched_classes: HashSet<String> = HashSet::new();
        for name in names {
            let Some(occs) = self.project_occurrences_by_name.get(name) else {
                continue;
            };
            let mut visible: Vec<&IndexedSymbol> = Vec::new();
            for occ in occs {
                if !occ.visible_in_profile(profile) {
                    continue;
                }
                if !self.uri_visible_cached(&occ.uri, scope, &mut visibility) {
                    continue;
                }
                visible.push(occ);
            }
            if visible.is_empty() {
                continue;
            }
            for occ in &visible {
                match &occ.symbol.parent {
                    Some(parent) => {
                        touched_classes.insert(parent.clone());
                    }
                    None if matches!(occ.symbol.kind, SymbolKind::Class | SymbolKind::Enum) => {
                        touched_classes.insert(name.clone());
                    }
                    None => {}
                }
            }
            visible_project.push((name.as_str(), visible));
        }

        let mut class_allowed_uris: HashMap<String, HashSet<String>> = HashMap::new();
        let mut chosen_class_uris: HashMap<String, String> = HashMap::new();
        let mut masked_classes: HashSet<String> = HashSet::new();
        let has_base = env.base.is_some();
        let mut touched_sorted: Vec<&String> = touched_classes.iter().collect();
        touched_sorted.sort();
        for class_name in touched_sorted {
            let mut class_occs: Vec<&IndexedSymbol> = Vec::new();
            for occ in self.lookup(class_name) {
                if occ.symbol.kind != SymbolKind::Class || occ.symbol.parent.is_some() {
                    continue;
                }
                if !occ.visible_in_profile(profile) {
                    continue;
                }
                if !self.uri_visible_cached(&occ.uri, scope, &mut visibility) {
                    continue;
                }
                class_occs.push(occ);
            }
            let mut plain: Vec<&IndexedSymbol> = class_occs
                .iter()
                .copied()
                .filter(|o| !o.symbol.modifiers.iter().any(|m| m == "modded"))
                .collect();
            if plain.len() <= 1 {
                continue;
            }
            let module_tier = |occ: &IndexedSymbol| -> u8 {
                let module = self.module_by_uri.get(&occ.uri).map(String::as_str);
                if preferred_module.is_some() && module == preferred_module {
                    0
                } else if module.is_some_and(|m| dependency_modules.contains(m)) {
                    1
                } else {
                    2
                }
            };
            plain.sort_by(|a, b| {
                (
                    module_tier(*a),
                    &a.uri,
                    a.symbol.span.start.line,
                    a.symbol.span.start.column,
                )
                    .cmp(&(
                        module_tier(*b),
                        &b.uri,
                        b.symbol.span.start.line,
                        b.symbol.span.start.column,
                    ))
            });
            let chosen = plain[0];
            let mut allowed: HashSet<String> = HashSet::new();
            allowed.insert(chosen.uri.clone());
            for occ in class_occs
                .iter()
                .filter(|o| o.symbol.modifiers.iter().any(|m| m == "modded"))
            {
                allowed.insert(occ.uri.clone());
            }
            if has_base
                && !self.is_dependency_uri_cached(&chosen.uri, &mut dependency_cache)
            {
                for candidate in &plain {
                    if self.is_dependency_uri_cached(&candidate.uri, &mut dependency_cache) {
                        masked_classes.insert(class_name.clone());
                        break;
                    }
                }
            }
            class_allowed_uris.insert(class_name.clone(), allowed);
            chosen_class_uris.insert(class_name.clone(), chosen.uri.clone());
        }
        if !masked_classes.is_empty() {
            // A project plain class shadowed a dependency plain class, but
            // visible dependency `modded class X` declarations remain allowed
            // (full-oracle `class_allowed_uris` is URI-based). Fold their
            // member occurrences into the overlay so accessors, which ignore
            // the masked base class, still see them.
            let mut merged: HashMap<&str, Vec<&IndexedSymbol>> = HashMap::new();
            for (name, occs) in visible_project.drain(..) {
                merged.insert(name, occs);
            }
            for (name, occs) in &self.by_name {
                for occ in occs {
                    let Some(parent) = occ.symbol.parent.as_ref() else {
                        continue;
                    };
                    if !masked_classes.contains(parent) {
                        continue;
                    }
                    let Some(allowed) = class_allowed_uris.get(parent) else {
                        continue;
                    };
                    if !allowed.contains(&occ.uri) {
                        continue;
                    }
                    if !occ.visible_in_profile(profile) {
                        continue;
                    }
                    if !self.is_dependency_uri_cached(&occ.uri, &mut dependency_cache) {
                        continue;
                    }
                    if !self.uri_visible_cached(&occ.uri, scope, &mut visibility) {
                        continue;
                    }
                    merged.entry(name.as_str()).or_default().push(occ);
                }
            }
            visible_project = merged.into_iter().collect();
            visible_project.sort_by(|a, b| a.0.cmp(b.0));
        }
        env.masked_classes = masked_classes;

        for (name, visible) in &mut visible_project {
            visible.sort_by(|a, b| {
                (&a.uri, a.symbol.span.start.line, a.symbol.span.start.column)
                    .cmp(&(
                        &b.uri,
                        b.symbol.span.start.line,
                        b.symbol.span.start.column,
                    ))
            });
            for occ in visible.iter().copied() {
                if let Some(parent) = &occ.symbol.parent
                    && matches!(
                        occ.symbol.kind,
                        SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
                    )
                    && let Some(allowed) = class_allowed_uris.get(parent)
                    && !allowed.contains(&occ.uri)
                {
                    continue;
                }
                apply_environment_occurrence(&mut env, *name, occ);
            }
        }

        let mut touched_sorted: Vec<&String> = touched_classes.iter().collect();
        touched_sorted.sort();
        for class_name in touched_sorted {
            if let Some(parent) =
                self.class_parent_entry_in_scope(class_name, scope, profile, &mut visibility)
            {
                env.class_parents.insert(class_name.clone(), parent);
            }
        }
        for (name, chosen_uri) in &chosen_class_uris {
            if let Some(parent) = self.class_decl_parent_for_uri_in_scope(
                name,
                chosen_uri,
                scope,
                profile,
                &mut visibility,
            ) {
                env.class_parents.insert(name.clone(), parent);
            }
        }

        for (name, _) in &visible_project {
            let name = *name;
            if let Some(entries) = self.template_params_by_name.get(name) {
                let mut visible_entries: Vec<&(String, Vec<String>, u8)> = entries
                    .iter()
                    .filter(|entry| {
                        profile_matches(entry.2, profile)
                            && self.uri_visible_cached(entry.0.as_str(), scope, &mut visibility)
                    })
                    .collect();
                if !visible_entries.is_empty() {
                    visible_entries.sort_by(|a, b| a.0.cmp(&b.0));
                    if let Some((_, params, _)) = visible_entries.last() {
                        env.class_template_params
                            .insert(name.to_string(), params.clone());
                    }
                }
            }
            if let Some(entries) = self.type_aliases_by_name.get(name) {
                let mut visible_entries: Vec<&(String, TypeRef, u8)> = entries
                    .iter()
                    .filter(|entry| {
                        profile_matches(entry.2, profile)
                            && self.uri_visible_cached(entry.0.as_str(), scope, &mut visibility)
                    })
                    .collect();
                if !visible_entries.is_empty() {
                    visible_entries.sort_by(|a, b| a.0.cmp(&b.0));
                    if let Some((_, ty, _)) = visible_entries.last() {
                        env.type_aliases.insert(name.to_string(), ty.clone());
                    }
                }
            }
        }
        if env.base.is_none() {
            for (name, params) in &self.class_template_params {
                if !self.template_params_by_name.contains_key(name) {
                    env.class_template_params
                        .insert(name.clone(), params.clone());
                }
            }
            for (name, ty) in &self.type_aliases {
                if !self.type_aliases_by_name.contains_key(name) {
                    env.type_aliases.insert(name.clone(), ty.clone());
                }
            }
        }

        let base_arc = env.base.clone();
        if !env.masked_classes.is_empty()
            && let Some(base) = base_arc
        {
            let mut surviving: HashSet<String> = env.all_members.clone();
            for (class_name, members) in &base.class_members {
                if env.masked_classes.contains(class_name) {
                    continue;
                }
                surviving.extend(members.iter().cloned());
            }
            for member in &base.all_members {
                if !surviving.contains(member) {
                    env.excluded_all_members.insert(member.clone());
                }
            }
        }
        env
    }

    /// Legacy flat environment builder over all visible occurrences. Kept as
    /// the equivalence test oracle for the layered base/overlay builder.
    #[cfg(test)]
    fn environment_with_scope_full(
        &self,
        preferred_module: Option<&str>,
        scope: &ModuleScope,
        profile: u8,
    ) -> GlobalEnvironment {
        let dependency_modules: HashSet<String> = preferred_module
            .map(|module| self.transitive_module_dependencies(module))
            .unwrap_or_default();
        let mut visibility: HashMap<String, bool> = HashMap::new();
        let mut env = GlobalEnvironment::default();
        let mut names: Vec<&String> = self.by_name.keys().collect();
        names.sort();

        // Conflicting plain class declarations with the same name (e.g. two
        // mods in a monorepo): among the declarations visible in `scope` and
        // `profile`, choose the one from the preferred module (or
        // deterministically by URI), and only let its file and visible
        // `modded class` extensions contribute members.
        let mut class_allowed_uris: HashMap<String, HashSet<String>> = HashMap::new();
        let mut chosen_class_uris: HashMap<String, String> = HashMap::new();
        for name in &names {
            let occs = &self.by_name[*name];
            let class_occs: Vec<&IndexedSymbol> = occs
                .iter()
                .filter(|o| {
                    o.symbol.kind == SymbolKind::Class
                        && o.symbol.parent.is_none()
                        && o.visible_in_profile(profile)
                        && self.uri_visible_cached(&o.uri, scope, &mut visibility)
                })
                .collect();
            if class_occs.is_empty() {
                continue;
            }
            let mut plain: Vec<&IndexedSymbol> = class_occs
                .iter()
                .copied()
                .filter(|o| !o.symbol.modifiers.iter().any(|m| m == "modded"))
                .collect();
            if plain.len() > 1 {
                let module_tier = |occ: &IndexedSymbol| -> u8 {
                    let module = self.module_by_uri.get(&occ.uri).map(String::as_str);
                    if preferred_module.is_some() && module == preferred_module {
                        0
                    } else if module.is_some_and(|m| dependency_modules.contains(m)) {
                        1
                    } else {
                        2
                    }
                };
                plain.sort_by(|a, b| {
                    (
                        module_tier(a),
                        &a.uri,
                        a.symbol.span.start.line,
                        a.symbol.span.start.column,
                    )
                        .cmp(&(
                            module_tier(b),
                            &b.uri,
                            b.symbol.span.start.line,
                            b.symbol.span.start.column,
                        ))
                });
                let chosen = plain[0];
                let mut allowed: HashSet<String> = HashSet::new();
                allowed.insert(chosen.uri.clone());
                for o in class_occs
                    .iter()
                    .filter(|o| o.symbol.modifiers.iter().any(|m| m == "modded"))
                {
                    allowed.insert(o.uri.clone());
                }
                class_allowed_uris.insert((*name).clone(), allowed);
                chosen_class_uris.insert((*name).clone(), chosen.uri.clone());
            }
        }

        for name in names {
            let occs = &self.by_name[name];
            let mut sorted_occs: Vec<&IndexedSymbol> = occs
                .iter()
                .filter(|occ| {
                    occ.visible_in_profile(profile)
                        && self.uri_visible_cached(&occ.uri, scope, &mut visibility)
                })
                .collect();
            sorted_occs.sort_by(|a, b| {
                (&a.uri, a.symbol.span.start.line, a.symbol.span.start.column)
                    .cmp(&(&b.uri, b.symbol.span.start.line, b.symbol.span.start.column))
            });
            for occ in sorted_occs {
                if let Some(parent) = &occ.symbol.parent
                    && matches!(
                        occ.symbol.kind,
                        SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
                    )
                    && let Some(allowed) = class_allowed_uris.get(parent)
                    && !allowed.contains(&occ.uri)
                {
                    continue;
                }
                match &occ.symbol.parent {
                    None => {
                        env.globals.insert(name.clone());
                        if matches!(occ.symbol.kind, SymbolKind::Class | SymbolKind::Enum) {
                            env.types.insert(name.clone());
                        }
                        if occ.symbol.kind == SymbolKind::Function {
                            if env.global_function_params.contains_key(name)
                                || env.global_function_types.contains_key(name)
                            {
                                env.ambiguous_functions.insert(name.clone());
                                env.global_function_params.remove(name);
                                env.global_function_types.remove(name);
                            } else {
                                if let Some(t) = &occ.symbol.type_ref {
                                    env.global_function_types.insert(name.clone(), t.clone());
                                }
                                env.global_function_params
                                    .insert(name.clone(), occ.symbol.parameters.clone());
                            }
                        }
                    }
                    Some(parent) => {
                        let member_name = if occ.symbol.kind == SymbolKind::EnumVariant {
                            name.strip_prefix(&format!("{}.", parent))
                                .unwrap_or(name.as_str())
                                .to_string()
                        } else {
                            name.clone()
                        };
                        env.class_members
                            .entry(parent.clone())
                            .or_default()
                            .insert(member_name.clone());
                        env.all_members.insert(member_name.clone());
                        if matches!(
                            occ.symbol.kind,
                            SymbolKind::Field | SymbolKind::Method | SymbolKind::EnumVariant
                        ) && let Some(t) = &occ.symbol.type_ref
                        {
                            env.class_member_types
                                .entry(parent.clone())
                                .or_default()
                                .insert(member_name.clone(), t.clone());
                        }
                        if occ.symbol.kind == SymbolKind::Method {
                            let overloaded = env
                                .class_member_params
                                .get(parent)
                                .is_some_and(|m| m.contains_key(&member_name));
                            if overloaded {
                                env.ambiguous_members
                                    .insert((parent.clone(), member_name.clone()));
                                if let Some(methods) = env.class_member_params.get_mut(parent) {
                                    methods.remove(&member_name);
                                }
                            } else {
                                env.class_member_params
                                    .entry(parent.clone())
                                    .or_default()
                                    .insert(member_name, occ.symbol.parameters.clone());
                            }
                        }
                    }
                }
            }
        }

        let mut class_parents: HashMap<String, Option<String>> = HashMap::new();
        let mut parent_names: Vec<&String> = self.class_parents.keys().collect();
        for name in self.class_ops_by_name.keys() {
            if !self.class_parents.contains_key(name) {
                parent_names.push(name);
            }
        }
        parent_names.sort();
        parent_names.dedup();
        for name in parent_names {
            if let Some(parent) =
                self.class_parent_entry_in_scope(name, scope, profile, &mut visibility)
            {
                class_parents.insert(name.clone(), parent);
            }
        }
        env.class_parents = class_parents;
        for (name, chosen_uri) in &chosen_class_uris {
            if let Some(parent) = self.class_decl_parent_for_uri_in_scope(
                name,
                chosen_uri,
                scope,
                profile,
                &mut visibility,
            ) {
                env.class_parents.insert(name.clone(), parent);
            }
        }

        let mut template_params = self.class_template_params.clone();
        for (name, entries) in &self.template_params_by_name {
            let mut visible_entries: Vec<&(String, Vec<String>, u8)> = entries
                .iter()
                .filter(|entry| {
                    profile_matches(entry.2, profile)
                        && self.uri_visible_cached(entry.0.as_str(), scope, &mut visibility)
                })
                .collect();
            visible_entries.sort_by(|a, b| a.0.cmp(&b.0));
            match visible_entries.last() {
                Some((_, params, _)) => {
                    template_params.insert(name.clone(), params.clone());
                }
                None => {
                    template_params.remove(name);
                }
            }
        }
        env.class_template_params = template_params;

        let mut type_aliases = self.type_aliases.clone();
        for (name, entries) in &self.type_aliases_by_name {
            let mut visible_entries: Vec<&(String, TypeRef, u8)> = entries
                .iter()
                .filter(|entry| {
                    profile_matches(entry.2, profile)
                        && self.uri_visible_cached(entry.0.as_str(), scope, &mut visibility)
                })
                .collect();
            visible_entries.sort_by(|a, b| a.0.cmp(&b.0));
            match visible_entries.last() {
                Some((_, ty, _)) => {
                    type_aliases.insert(name.clone(), ty.clone());
                }
                None => {
                    type_aliases.remove(name);
                }
            }
        }
        env.type_aliases = type_aliases;
        env
    }

    /// Build the resolve context: precomputed member/global/type/field maps
    /// derived from `by_name`, so per-usage resolution is O(chain depth) with
    /// O(1) lookups instead of scanning every occurrence of a name.
    fn build_resolve_context(&self) -> ResolveContext {
        let scope = self.global_scope();
        self.build_resolve_context_in_scope(&scope, PROFILE_BOTH)
    }

    /// Scope/profile-aware resolve context: only declarations visible in
    /// `scope` and `profile` contribute members/globals/parents.
    fn build_resolve_context_in_scope(
        &self,
        scope: &ModuleScope,
        profile: u8,
    ) -> ResolveContext {
        let mut visibility: HashMap<String, bool> = HashMap::new();
        let mut class_members: HashMap<String, HashSet<String>> = HashMap::new();
        let mut globals: HashSet<String> = HashSet::new();
        let mut types: HashSet<String> = HashSet::new();
        let mut class_field_types: HashMap<String, HashMap<String, String>> = HashMap::new();
        for (name, occs) in &self.by_name {
            for occ in occs {
                if !occ.visible_in_profile(profile) {
                    continue;
                }
                if !self.uri_visible_cached(&occ.uri, scope, &mut visibility) {
                    continue;
                }
                match &occ.symbol.parent {
                    Some(parent) => match occ.symbol.kind {
                        SymbolKind::EnumVariant => {
                            // Indexed as "Enum.Variant"; register the bare name.
                            let bare = name
                                .strip_prefix(&format!("{}.", parent))
                                .unwrap_or(name.as_str())
                                .to_string();
                            class_members.entry(parent.clone()).or_default().insert(bare);
                        }
                        SymbolKind::Field | SymbolKind::Method => {
                            class_members
                                .entry(parent.clone())
                                .or_default()
                                .insert(name.clone());
                        }
                        _ => {}
                    },
                    None => match occ.symbol.kind {
                        SymbolKind::Class | SymbolKind::Enum => {
                            globals.insert(name.clone());
                            types.insert(name.clone());
                        }
                        SymbolKind::Function | SymbolKind::Variable => {
                            globals.insert(name.clone());
                        }
                        _ => {}
                    },
                }
                if let Some(parent) = &occ.symbol.parent
                    && matches!(occ.symbol.kind, SymbolKind::Field | SymbolKind::Variable)
                    && let Some(t) = &occ.symbol.type_ref
                {
                    class_field_types
                        .entry(parent.clone())
                        .or_default()
                        .insert(name.clone(), type_ref_base_name(t));
                }
            }
        }
        let mut class_parents: HashMap<String, Option<String>> = HashMap::new();
        let mut parent_names: Vec<&String> = self.class_ops_by_name.keys().collect();
        parent_names.sort();
        for name in parent_names {
            if let Some(parent) =
                self.class_parent_entry_in_scope(name, scope, profile, &mut visibility)
            {
                class_parents.insert(name.clone(), parent);
            }
        }
        ResolveContext {
            class_members,
            globals,
            types,
            class_field_types,
            class_parents,
        }
    }

    /// Compute the canonical identity for one usage (public entry point; builds
    /// the resolve context over the whole index and both profiles).
    pub fn resolve_usage_identity(
        &self,
        usage: &IndexedUsage,
        local_types: &HashMap<String, String>,
    ) -> Option<String> {
        let ctx = self.build_resolve_context();
        self.resolve_usage_identity_ctx(usage, local_types, &ctx, PROFILE_BOTH)
    }

    fn resolve_usage_identity_ctx(
        &self,
        usage: &IndexedUsage,
        local_types: &HashMap<String, String>,
        ctx: &ResolveContext,
        profile: u8,
    ) -> Option<String> {
        match usage.role {
            UsageRole::Type => {
                if is_primitive_type(&usage.name) {
                    None
                } else {
                    Some(format!("g:{}", usage.name))
                }
            }
            UsageRole::Bare | UsageRole::MemberObject => self.resolve_bare_identity(usage, ctx),
            UsageRole::MemberMember => {
                self.resolve_member_identity(usage, local_types, ctx, profile)
            }
        }
    }

    /// Bare / object identifier: local scope → member of enclosing class →
    /// global → local fallback. Locals/parameters are checked before class
    /// members so a local shadowing a field keeps its own identity (important
    /// for scope-aware find-references and rename).
    fn resolve_bare_identity(&self, usage: &IndexedUsage, ctx: &ResolveContext) -> Option<String> {
        let method_line = usage.enclosing_method_line.unwrap_or(0);
        if self
            .local_scope_names
            .get(&(usage.uri.clone(), method_line))
            .is_some_and(|names| names.contains(&usage.name))
        {
            return Some(format!("l:{}:{}:{}", usage.uri, method_line, usage.name));
        }
        if let Some(class) = &usage.enclosing_class {
            if let Some(declaring) = self.find_declaring_class(class, &usage.name, ctx) {
                return Some(format!("m:{}:{}", declaring, usage.name));
            }
        }
        if ctx.globals.contains(&usage.name) {
            return Some(format!("g:{}", usage.name));
        }
        Some(format!("l:{}:{}:{}", usage.uri, method_line, usage.name))
    }

    /// Member access: resolve the object's type, then find the member's
    /// declaring class in that type's ancestry.
    fn resolve_member_identity(
        &self,
        usage: &IndexedUsage,
        local_types: &HashMap<String, String>,
        ctx: &ResolveContext,
        profile: u8,
    ) -> Option<String> {
        let object = usage.object_name.as_deref()?;
        let object_type = self.resolve_object_type(object, usage, local_types, ctx, profile)?;
        let declaring = self.find_declaring_class(&object_type, &usage.name, ctx)?;
        Some(format!("m:{}:{}", declaring, usage.name))
    }

    /// Resolve the type of a member-access object: a class/enum name, a local
    /// variable/parameter type, or a field of the enclosing class/ancestors.
    fn resolve_object_type(
        &self,
        object: &str,
        usage: &IndexedUsage,
        local_types: &HashMap<String, String>,
        ctx: &ResolveContext,
        profile: u8,
    ) -> Option<String> {
        // Chained field access (`objective.ToComplete.Quantity`): resolve the
        // head identifier, then walk each `.field` through known field types.
        if let Some((head, rest)) = object.split_once('.') {
            let mut current =
                self.resolve_object_type(head, usage, local_types, ctx, profile)?;
            for segment in rest.split('.') {
                current = self.find_field_type(&current, segment, ctx)?;
            }
            return Some(current);
        }
        if object == "this" {
            return usage.enclosing_class.clone();
        }
        if object == "super" {
            let enclosing = usage.enclosing_class.as_ref()?;
            // In a `modded class X` declared in the same file, `super` refers
            // to the origin class X (or to its explicit `extends` parent when
            // present), not to the base class's parent. Only match a modded
            // declaration in the usage's own URI: the same class name may have
            // multiple declarations (base + modded in different modules).
            let is_modded_here =
                self.class_decl_is_modded_in_profile(enclosing, &usage.uri, profile);
            if is_modded_here {
                let explicit_parent = self
                    .class_decl_parent_in_uri_profile(enclosing, &usage.uri, profile)
                    .flatten();
                return Some(explicit_parent.unwrap_or_else(|| enclosing.clone()));
            }
            return ctx.class_parents.get(enclosing).cloned().flatten();
        }
        if ctx.class_parents.contains_key(object) || ctx.types.contains(object) {
            return Some(object.to_string());
        }
        // Local/parameter types are scoped by enclosing method line to avoid
        // same-named locals in another method overwriting the type.
        let method_line = usage.enclosing_method_line.unwrap_or(0);
        let scoped_key = format!("{}:{}", method_line, object);
        if let Some(t) = local_types
            .get(&scoped_key)
            .or_else(|| local_types.get(object))
        {
            return Some(t.clone());
        }
        if let Some(class) = &usage.enclosing_class {
            if let Some(t) = self.find_field_type(class, object, ctx) {
                return Some(t);
            }
        }
        None
    }

    /// Find the nearest ancestor of `class` that declares a member `name`
    /// (field, method, or enum variant); return that declaring class/enum.
    fn find_declaring_class(
        &self,
        class: &str,
        name: &str,
        ctx: &ResolveContext,
    ) -> Option<String> {
        let mut current = Some(class.to_string());
        let mut guard = 0;
        while let Some(c) = current {
            if ctx.class_members.get(&c).is_some_and(|m| m.contains(name)) {
                return Some(c);
            }
            current = ctx.class_parents.get(&c).cloned().flatten();
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        // Every Enforce class implicitly derives from `Class` (Cast/CastTo/
        // ToString etc), which is not present in `class_parents`. Fall back to
        // the implicit root only if the member is not declared in the explicit
        // ancestry (an explicit override takes priority).
        if class != "Class"
            && ctx
                .class_members
                .get("Class")
                .is_some_and(|members| members.contains(name))
        {
            return Some("Class".to_string());
        }
        None
    }

    /// Find the type of a field `name` declared in `class` or its ancestors.
    fn find_field_type(&self, class: &str, name: &str, ctx: &ResolveContext) -> Option<String> {
        let mut current = Some(class.to_string());
        let mut guard = 0;
        while let Some(c) = current {
            if let Some(t) = ctx.class_field_types.get(&c).and_then(|f| f.get(name)) {
                return Some(t.clone());
            }
            current = ctx.class_parents.get(&c).cloned().flatten();
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        None
    }
}

/// Small FNV-1a hash used for per-file environment signatures.
struct EnvHash(u64);

impl EnvHash {
    fn new() -> Self {
        EnvHash(0xcbf29ce484222325)
    }
    fn bytes(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= *b as u64;
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
    fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }
    fn usize(&mut self, v: usize) {
        self.bytes(&(v as u64).to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.usize(s.len());
        self.bytes(s.as_bytes());
    }
    fn opt_str(&mut self, s: &Option<String>) {
        match s {
            Some(v) => {
                self.u8(1);
                self.str(v);
            }
            None => self.u8(0),
        }
    }
    fn type_ref(&mut self, t: &TypeRef) {
        match t {
            TypeRef::Primitive(n) => {
                self.u8(0);
                self.str(n);
            }
            TypeRef::Class(n) => {
                self.u8(1);
                self.str(n);
            }
            TypeRef::Template(n, args) => {
                self.u8(2);
                self.str(n);
                self.usize(args.len());
                for a in args {
                    self.type_ref(a);
                }
            }
            TypeRef::Array(inner, size) => {
                self.u8(3);
                self.type_ref(inner);
                match size {
                    Some(n) => {
                        self.u8(1);
                        self.usize(*n);
                    }
                    None => self.u8(0),
                }
            }
            TypeRef::Auto => self.u8(4),
        }
    }
}

/// Hash only the parts of a file's data that can affect `GlobalEnvironment`
/// (declarations, member/parameter types, class parents, module key). Body
/// edits and line shifts do not change the environment. Class declaration
/// positions are intentionally ignored: different files are separated by URI
/// and within one file member changes are already part of the signature, so
/// shifting a class down by adding lines above it must not invalidate the env
/// cache.
fn file_env_signature(data: &FileIndexData) -> u64 {
    let mut h = EnvHash::new();
    h.opt_str(&data.module);
    h.usize(data.symbols.len());
    for (idx, s) in data.symbols.iter().enumerate() {
        h.str(&s.name);
        h.u8(symbol_kind_rank(&s.kind));
        h.opt_str(&s.parent);
        h.u8(data.symbol_profiles.get(idx).copied().unwrap_or(PROFILE_BOTH));
        h.u8(s.modifiers.len() as u8);
        for m in &s.modifiers {
            h.str(m);
        }
        match &s.type_ref {
            Some(t) => {
                h.u8(1);
                h.type_ref(t);
            }
            None => h.u8(0),
        }
        h.usize(s.parameters.len());
        for p in &s.parameters {
            h.usize(p.modifiers.len());
            for m in &p.modifiers {
                h.str(m);
            }
            h.str(&p.name);
            h.type_ref(&p.type_ref);
        }
    }
    h.usize(data.class_parent_ops.len());
    for (idx, op) in data.class_parent_ops.iter().enumerate() {
        h.u8(data.class_parent_profiles.get(idx).copied().unwrap_or(PROFILE_BOTH));
        match op {
            ClassParentOp::Class {
                name,
                extends,
                is_modded,
            } => {
                h.u8(0);
                h.str(name);
                h.opt_str(extends);
                h.u8(*is_modded as u8);
            }
            ClassParentOp::Alias { name, target } => {
                h.u8(1);
                h.str(name);
                h.str(target);
            }
        }
    }
    h.usize(data.class_decl_parents.len());
    for (idx, (name, extends)) in data.class_decl_parents.iter().enumerate() {
        h.str(name);
        h.opt_str(extends);
        h.u8(data.class_decl_parent_masks.get(idx).copied().unwrap_or(PROFILE_BOTH));
    }
    h.usize(data.class_template_params.len());
    for (idx, (name, params)) in data.class_template_params.iter().enumerate() {
        h.u8(data.class_template_profiles.get(idx).copied().unwrap_or(PROFILE_BOTH));
        h.str(name);
        h.usize(params.len());
        for param in params {
            h.str(param);
        }
    }
    h.usize(data.type_aliases.len());
    for (idx, (name, ty)) in data.type_aliases.iter().enumerate() {
        h.u8(data.type_alias_profiles.get(idx).copied().unwrap_or(PROFILE_BOTH));
        h.str(name);
        h.type_ref(ty);
    }
    h.0
}

/// Per-file parsed/indexed data, collected in a worker thread and merged into
/// the final `SymbolIndex` in deterministic path order.
#[derive(Clone)]
pub(crate) struct LocalDef {
    pub(crate) name: String,
    pub(crate) span: Span,
    pub(crate) method_line: usize,
}

#[derive(Default, Clone)]
pub(crate) struct FileIndexData {
    pub(crate) uri: String,
    pub(crate) module: Option<String>,
    pub(crate) symbols: Vec<Symbol>,
    /// Profile visibility mask parallel to `symbols`.
    pub(crate) symbol_profiles: Vec<u8>,
    pub(crate) class_parent_ops: Vec<ClassParentOp>,
    /// Profile visibility mask parallel to `class_parent_ops`.
    pub(crate) class_parent_profiles: Vec<u8>,
    /// `(class name, extends)` declarations in source order.
    pub(crate) class_decl_parents: Vec<(String, Option<String>)>,
    /// Profile visibility mask parallel to `class_decl_parents`.
    pub(crate) class_decl_parent_masks: Vec<u8>,
    /// `(class name, template parameter names)` for generic classes.
    pub(crate) class_template_params: Vec<(String, Vec<String>)>,
    /// Profile visibility mask parallel to `class_template_params`.
    pub(crate) class_template_profiles: Vec<u8>,
    /// `(alias name, underlying type)` from `typedef`.
    pub(crate) type_aliases: Vec<(String, TypeRef)>,
    /// Profile visibility mask parallel to `type_aliases`.
    pub(crate) type_alias_profiles: Vec<u8>,
    pub(crate) usages: Vec<IndexedUsage>,
    /// Profile visibility mask parallel to `usages`.
    pub(crate) usage_profiles: Vec<u8>,
    pub(crate) local_types: HashMap<String, String>,
    /// `(symbol name, full span start, full span end, name_span)` for declarations.
    pub(crate) symbol_name_spans: Vec<(String, usize, usize, Span)>,
    /// Local variable / parameter declarations with exact name spans.
    pub(crate) local_defs: Vec<LocalDef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClassParentOp {
    /// `class X : Parent` / `modded class X ...`.
    Class {
        name: String,
        extends: Option<String>,
        is_modded: bool,
    },
    /// `typedef Target Alias`.
    Alias { name: String, target: String },
}

#[derive(Default)]
struct FileStat {
    path: String,
    bytes: usize,
    lines: usize,
    parse_attempts: usize,
    parse_ok: usize,
    parse_fail: usize,
    lex_ms: f64,
    parse_ms: f64,
    collect_ms: f64,
    no_directives: bool,
    skipped_parses: usize,
    directive_scan_skipped: usize,
    read_error: bool,
    is_dependency: bool,
}

struct ParsedFile {
    data: Option<FileIndexData>,
    stat: FileStat,
}

impl FileIndexData {
    /// Keep all parallel profile-mask vectors aligned with their data vectors
    /// (fills missing entries with `PROFILE_BOTH`).
    fn ensure_mask_lengths(&mut self) {
        self.symbol_profiles.resize(self.symbols.len(), PROFILE_BOTH);
        self.usage_profiles.resize(self.usages.len(), PROFILE_BOTH);
        self.class_parent_profiles.resize(self.class_parent_ops.len(), PROFILE_BOTH);
        self.class_decl_parent_masks.resize(self.class_decl_parents.len(), PROFILE_BOTH);
        self.class_template_profiles
            .resize(self.class_template_params.len(), PROFILE_BOTH);
        self.type_alias_profiles
            .resize(self.type_aliases.len(), PROFILE_BOTH);
    }

    fn push_class_decl_parent(&mut self, name: String, extends: Option<String>, mask: u8) {
        self.class_decl_parent_masks
            .resize(self.class_decl_parents.len(), PROFILE_BOTH);
        if let Some(idx) = self
            .class_decl_parents
            .iter()
            .position(|(n, e)| n == &name && e == &extends)
        {
            self.class_decl_parent_masks[idx] |= mask;
        } else {
            self.class_decl_parents.push((name, extends));
            self.class_decl_parent_masks.push(mask);
        }
    }

    fn push_class_template_params(&mut self, name: String, params: Vec<String>, mask: u8) {
        self.class_template_profiles
            .resize(self.class_template_params.len(), PROFILE_BOTH);
        let existing = self
            .class_template_params
            .iter()
            .position(|(n, p)| n == &name && p == &params);
        match existing {
            Some(idx) => self.class_template_profiles[idx] |= mask,
            None => {
                self.class_template_params.push((name, params));
                self.class_template_profiles.push(mask);
            }
        }
    }

    fn push_type_alias(&mut self, name: String, ty: TypeRef, mask: u8) {
        let display = type_ref_display(&ty);
        self.type_alias_profiles
            .resize(self.type_aliases.len(), PROFILE_BOTH);
        let existing = self
            .type_aliases
            .iter()
            .position(|(n, t)| n == &name && type_ref_display(t) == display);
        match existing {
            Some(idx) => self.type_alias_profiles[idx] |= mask,
            None => {
                self.type_aliases.push((name, ty));
                self.type_alias_profiles.push(mask);
            }
        }
    }

    /// Remove duplicates produced by parsing the same file under several
    /// define profiles (client/server): symbols are deduped by
    /// `(name, span, kind, parent)`, usages by `(name, span, role)`, and the
    /// visibility masks of duplicates are OR-ed (a declaration present in both
    /// profiles becomes `PROFILE_BOTH`).
    fn dedup(&mut self) {
        self.ensure_mask_lengths();

        let old_symbols = std::mem::take(&mut self.symbols);
        let old_symbol_profiles = std::mem::take(&mut self.symbol_profiles);
        let mut symbol_index: HashMap<(String, usize, usize, u8, Option<String>), usize> =
            HashMap::with_capacity(old_symbols.len());
        let mut symbols = Vec::with_capacity(old_symbols.len());
        let mut symbol_profiles = Vec::with_capacity(old_symbols.len());
        for (symbol, mask) in old_symbols.into_iter().zip(old_symbol_profiles) {
            let key = (
                symbol.name.clone(),
                symbol.span.start.offset,
                symbol.span.end.offset,
                symbol_kind_rank(&symbol.kind),
                symbol.parent.clone(),
            );
            if let Some(&idx) = symbol_index.get(&key) {
                symbol_profiles[idx] |= mask;
            } else {
                symbol_index.insert(key, symbols.len());
                symbols.push(symbol);
                symbol_profiles.push(mask);
            }
        }
        self.symbols = symbols;
        self.symbol_profiles = symbol_profiles;

        let old_usages = std::mem::take(&mut self.usages);
        let old_usage_profiles = std::mem::take(&mut self.usage_profiles);
        let mut usage_index: HashMap<(String, usize, usize, u8), usize> =
            HashMap::with_capacity(old_usages.len());
        let mut usages: Vec<IndexedUsage> = Vec::with_capacity(old_usages.len());
        let mut usage_profiles = Vec::with_capacity(old_usages.len());
        for (mut usage, mask) in old_usages.into_iter().zip(old_usage_profiles) {
            usage.profiles |= mask;
            let key = (
                usage.name.clone(),
                usage.span.start.offset,
                usage.span.end.offset,
                usage_role_rank(usage.role),
            );
            if let Some(&idx) = usage_index.get(&key) {
                usages[idx].profiles |= usage.profiles;
                usage_profiles[idx] |= usage.profiles;
            } else {
                usage_index.insert(key, usages.len());
                let combined = usage.profiles;
                usages.push(usage);
                usage_profiles.push(combined);
            }
        }
        self.usages = usages;
        self.usage_profiles = usage_profiles;

        let old_ops = std::mem::take(&mut self.class_parent_ops);
        let old_op_profiles = std::mem::take(&mut self.class_parent_profiles);
        let mut ops = Vec::with_capacity(old_ops.len());
        let mut op_profiles = Vec::with_capacity(old_ops.len());
        for (op, mask) in old_ops.into_iter().zip(old_op_profiles) {
            if let Some(idx) = ops.iter().position(|existing| existing == &op) {
                op_profiles[idx] |= mask;
            } else {
                ops.push(op);
                op_profiles.push(mask);
            }
        }
        self.class_parent_ops = ops;
        self.class_parent_profiles = op_profiles;

        let old_decls = std::mem::take(&mut self.class_decl_parents);
        let old_decl_masks = std::mem::take(&mut self.class_decl_parent_masks);
        let mut decls = Vec::with_capacity(old_decls.len());
        let mut decl_masks = Vec::with_capacity(old_decls.len());
        for ((name, extends), mask) in old_decls.into_iter().zip(old_decl_masks) {
            if let Some(idx) = decls
                .iter()
                .position(|(n, e)| n == &name && e == &extends)
            {
                decl_masks[idx] |= mask;
            } else {
                decls.push((name, extends));
                decl_masks.push(mask);
            }
        }
        self.class_decl_parents = decls;
        self.class_decl_parent_masks = decl_masks;

        let mut seen_name_spans: HashSet<(String, usize, usize)> = HashSet::new();
        self.symbol_name_spans.retain(|(name, start, end, _)| {
            seen_name_spans.insert((name.clone(), *start, *end))
        });
        let mut seen_local_defs: HashSet<(String, usize, usize, usize)> = HashSet::new();
        self.local_defs.retain(|def| {
            seen_local_defs.insert((
                def.name.clone(),
                def.span.start.offset,
                def.span.end.offset,
                def.method_line,
            ))
        });
        let mut template_entries: Vec<((String, Vec<String>), u8)> = std::mem::take(
            &mut self.class_template_params,
        )
        .into_iter()
        .zip(std::mem::take(&mut self.class_template_profiles))
        .collect();
        let mut merged_templates: Vec<((String, Vec<String>), u8)> = Vec::new();
        for (entry, mask) in template_entries.drain(..) {
            let existing = merged_templates
                .iter()
                .position(|(existing, _)| existing.0 == entry.0 && existing.1 == entry.1);
            match existing {
                Some(idx) => merged_templates[idx].1 |= mask,
                None => merged_templates.push((entry, mask)),
            }
        }
        merged_templates.sort_by(|a, b| a.0.cmp(&b.0));
        let (class_template_params, class_template_profiles): (
            Vec<(String, Vec<String>)>,
            Vec<u8>,
        ) = merged_templates.into_iter().unzip();
        self.class_template_params = class_template_params;
        self.class_template_profiles = class_template_profiles;
        let mut alias_entries: Vec<((String, TypeRef), u8)> =
            std::mem::take(&mut self.type_aliases)
                .into_iter()
                .zip(std::mem::take(&mut self.type_alias_profiles))
                .collect();
        let mut merged_aliases: Vec<((String, TypeRef), u8)> = Vec::new();
        for (entry, mask) in alias_entries.drain(..) {
            let display = type_ref_display(&entry.1);
            let existing = merged_aliases.iter().position(|(existing, _)| {
                existing.0 == entry.0 && type_ref_display(&existing.1) == display
            });
            match existing {
                Some(idx) => merged_aliases[idx].1 |= mask,
                None => merged_aliases.push((entry, mask)),
            }
        }
        merged_aliases.sort_by(|a, b| {
            (a.0.0.as_str(), type_ref_display(&a.0.1))
                .cmp(&(b.0.0.as_str(), type_ref_display(&b.0.1)))
        });
        let (type_aliases, type_alias_profiles): (Vec<(String, TypeRef)>, Vec<u8>) =
            merged_aliases.into_iter().unzip();
        self.type_aliases = type_aliases;
        self.type_alias_profiles = type_alias_profiles;
    }
}

fn declaration_rank(kind: DeclarationKind) -> u8 {
    match kind {
        DeclarationKind::Inherit => 0,
        DeclarationKind::Modded => 1,
    }
}

fn symbol_kind_rank(kind: &SymbolKind) -> u8 {
    match kind {
        SymbolKind::Class => 0,
        SymbolKind::Enum => 1,
        SymbolKind::Function => 2,
        SymbolKind::Method => 3,
        SymbolKind::Field => 4,
        SymbolKind::Variable => 5,
        SymbolKind::Parameter => 6,
        SymbolKind::EnumVariant => 7,
    }
}

fn usage_role_rank(role: UsageRole) -> u8 {
    match role {
        UsageRole::Bare => 0,
        UsageRole::MemberObject => 1,
        UsageRole::MemberMember => 2,
        UsageRole::Type => 3,
    }
}

/// Recursively collect `.c` files in the same deterministic order as the old
/// single-threaded walker (sorted entries, depth-first).
fn collect_c_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_c_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("c") {
            out.push(path);
        }
    }
}

/// Cheap check for any preprocessor directive. If there is none, the token
/// stream does not depend on active defines and the file only has to be parsed
/// once even when multiple define profiles are indexed.
pub(crate) fn has_preprocessor_directives(text: &str) -> bool {
    text.lines()
        .any(|line| line.trim_start_matches('\u{feff}').trim_start().starts_with('#'))
}

/// Conservative check: does the file text mention any define from the
/// symmetric difference of two define profiles? If not, preprocessor
/// conditions evaluate the same under both profiles and one parse is enough.
/// Mentions inside comments/strings are harmless false positives (just parses
/// twice, preserving correctness).
pub(crate) fn mentions_any_define(text: &str, defines: &HashSet<String>) -> bool {
    if defines.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    for name in defines {
        if name.is_empty() {
            continue;
        }
        let needle = name.as_bytes();
        let mut search_from = 0usize;
        while search_from < text.len() {
            let Some(rel) = text[search_from..].find(name.as_str()) else {
                break;
            };
            let abs = search_from + rel;
            let before = abs.checked_sub(1).and_then(|i| bytes.get(i)).copied();
            let after = bytes.get(abs + needle.len()).copied();
            if !before.is_some_and(is_ident) && !after.is_some_and(is_ident) {
                return true;
            }
            search_from = abs + needle.len();
        }
    }
    false
}

/// Read, parse (for each distinct active-defines set) and collect index data
/// for one file. Runs inside a worker thread of `SymbolIndex::build_lenient`.
fn index_file_lenient(
    path: &Path,
    workspaces: &[Workspace],
    collect_usages: bool,
    is_dependency: bool,
) -> ParsedFile {
    let path_str = path.display().to_string();
    let Ok(bytes) = std::fs::read(path) else {
        return ParsedFile {
            data: None,
            stat: FileStat {
                path: path_str,
                read_error: true,
                is_dependency,
                ..Default::default()
            },
        };
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let uri = url::Url::from_file_path(path)
        .map(|u| u.to_string())
        .unwrap_or_else(|_| format!("file://{}", path.display()));

    let no_directives = !has_preprocessor_directives(&text);
    let mut stat = FileStat {
        path: path_str,
        bytes: bytes.len(),
        lines: text.lines().count(),
        no_directives,
        is_dependency,
        ..Default::default()
    };

    let module = workspaces.first().and_then(|ws| ws.module_key_for(path));

    // Workspaces are ordered `[client, server]` when the profiles differ; a
    // single workspace means both profiles share the same defines.
    let multiple_profiles = workspaces.len() > 1;
    let mut defines_sets: Vec<(HashSet<String>, u8)> = Vec::new();
    for (idx, workspace) in workspaces.iter().enumerate() {
        let profile_mask = if !multiple_profiles {
            PROFILE_BOTH
        } else if idx == 0 {
            PROFILE_CLIENT
        } else {
            PROFILE_SERVER
        };
        let defines = workspace.defines_for(path);
        if let Some(pos) = defines_sets.iter().position(|entry| entry.0 == defines) {
            defines_sets[pos].1 |= profile_mask;
        } else {
            defines_sets.push((defines, profile_mask));
        }
    }
    if defines_sets.len() > 1 {
        let mut sym_diff: HashSet<String> = HashSet::new();
        if !no_directives {
            for other in defines_sets.iter().skip(1) {
                for name in defines_sets[0].0.symmetric_difference(&other.0) {
                    sym_diff.insert(name.clone());
                }
            }
        }
        let depends_on_profile = !no_directives && mentions_any_define(&text, &sym_diff);
        if !depends_on_profile {
            let skipped = defines_sets.len().saturating_sub(1);
            stat.skipped_parses += skipped;
            if !no_directives {
                stat.directive_scan_skipped += skipped;
            }
            // The single parse is profile-independent; its declarations are
            // valid in both profiles.
            defines_sets.truncate(1);
            defines_sets[0].1 = PROFILE_BOTH;
        }
    }

    let mut data = FileIndexData {
        uri: uri.clone(),
        module,
        ..Default::default()
    };
    for (defines, profile_mask) in defines_sets {
        stat.parse_attempts += 1;
        let (program, lex_ms, parse_ms) = parse_program_timed(&text, &defines);
        stat.lex_ms += lex_ms;
        stat.parse_ms += parse_ms;
        if let Some(program) = program {
            stat.parse_ok += 1;
            let t = Instant::now();
            index_program_into(
                &program,
                &mut data,
                collect_usages,
                !is_dependency,
                profile_mask,
            );
            stat.collect_ms += ms(t);
        } else {
            stat.parse_fail += 1;
        }
    }
    data.dedup();
    ParsedFile {
        data: Some(data),
        stat,
    }
}

/// Lex + parse a file's text into a Program (None on a parse error), with
/// lex/parse phase timings in milliseconds.
fn parse_program_timed(
    text: &str,
    defines: &HashSet<String>,
) -> (Option<Program>, f64, f64) {
    let t = Instant::now();
    let mut lexer = Lexer::new(text);
    lexer.set_active_defines(defines);
    let tokens = lexer.tokenize();
    let lex_ms = ms(t);
    let t = Instant::now();
    let mut parser = Parser::new(tokens);
    let program = parser.parse().ok();
    let parse_ms = ms(t);
    (program, lex_ms, parse_ms)
}

/// Lex + parse a file's text into a Program (None on a parse error).
fn parse_program(text: &str, defines: &HashSet<String>) -> Option<Program> {
    parse_program_timed(text, defines).0
}

/// Index one parsed file: register definitions (`by_name`, `class_parents`),
/// collect identifier usages (`by_usage`), and resolve each usage's canonical
/// scope-aware identity (`by_identity`).
fn index_program_into(
    program: &Program,
    out: &mut FileIndexData,
    collect_usages_flag: bool,
    collect_rename_data: bool,
    profile_mask: u8,
) {
    out.ensure_mask_lengths();
    for decl in &program.declarations {
        match decl {
            Declaration::Class(class) => {
                // Remember extends per declaring file so duplicate class names
                // across modules can resolve their parents per module.
                out.push_class_decl_parent(
                    class.name.clone(),
                    class.extends.clone(),
                    profile_mask,
                );
                // A `modded class X` without `extends` must not overwrite the base
                // `class X : Parent`'s parent (the modded class just adds members).
                let is_modded = class.modifiers.iter().any(|m| m == "modded");
                out.class_parent_ops.push(ClassParentOp::Class {
                    name: class.name.clone(),
                    extends: class.extends.clone(),
                    is_modded,
                });
                if !class.template_params.is_empty() {
                    out.push_class_template_params(
                        class.name.clone(),
                        class.template_params.clone(),
                        profile_mask,
                    );
                }
                out.symbols.push(Symbol {
                        name: class.name.clone(),
                        kind: SymbolKind::Class,
                        type_ref: Some(TypeRef::Class(class.name.clone())),
                        span: class.span.clone(),
                        scope: 0,
                        modifiers: class.modifiers.clone(),
                        parent: None,
                        value: None,
                        signature: None,
                        parameters: Vec::new(),
                    },
                );
                for field in &class.fields {
                    out.symbols.push(Symbol {
                            name: field.name.clone(),
                            kind: SymbolKind::Field,
                            type_ref: Some(field.type_ref.clone()),
                            span: field.span.clone(),
                            scope: 0,
                            modifiers: field.modifiers.clone(),
                            parent: Some(class.name.clone()),
                            value: field.initializer.as_ref().and_then(literal_value),
                            signature: None,
                            parameters: Vec::new(),
                        },
                    );
                }
                for method in &class.methods {
                    out.symbols.push(Symbol {
                            name: method.name.clone(),
                            kind: SymbolKind::Method,
                            type_ref: Some(method.return_type.clone()),
                            span: method.span.clone(),
                            scope: 0,
                            modifiers: method.modifiers.clone(),
                            parent: Some(class.name.clone()),
                            value: None,
                            signature: Some(format_parameters(&method.parameters)),
                            parameters: method.parameters.clone(),
                        },
                    );
                }
            }
            Declaration::Enum(enum_decl) => {
                // Enum inheritance (`enum Child : Base`) must feed the same
                // cross-file parent chain as classes, otherwise variants from
                // `Base` look undefined on `Child`.
                if let Some(base) = &enum_decl.extends {
                    out.class_parent_ops.push(ClassParentOp::Class {
                        name: enum_decl.name.clone(),
                        extends: Some(base.clone()),
                        is_modded: false,
                    });
                }
                out.symbols.push(Symbol {
                        name: enum_decl.name.clone(),
                        kind: SymbolKind::Enum,
                        type_ref: Some(TypeRef::Primitive("int".to_string())),
                        span: enum_decl.span.clone(),
                        scope: 0,
                        modifiers: Vec::new(),
                        parent: None,
                        value: None,
                        signature: None,
                        parameters: Vec::new(),
                    },
                );
                for variant in &enum_decl.variants {
                    out.symbols.push(Symbol {
                            name: format!("{}.{}", enum_decl.name, variant.name),
                            kind: SymbolKind::EnumVariant,
                            type_ref: Some(TypeRef::Primitive("int".to_string())),
                            span: variant.span.clone(),
                            scope: 0,
                            modifiers: Vec::new(),
                            parent: Some(enum_decl.name.clone()),
                            value: None,
                            signature: None,
                            parameters: Vec::new(),
                        },
                    );
                    // DayZ also exposes each variant as a C++-style global
                    // `EnumNameVariantName` (e.g. ObjIntersectView = ObjIntersect.View).
                    out.symbols.push(Symbol {
                            name: format!("{}{}", enum_decl.name, variant.name),
                            kind: SymbolKind::EnumVariant,
                            type_ref: Some(TypeRef::Primitive("int".to_string())),
                            span: variant.span.clone(),
                            scope: 0,
                            modifiers: Vec::new(),
                            parent: None,
                            value: None,
                            signature: None,
                            parameters: Vec::new(),
                        },
                    );
                }
            }
            Declaration::Typedef(typedef) => {
                // A `typedef ClassName Alias` is a class alias — register the
                // target in class_parents so the inheritance chain resolves
                // through the alias (e.g. `typedef ItemBase InventoryItemSuper`,
                // where `Weapon extends InventoryItemSuper`). The same applies
                // to template aliases like
                // `typedef Param4<int, string, string, string> ChatMessageEventParams`
                // (members live on `Param4`, so alias → base template class).
                let target = type_ref_base_name(&typedef.type_ref);
                if !is_primitive_type(&target) {
                    out.class_parent_ops.push(ClassParentOp::Alias {
                        name: typedef.name.clone(),
                        target,
                    });
                }
                out.push_type_alias(
                    typedef.name.clone(),
                    typedef.type_ref.clone(),
                    profile_mask,
                );
                out.symbols.push(Symbol {
                        name: typedef.name.clone(),
                        kind: SymbolKind::Class, // typedef acts as an alias
                        type_ref: Some(typedef.type_ref.clone()),
                        span: typedef.span.clone(),
                        scope: 0,
                        modifiers: Vec::new(),
                        parent: None,
                        value: None,
                        signature: None,
                        parameters: Vec::new(),
                    },
                );
            }
            Declaration::Function(method) => {
                out.symbols.push(Symbol {
                        name: method.name.clone(),
                        kind: SymbolKind::Function,
                        type_ref: Some(method.return_type.clone()),
                        span: method.span.clone(),
                        scope: 0,
                        modifiers: method.modifiers.clone(),
                        parent: None,
                        value: None,
                        signature: Some(format_parameters(&method.parameters)),
                        parameters: method.parameters.clone(),
                    },
                );
            }
            Declaration::Variable(field) => {
                out.symbols.push(Symbol {
                        name: field.name.clone(),
                        kind: SymbolKind::Variable,
                        type_ref: Some(field.type_ref.clone()),
                        span: field.span.clone(),
                        scope: 0,
                        modifiers: field.modifiers.clone(),
                        parent: None,
                        value: field.initializer.as_ref().and_then(literal_value),
                        signature: None,
                        parameters: Vec::new(),
                    },
                );
            }
        }
    }

    out.symbol_profiles.resize(out.symbols.len(), profile_mask);
    out.class_parent_profiles
        .resize(out.class_parent_ops.len(), profile_mask);

    // Exact declaration name spans and local declarations (for rename).
    // Dependency roots are never renamed (edits refused), so skip this data
    // for them to keep the persistent snapshot small and warm merge fast.
    if collect_rename_data {
        collect_declaration_name_spans(program, &mut out.symbol_name_spans);
        collect_local_defs(program, &mut out.local_defs);
    }

    // Collect identifier usages (references) and local variable/parameter types
    // alongside the definitions above. Identity resolution is deferred to a
    // second pass (after the whole project is indexed), so cross-file member
    // references resolve regardless of index order.
    if collect_usages_flag {
        collect_usages(
            program,
            None,
            None,
            &mut out.local_types,
            &mut out.usages,
            profile_mask,
        );
        out.usage_profiles.resize(out.usages.len(), profile_mask);
    }
}

/// Collect exact name-token spans for top-level/class declarations.
fn collect_declaration_name_spans(
    program: &Program,
    out: &mut Vec<(String, usize, usize, Span)>,
) {
    let mut push = |name: String, full: &Span, name_span: &Span| {
        out.push((
            name,
            full.start.offset,
            full.end.offset,
            name_span.clone(),
        ));
    };
    for decl in &program.declarations {
        match decl {
            Declaration::Class(class) => {
                push(class.name.clone(), &class.span, &class.name_span);
                for field in &class.fields {
                    push(field.name.clone(), &field.span, &field.name_span);
                }
                for method in &class.methods {
                    push(method.name.clone(), &method.span, &method.name_span);
                }
            }
            Declaration::Enum(enum_decl) => {
                push(enum_decl.name.clone(), &enum_decl.span, &enum_decl.name_span);
                for variant in &enum_decl.variants {
                    push(
                        format!("{}.{}", enum_decl.name, variant.name),
                        &variant.span,
                        &variant.name_span,
                    );
                    push(
                        format!("{}{}", enum_decl.name, variant.name),
                        &variant.span,
                        &variant.name_span,
                    );
                }
            }
            Declaration::Typedef(typedef) => {
                push(typedef.name.clone(), &typedef.span, &typedef.name_span);
            }
            Declaration::Function(method) => {
                push(method.name.clone(), &method.span, &method.name_span);
            }
            Declaration::Variable(field) => {
                push(field.name.clone(), &field.span, &field.name_span);
            }
        }
    }
}

/// Collect local variable/parameter/foreach declarations with exact name spans.
fn collect_local_defs(program: &Program, out: &mut Vec<LocalDef>) {
    fn walk_stmt(stmt: &Statement, method_line: usize, out: &mut Vec<LocalDef>) {
        match stmt {
            Statement::VariableDeclaration {
                declarators,
                name_spans,
                ..
            } => {
                for ((name, _), span) in declarators.iter().zip(name_spans.iter()) {
                    out.push(LocalDef {
                        name: name.clone(),
                        span: span.clone(),
                        method_line,
                    });
                }
            }
            Statement::Block { statements, .. } => {
                for s in statements {
                    walk_stmt(s, method_line, out);
                }
            }
            Statement::If {
                then_branch,
                else_branch,
                ..
            } => {
                walk_stmt(then_branch, method_line, out);
                if let Some(e) = else_branch {
                    walk_stmt(e, method_line, out);
                }
            }
            Statement::Switch {
                pre_case_statements,
                cases,
                ..
            } => {
                for s in pre_case_statements {
                    walk_stmt(s, method_line, out);
                }
                for (_, statements) in cases {
                    for s in statements {
                        walk_stmt(s, method_line, out);
                    }
                }
            }
            Statement::For {
                initializer, body, ..
            } => {
                if let Some(init) = initializer {
                    walk_stmt(init, method_line, out);
                }
                walk_stmt(body, method_line, out);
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
                    out.push(LocalDef {
                        name: name.clone(),
                        span: span.clone(),
                        method_line,
                    });
                }
                out.push(LocalDef {
                    name: value_var.1.clone(),
                    span: value_name_span.clone(),
                    method_line,
                });
                walk_stmt(body, method_line, out);
            }
            Statement::While { body, .. } => walk_stmt(body, method_line, out),
            _ => {}
        }
    }

    for decl in &program.declarations {
        match decl {
            Declaration::Class(class) => {
                for method in &class.methods {
                    let method_line = method.span.start.line;
                    for param in &method.parameters {
                        out.push(LocalDef {
                            name: param.name.clone(),
                            span: param.name_span.clone(),
                            method_line,
                        });
                    }
                    if let Some(body) = &method.body {
                        walk_stmt(body, method_line, out);
                    }
                }
            }
            Declaration::Function(method) => {
                let method_line = method.span.start.line;
                for param in &method.parameters {
                    out.push(LocalDef {
                        name: param.name.clone(),
                        span: param.name_span.clone(),
                        method_line,
                    });
                }
                if let Some(body) = &method.body {
                    walk_stmt(body, method_line, out);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
fn index_program(program: &Program, uri: &str, index: &mut SymbolIndex) {
    let mut data = FileIndexData {
        uri: uri.to_string(),
        ..Default::default()
    };
    index_program_into(program, &mut data, true, true, PROFILE_BOTH);
    data.dedup();
    index.apply_file_data(data);
}

impl SymbolIndex {
    /// Second pass: resolve every usage's identity now that the full index is
    /// built, and populate the legacy global `by_identity` map (tests/tooling;
    /// LSP uses scoped `ScopeView` resolution per request). Must run after all
    /// files are indexed.
    #[allow(dead_code)]
    pub fn resolve_identities(&mut self) {
        let ctx = self.build_resolve_context();
        let empty = HashMap::new();
        let mut by_identity: HashMap<String, Vec<(String, Span)>> = HashMap::new();
        for usages in self.by_usage.values() {
            for usage in usages {
                let local_types = self.by_local_types.get(&usage.uri).unwrap_or(&empty);
                if let Some(identity) =
                    self.resolve_usage_identity_ctx(usage, local_types, &ctx, PROFILE_BOTH)
                {
                    by_identity
                        .entry(identity)
                        .or_default()
                        .push((usage.uri.clone(), usage.span.clone()));
                }
            }
        }
        self.by_identity = by_identity;
        self.by_identity_stale = false;
    }

    /// Recompute legacy global `by_identity` if a file changed since it was
    /// last resolved (legacy/tests only; LSP no longer calls this).
    #[allow(dead_code)]
    pub fn ensure_identities(&mut self) {
        if self.by_identity_stale {
            self.resolve_identities();
        }
    }

    /// Effective `class_parents[name]` reduced from all remaining per-file
    /// class/alias ops, in deterministic URI order (mirrors `apply_file_data`:
    /// `modded` without `extends` only inserts `None` if absent; plain classes
    /// and explicit `extends` overwrite; aliases insert only if absent).
    /// Also recomputes the client/server per-profile maps from the ops visible
    /// in each profile mask.
    fn recompute_class_parent(&mut self, name: &str) {
        if !self.class_ops_by_name.contains_key(name) {
            self.class_parents.remove(name);
            self.class_parents_by_profile[0].remove(name);
            self.class_parents_by_profile[1].remove(name);
            return;
        }
        let (effective, client, server) = {
            let Some(entries) = self.class_ops_by_name.get_mut(name) else {
                return;
            };
            entries.sort_by(|a, b| a.uri.cmp(&b.uri));
            let entries = entries.as_slice();
            (
                fold_class_parent_ops(entries, PROFILE_BOTH),
                fold_class_parent_ops(entries, PROFILE_CLIENT),
                fold_class_parent_ops(entries, PROFILE_SERVER),
            )
        };
        match effective {
            Some(parent) => {
                self.class_parents.insert(name.to_string(), parent);
            }
            None => {
                self.class_parents.remove(name);
            }
        }
        for (idx, profile_effective) in [client, server].into_iter().enumerate() {
            match profile_effective {
                Some(parent) => {
                    self.class_parents_by_profile[idx].insert(name.to_string(), parent);
                }
                None => {
                    self.class_parents_by_profile[idx].remove(name);
                }
            }
        }
    }

    fn recompute_template_params(&mut self, name: &str) {
        if !self.template_params_by_name.contains_key(name) {
            self.class_template_params.remove(name);
            return;
        }
        let effective = {
            let Some(entries) = self.template_params_by_name.get_mut(name) else {
                return;
            };
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            entries.last().map(|(_, params, _)| params.clone())
        };
        match effective {
            Some(params) => {
                self.class_template_params.insert(name.to_string(), params);
            }
            None => {
                self.class_template_params.remove(name);
            }
        }
    }

    fn recompute_type_alias(&mut self, name: &str) {
        if !self.type_aliases_by_name.contains_key(name) {
            self.type_aliases.remove(name);
            return;
        }
        let effective = {
            let Some(entries) = self.type_aliases_by_name.get_mut(name) else {
                return;
            };
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            entries.last().map(|(_, ty, _)| ty.clone())
        };
        match effective {
            Some(ty) => {
                self.type_aliases.insert(name.to_string(), ty);
            }
            None => {
                self.type_aliases.remove(name);
            }
        }
    }

    fn remove_uri_from_class_ops(&mut self, uri: &str) -> HashSet<String> {
        let Some(names) = self.class_op_names_by_uri.remove(uri) else {
            return HashSet::new();
        };
        for name in &names {
            let empty = match self.class_ops_by_name.get_mut(name) {
                Some(entries) => {
                    entries.retain(|entry| entry.uri != uri);
                    entries.is_empty()
                }
                None => false,
            };
            if empty {
                self.class_ops_by_name.remove(name);
            }
        }
        names
    }

    fn remove_uri_from_template_params(&mut self, uri: &str) -> HashSet<String> {
        let Some(names) = self.template_params_names_by_uri.remove(uri) else {
            return HashSet::new();
        };
        for name in &names {
            let empty = match self.template_params_by_name.get_mut(name) {
                Some(entries) => {
                    entries.retain(|entry| entry.0.as_str() != uri);
                    entries.is_empty()
                }
                None => false,
            };
            if empty {
                self.template_params_by_name.remove(name);
            }
        }
        names
    }

    fn remove_uri_from_type_aliases(&mut self, uri: &str) -> HashSet<String> {
        let Some(names) = self.type_alias_names_by_uri.remove(uri) else {
            return HashSet::new();
        };
        for name in &names {
            let empty = match self.type_aliases_by_name.get_mut(name) {
                Some(entries) => {
                    entries.retain(|entry| entry.0.as_str() != uri);
                    entries.is_empty()
                }
                None => false,
            };
            if empty {
                self.type_aliases_by_name.remove(name);
            }
        }
        names
    }

    fn remove_project_contributions(&mut self, uri: &str) {
        let Some(names) = self.project_names_by_uri.remove(uri) else {
            return;
        };
        for name in names {
            let empty = match self.project_occurrences_by_name.get_mut(&name) {
                Some(occurrences) => {
                    occurrences.retain(|occ| occ.uri != uri);
                    occurrences.is_empty()
                }
                None => false,
            };
            if empty {
                self.project_occurrences_by_name.remove(&name);
            }
        }
    }

    /// Drop every symbol/usage/local-type this file contributed, and mark
    /// `by_identity` stale (it depends on the whole project). Class parents,
    /// template parameters and typedef aliases are recomputed from remaining
    /// declarations of the same name in other files (a `modded class X` from
    /// one file must not erase `class X : Parent` from another file).
    pub fn remove_file(&mut self, uri: &str) {
        self.remove_project_contributions(uri);
        let mut affected_parents = self.remove_uri_from_class_ops(uri);
        let affected_templates = self.remove_uri_from_template_params(uri);
        let affected_aliases = self.remove_uri_from_type_aliases(uri);
        // Defensive: also recompute any class name whose symbol this file
        // contributed, even if it had no class_parent_ops entry.
        for (name, occs) in &self.by_name {
            if occs
                .iter()
                .any(|o| o.uri == uri && o.symbol.kind == SymbolKind::Class)
            {
                affected_parents.insert(name.clone());
            }
        }

        for occs in self.by_name.values_mut() {
            occs.retain(|o| o.uri != uri);
        }
        self.by_name.retain(|_, v| !v.is_empty());

        for usages in self.by_usage.values_mut() {
            usages.retain(|u| u.uri != uri);
        }
        self.by_usage.retain(|_, v| !v.is_empty());
        self.usage_names_by_method
            .retain(|(usage_uri, _), _| usage_uri != uri);

        self.by_local_types.remove(uri);
        self.module_by_uri.remove(uri);
        self.file_env_signatures.remove(uri);
        self.symbol_name_spans
            .retain(|(key_uri, _, _, _), _| key_uri != uri);
        for defs in self.local_def_spans.values_mut() {
            defs.retain(|(def_uri, _)| def_uri != uri);
        }
        self.local_def_spans.retain(|_, defs| !defs.is_empty());
        self.local_scope_names
            .retain(|(scope_uri, _), _| scope_uri != uri);
        for decls in self.class_decl_parents.values_mut() {
            decls.retain(|decl| decl.uri != uri);
        }
        self.class_decl_parents.retain(|_, v| !v.is_empty());

        for name in affected_parents {
            self.recompute_class_parent(&name);
        }
        for name in affected_templates {
            self.recompute_template_params(&name);
        }
        for name in affected_aliases {
            self.recompute_type_alias(&name);
        }

        self.by_identity.clear();
        self.by_identity_stale = true;
    }

    /// Merge per-file data into the final index (deterministic file order).
    pub(crate) fn apply_file_data(&mut self, data: FileIndexData) {
        let env_signature = file_env_signature(&data);
        let name_spans = data.symbol_name_spans;
        let local_defs = data.local_defs;
        let symbol_profiles = data.symbol_profiles;
        let usage_profiles = data.usage_profiles;
        let class_parent_profiles = data.class_parent_profiles;
        let class_decl_parent_masks = data.class_decl_parent_masks;
        let class_template_profiles = data.class_template_profiles;
        let type_alias_profiles = data.type_alias_profiles;
        let uri = data.uri;
        self.file_env_signatures.insert(uri.clone(), env_signature);
        if let Some(module) = data.module {
            self.module_by_uri.insert(uri.clone(), module);
        }
        let is_dependency_file = self.is_dependency_uri(&uri);
        self.remove_project_contributions(&uri);
        // Re-applying the same URI replaces its previous contributions to the
        // per-name declaration maps (recompute below is idempotent).
        let mut affected_parents = self.remove_uri_from_class_ops(&uri);
        let mut affected_templates = self.remove_uri_from_template_params(&uri);
        let mut affected_aliases = self.remove_uri_from_type_aliases(&uri);
        for decls in self.class_decl_parents.values_mut() {
            decls.retain(|decl| decl.uri != uri);
        }
        self.class_decl_parents.retain(|_, v| !v.is_empty());

        for (idx, op) in data.class_parent_ops.into_iter().enumerate() {
            let profile_mask = class_parent_profiles
                .get(idx)
                .copied()
                .unwrap_or(PROFILE_BOTH);
            let name = match &op {
                ClassParentOp::Class { name, .. } => name.clone(),
                ClassParentOp::Alias { name, .. } => name.clone(),
            };
            affected_parents.insert(name.clone());
            self.class_op_names_by_uri
                .entry(uri.clone())
                .or_default()
                .insert(name.clone());
            self.class_ops_by_name
                .entry(name)
                .or_default()
                .push(ClassOpEntry {
                    uri: uri.clone(),
                    op,
                    profile_mask,
                });
        }
        for (idx, (name, extends)) in data.class_decl_parents.into_iter().enumerate() {
            let profiles = class_decl_parent_masks
                .get(idx)
                .copied()
                .unwrap_or(PROFILE_BOTH);
            let entries = self.class_decl_parents.entry(name).or_default();
            if let Some(existing) = entries
                .iter_mut()
                .find(|decl| decl.uri == uri && decl.parent == extends)
            {
                existing.profiles |= profiles;
            } else {
                entries.push(ClassDeclParent {
                    uri: uri.clone(),
                    parent: extends,
                    profiles,
                });
            }
        }
        for (idx, (name, params)) in data.class_template_params.into_iter().enumerate() {
            let profiles = class_template_profiles
                .get(idx)
                .copied()
                .unwrap_or(PROFILE_BOTH);
            affected_templates.insert(name.clone());
            self.template_params_names_by_uri
                .entry(uri.clone())
                .or_default()
                .insert(name.clone());
            let entries = self.template_params_by_name.entry(name).or_default();
            let existing = entries
                .iter()
                .position(|entry| entry.0.as_str() == uri && entry.1 == params);
            match existing {
                Some(idx) => entries[idx].2 |= profiles,
                None => entries.push((uri.clone(), params, profiles)),
            }
        }
        for (idx, (name, ty)) in data.type_aliases.into_iter().enumerate() {
            let profiles = type_alias_profiles
                .get(idx)
                .copied()
                .unwrap_or(PROFILE_BOTH);
            affected_aliases.insert(name.clone());
            self.type_alias_names_by_uri
                .entry(uri.clone())
                .or_default()
                .insert(name.clone());
            let display = type_ref_display(&ty);
            let entries = self.type_aliases_by_name.entry(name).or_default();
            let existing = entries
                .iter()
                .position(|entry| {
                    entry.0.as_str() == uri && type_ref_display(&entry.1) == display
                });
            match existing {
                Some(idx) => entries[idx].2 |= profiles,
                None => entries.push((uri.clone(), ty, profiles)),
            }
        }
        for name in affected_parents {
            self.recompute_class_parent(&name);
        }
        for name in affected_templates {
            self.recompute_template_params(&name);
        }
        for name in affected_aliases {
            self.recompute_type_alias(&name);
        }
        for (idx, symbol) in data.symbols.into_iter().enumerate() {
            let profiles = symbol_profiles.get(idx).copied().unwrap_or(PROFILE_BOTH);
            if !is_dependency_file {
                let name = symbol.name.clone();
                self.project_occurrences_by_name
                    .entry(name.clone())
                    .or_default()
                    .push(IndexedSymbol {
                        uri: uri.clone(),
                        symbol: symbol.clone(),
                        profiles,
                    });
                self.project_names_by_uri
                    .entry(uri.clone())
                    .or_default()
                    .insert(name);
            }
            self.insert(&uri, symbol, profiles);
        }
        if !data.local_types.is_empty() {
            self.by_local_types
                .entry(uri.clone())
                .or_default()
                .extend(data.local_types);
        }
        for (idx, mut usage) in data.usages.into_iter().enumerate() {
            let profiles = usage_profiles
                .get(idx)
                .copied()
                .unwrap_or(usage.profiles);
            usage.profiles = profiles;
            usage.uri = uri.clone();
            let name = usage.name.clone();
            if let Some(method_line) = usage.enclosing_method_line {
                self.usage_names_by_method
                    .entry((uri.clone(), method_line))
                    .or_default()
                    .insert(name.clone());
            }
            self.by_usage.entry(name).or_default().push(usage);
        }
        for (name, full_start, full_end, span) in name_spans {
            self.symbol_name_spans
                .insert((uri.clone(), name, full_start, full_end), span);
        }
        for def in local_defs {
            self.local_scope_names
                .entry((uri.clone(), def.method_line))
                .or_default()
                .insert(def.name.clone());
            let identity = format!("l:{}:{}:{}", uri, def.method_line, def.name);
            let list = self.local_def_spans.entry(identity).or_default();
            if !list.iter().any(|(u, s)| u == &uri && s == &def.span) {
                list.push((uri.clone(), def.span));
            }
        }
    }

    /// Parse and index a single file's text (for `didOpen`/`didChange`).
    #[allow(dead_code)] // convenience wrapper used by tests; LSP uses index_text_with_options
    pub fn index_text(&mut self, uri: &str, text: &str, defines: &HashSet<String>) {
        self.index_text_with_options(uri, text, defines, true, None);
    }

    /// Parse and index a single file's text, optionally collecting identifier
    /// usages. Open dependency files collect usages while open; the on-disk
    /// dependency index skips them by default.
    #[allow(dead_code)]
    pub fn index_text_with_usages(
        &mut self,
        uri: &str,
        text: &str,
        defines: &HashSet<String>,
        collect_usages: bool,
    ) {
        self.index_text_with_options(uri, text, defines, collect_usages, None);
    }

    /// Parse and index a single file's text, preserving its owning module key
    /// (`config.cpp` path) across remove/reindex cycles.
    pub fn index_text_with_options(
        &mut self,
        uri: &str,
        text: &str,
        defines: &HashSet<String>,
        collect_usages: bool,
        module: Option<String>,
    ) {
        let sets = [(defines.clone(), PROFILE_BOTH)];
        self.index_text_multi_profiles(uri, text, &sets, collect_usages, module);
    }

    /// Parse and index a single file across several define profiles, tracking
    /// which profile each parsed declaration belongs to. `defines_sets` pairs
    /// the active defines with a `PROFILE_*` mask; identical define sets are
    /// parsed once with their masks OR-ed. `index_text_multi` is the legacy
    /// wrapper that marks every set as `PROFILE_BOTH`.
    pub fn index_text_multi(
        &mut self,
        uri: &str,
        text: &str,
        defines_sets: &[HashSet<String>],
        collect_usages: bool,
        module: Option<String>,
    ) {
        let sets: Vec<(HashSet<String>, u8)> = defines_sets
            .iter()
            .cloned()
            .map(|defines| (defines, PROFILE_BOTH))
            .collect();
        self.index_text_multi_profiles(uri, text, &sets, collect_usages, module);
    }

    /// Parse and index a single file's text for each distinct defines set,
    /// assigning `profile_mask` to declarations/usages/class parents produced
    /// by that parse. Deduplicates identical spans and ORs their masks.
    pub fn index_text_multi_profiles(
        &mut self,
        uri: &str,
        text: &str,
        defines_sets: &[(HashSet<String>, u8)],
        collect_usages: bool,
        module: Option<String>,
    ) {
        if defines_sets.is_empty() {
            return;
        }
        let mut data = FileIndexData {
            uri: uri.to_string(),
            module,
            ..Default::default()
        };
        let mut unique_sets: Vec<(&HashSet<String>, u8)> = Vec::new();
        for (defines, mask) in defines_sets {
            if let Some(pos) = unique_sets.iter().position(|entry| entry.0 == defines) {
                unique_sets[pos].1 |= *mask;
            } else {
                unique_sets.push((defines, *mask));
            }
        }
        for (defines, profile_mask) in unique_sets {
            if let Some(program) = parse_program(text, defines) {
                index_program_into(&program, &mut data, collect_usages, true, profile_mask);
            }
        }
        data.dedup();
        self.apply_file_data(data);
    }
}

/// Walk the AST and collect every identifier usage (references) with context,
/// plus the type of each local variable/parameter (name → base type name) for
/// later member-type resolution.
fn collect_usages(
    program: &Program,
    enclosing_class: Option<&str>,
    enclosing_method_line: Option<usize>,
    local_types: &mut HashMap<String, String>,
    out: &mut Vec<IndexedUsage>,
    profile_mask: u8,
) {
    let first_new = out.len();
    for decl in &program.declarations {
        match decl {
            Declaration::Class(class) => {
                let class_name = Some(class.name.as_str());
                if let Some(parent) = &class.extends {
                    push_usage(
                        out,
                        parent,
                        UsageRole::Type,
                        class
                            .extends_span
                            .clone()
                            .unwrap_or_else(|| class.span.clone()),
                        class_name,
                        None,
                    );
                }
                for field in &class.fields {
                    collect_type_usages(&field.type_ref, &field.type_span, class_name, None, out);
                    if let Some(init) = &field.initializer {
                        collect_expr_usages(init, class_name, None, out);
                    }
                }
                for method in &class.methods {
                    let method_line = Some(method.span.start.line);
                    collect_type_usages(
                        &method.return_type,
                        &method.type_span,
                        class_name,
                        method_line,
                        out,
                    );
                    for param in &method.parameters {
                        collect_type_usages(&param.type_ref, &param.type_span, class_name, method_line, out);
                        local_types.insert(
                            format!("{}:{}", method.span.start.line, param.name),
                            type_ref_base_name(&param.type_ref),
                        );
                        if let Some(default) = &param.default_value {
                            collect_expr_usages(default, class_name, method_line, out);
                        }
                    }
                    if let Some(body) = &method.body {
                        collect_stmt_usages(body, class_name, method_line, local_types, out);
                    }
                }
            }
            Declaration::Enum(enum_decl) => {
                // Variants are definitions, not usages; only the base enum
                // (extends) is a type usage.
                if let Some(parent) = &enum_decl.extends {
                    push_usage(
                        out,
                        parent,
                        UsageRole::Type,
                        enum_decl
                            .extends_span
                            .clone()
                            .unwrap_or_else(|| enum_decl.span.clone()),
                        enclosing_class,
                        None,
                    );
                }
            }
            Declaration::Typedef(typedef) => {
                collect_type_usages(
                    &typedef.type_ref,
                    &typedef.type_span,
                    enclosing_class,
                    enclosing_method_line,
                    out,
                );
            }
            Declaration::Function(method) => {
                let method_line = Some(method.span.start.line);
                collect_type_usages(&method.return_type, &method.type_span, None, method_line, out);
                for param in &method.parameters {
                    collect_type_usages(&param.type_ref, &param.type_span, None, method_line, out);
                    local_types.insert(
                        format!("{}:{}", method.span.start.line, param.name),
                        type_ref_base_name(&param.type_ref),
                    );
                    if let Some(default) = &param.default_value {
                        collect_expr_usages(default, None, method_line, out);
                    }
                }
                if let Some(body) = &method.body {
                    collect_stmt_usages(body, None, method_line, local_types, out);
                }
            }
            Declaration::Variable(field) => {
                collect_type_usages(
                    &field.type_ref,
                    &field.type_span,
                    enclosing_class,
                    enclosing_method_line,
                    out,
                );
                if let Some(init) = &field.initializer {
                    collect_expr_usages(init, enclosing_class, enclosing_method_line, out);
                }
            }
        }
    }
    for usage in &mut out[first_new..] {
        usage.profiles = profile_mask;
    }
}

fn push_usage(
    out: &mut Vec<IndexedUsage>,
    name: &str,
    role: UsageRole,
    span: Span,
    enclosing_class: Option<&str>,
    enclosing_method_line: Option<usize>,
) {
    out.push(IndexedUsage {
        name: name.to_string(),
        uri: String::new(),
        span,
        role,
        enclosing_class: enclosing_class.map(|s| s.to_string()),
        enclosing_method_line,
        object_name: None,
        profiles: PROFILE_BOTH,
    });
}

fn push_member_usage(
    out: &mut Vec<IndexedUsage>,
    member: &str,
    object_name: Option<&str>,
    span: Span,
    enclosing_class: Option<&str>,
    enclosing_method_line: Option<usize>,
) {
    out.push(IndexedUsage {
        name: member.to_string(),
        uri: String::new(),
        span,
        role: UsageRole::MemberMember,
        enclosing_class: enclosing_class.map(|s| s.to_string()),
        enclosing_method_line,
        object_name: object_name.map(|s| s.to_string()),
        profiles: PROFILE_BOTH,
    });
}

fn collect_type_usages(
    type_ref: &TypeRef,
    span: &Span,
    enclosing_class: Option<&str>,
    enclosing_method_line: Option<usize>,
    out: &mut Vec<IndexedUsage>,
) {
    match type_ref {
        TypeRef::Primitive(_) | TypeRef::Auto => {}
        TypeRef::Class(name) => {
            push_usage(
                out,
                name,
                UsageRole::Type,
                span.clone(),
                enclosing_class,
                enclosing_method_line,
            );
        }
        TypeRef::Template(name, params) => {
            push_usage(
                out,
                name,
                UsageRole::Type,
                span.clone(),
                enclosing_class,
                enclosing_method_line,
            );
            for param in params {
                collect_type_usages(param, span, enclosing_class, enclosing_method_line, out);
            }
        }
        TypeRef::Array(inner, _) => {
            collect_type_usages(inner, span, enclosing_class, enclosing_method_line, out);
        }
    }
}

fn collect_stmt_usages(
    stmt: &Statement,
    enclosing_class: Option<&str>,
    enclosing_method_line: Option<usize>,
    local_types: &mut HashMap<String, String>,
    out: &mut Vec<IndexedUsage>,
) {
    match stmt {
        Statement::VariableDeclaration { type_ref, type_span, declarators, .. } => {
            collect_type_usages(type_ref, type_span, enclosing_class, enclosing_method_line, out);
            let base = type_ref_base_name(type_ref);
            for (name, init) in declarators {
                local_types.insert(
                    format!("{}:{}", enclosing_method_line.unwrap_or(0), name),
                    base.clone(),
                );
                if let Some(e) = init {
                    collect_expr_usages(e, enclosing_class, enclosing_method_line, out);
                }
            }
        }
        Statement::Expression { expression, .. } => {
            collect_expr_usages(expression, enclosing_class, enclosing_method_line, out);
        }
        Statement::Block { statements, .. } => {
            for s in statements {
                collect_stmt_usages(s, enclosing_class, enclosing_method_line, local_types, out);
            }
        }
        Statement::If { condition, then_branch, else_branch, .. } => {
            collect_expr_usages(condition, enclosing_class, enclosing_method_line, out);
            collect_stmt_usages(then_branch, enclosing_class, enclosing_method_line, local_types, out);
            if let Some(e) = else_branch {
                collect_stmt_usages(e, enclosing_class, enclosing_method_line, local_types, out);
            }
        }
        Statement::Switch {
            expression,
            pre_case_statements,
            cases,
            ..
        } => {
            collect_expr_usages(expression, enclosing_class, enclosing_method_line, out);
            for s in pre_case_statements {
                collect_stmt_usages(s, enclosing_class, enclosing_method_line, local_types, out);
            }
            for (case_expr, statements) in cases {
                if let Some(e) = case_expr {
                    collect_expr_usages(e, enclosing_class, enclosing_method_line, out);
                }
                for s in statements {
                    collect_stmt_usages(s, enclosing_class, enclosing_method_line, local_types, out);
                }
            }
        }
        Statement::For { initializer, condition, increment, body, .. } => {
            if let Some(init) = initializer {
                collect_stmt_usages(init, enclosing_class, enclosing_method_line, local_types, out);
            }
            if let Some(c) = condition {
                collect_expr_usages(c, enclosing_class, enclosing_method_line, out);
            }
            if let Some(inc) = increment {
                collect_expr_usages(inc, enclosing_class, enclosing_method_line, out);
            }
            collect_stmt_usages(body, enclosing_class, enclosing_method_line, local_types, out);
        }
        Statement::Foreach { key_var, value_var, iterable, body, span: _, .. } => {
            let method_line = enclosing_method_line.unwrap_or(0);
            if let Some((type_ref, name, var_span)) = key_var {
                collect_type_usages(
                    type_ref,
                    var_span,
                    enclosing_class,
                    enclosing_method_line,
                    out,
                );
                local_types.insert(
                    format!("{}:{}", method_line, name),
                    type_ref_base_name(type_ref),
                );
            }
            let (value_type, name, value_span) = value_var;
            collect_type_usages(
                value_type,
                value_span,
                enclosing_class,
                enclosing_method_line,
                out,
            );
            local_types.insert(
                format!("{}:{}", method_line, name),
                type_ref_base_name(value_type),
            );
            collect_expr_usages(iterable, enclosing_class, enclosing_method_line, out);
            collect_stmt_usages(body, enclosing_class, enclosing_method_line, local_types, out);
        }
        Statement::While { condition, body, .. } => {
            collect_expr_usages(condition, enclosing_class, enclosing_method_line, out);
            collect_stmt_usages(body, enclosing_class, enclosing_method_line, local_types, out);
        }
        Statement::Return { value, .. } => {
            if let Some(v) = value {
                collect_expr_usages(v, enclosing_class, enclosing_method_line, out);
            }
        }
        Statement::Delete { expression, .. } => {
            collect_expr_usages(expression, enclosing_class, enclosing_method_line, out);
        }
        Statement::Break(_) | Statement::Continue(_) => {}
    }
}

/// Dotted name of a chain of plain identifiers / field accesses
/// (`objective.ToComplete` → `"objective.ToComplete"`), used to resolve the
/// receiver type of a member access spanning several fields.
fn member_chain_name(expr: &Expression) -> Option<String> {
    match expr {
        Expression::Identifier(name, _) => Some(name.clone()),
        Expression::This(_) => Some("this".to_string()),
        Expression::Super(_) => Some("super".to_string()),
        Expression::MemberAccess { object, member, .. } => {
            Some(format!("{}.{}", member_chain_name(object)?, member))
        }
        _ => None,
    }
}

fn collect_expr_usages(
    expr: &Expression,
    enclosing_class: Option<&str>,
    enclosing_method_line: Option<usize>,
    out: &mut Vec<IndexedUsage>,
) {
    match expr {
        Expression::Identifier(name, span) => {
            push_usage(
                out,
                name,
                UsageRole::Bare,
                span.clone(),
                enclosing_class,
                enclosing_method_line,
            );
        }
        Expression::MemberAccess {
            object,
            member,
            member_span,
            span: _,
        } => {
            // The object is a reference (MemberObject) when it is a plain
            // identifier; `this`/`super` are kept as pseudo-objects so member
            // usages resolve to the enclosing/ancestor class. Otherwise recurse
            // (e.g. `a.b.c` → `a` is the object).
            let mut object_name: Option<String> = None;
            if let Expression::Identifier(name, object_span) = &**object {
                push_usage(
                    out,
                    name,
                    UsageRole::MemberObject,
                    object_span.clone(),
                    enclosing_class,
                    enclosing_method_line,
                );
                object_name = Some(name.clone());
            } else {
                match &**object {
                    Expression::This(_) => object_name = Some("this".to_string()),
                    Expression::Super(_) => object_name = Some("super".to_string()),
                    Expression::MemberAccess { .. } => {
                        // Recurse so the intermediate member (`objective.ToComplete`)
                        // gets its own usage, and keep the dotted chain as the
                        // receiver descriptor for this outer member.
                        collect_expr_usages(
                            object,
                            enclosing_class,
                            enclosing_method_line,
                            out,
                        );
                        object_name = member_chain_name(object);
                    }
                    _ => collect_expr_usages(
                        object,
                        enclosing_class,
                        enclosing_method_line,
                        out,
                    ),
                }
            }
            // The member is a reference (MemberMember) with the exact member
            // token span (for precise find-references/rename).
            push_member_usage(
                out,
                member,
                object_name.as_deref(),
                member_span.clone(),
                enclosing_class,
                enclosing_method_line,
            );
        }
        Expression::Call { callee, arguments, .. } => {
            collect_expr_usages(callee, enclosing_class, enclosing_method_line, out);
            for arg in arguments {
                collect_expr_usages(arg, enclosing_class, enclosing_method_line, out);
            }
        }
        Expression::Binary { left, right, .. } => {
            collect_expr_usages(left, enclosing_class, enclosing_method_line, out);
            collect_expr_usages(right, enclosing_class, enclosing_method_line, out);
        }
        Expression::Unary { operand, .. } => {
            collect_expr_usages(operand, enclosing_class, enclosing_method_line, out);
        }
        Expression::Index { object, index, .. } => {
            collect_expr_usages(object, enclosing_class, enclosing_method_line, out);
            collect_expr_usages(index, enclosing_class, enclosing_method_line, out);
        }
        Expression::ArrayLiteral { elements, .. } => {
            for element in elements {
                collect_expr_usages(element, enclosing_class, enclosing_method_line, out);
            }
        }
        Expression::New {
            type_ref,
            type_span,
            arguments,
            ..
        } => {
            collect_type_usages(type_ref, type_span, enclosing_class, enclosing_method_line, out);
            for arg in arguments {
                collect_expr_usages(arg, enclosing_class, enclosing_method_line, out);
            }
        }
        Expression::Cast {
            type_ref,
            type_span,
            expression,
            ..
        } => {
            collect_type_usages(type_ref, type_span, enclosing_class, enclosing_method_line, out);
            collect_expr_usages(expression, enclosing_class, enclosing_method_line, out);
        }
        Expression::TypeRef(type_ref, span) => {
            collect_type_usages(type_ref, span, enclosing_class, enclosing_method_line, out);
        }
        Expression::Ternary { condition, then_expr, else_expr, .. } => {
            collect_expr_usages(condition, enclosing_class, enclosing_method_line, out);
            collect_expr_usages(then_expr, enclosing_class, enclosing_method_line, out);
            collect_expr_usages(else_expr, enclosing_class, enclosing_method_line, out);
        }
        Expression::IntLiteral(..)
        | Expression::FloatLiteral(..)
        | Expression::StringLiteral(..)
        | Expression::BoolLiteral(..)
        | Expression::NullLiteral(..)
        | Expression::VectorLiteral(..)
        | Expression::This(..)
        | Expression::Super(..) => {}
    }
}

#[cfg(test)]
mod enum_inheritance_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn enum_extends_registers_parent_and_exposes_base_variants() {
        let code = r#"
enum EPlayerStats_v130
{
    WATER,
    ENERGY
}
enum EPlayerStats_current : EPlayerStats_v130
{
    SPECIALTY
}
"#;
        let program = parse_program(code, &HashSet::new()).expect("should parse");
        let mut index = SymbolIndex::default();
        index_program(&program, "file:///test.c", &mut index);
        let env = index.environment();
        assert_eq!(
            env.class_parents.get("EPlayerStats_current"),
            Some(&Some("EPlayerStats_v130".to_string()))
        );
        assert!(env.has_member("EPlayerStats_current", "WATER"));
        assert!(env.has_member("EPlayerStats_current", "SPECIALTY"));
    }
}

#[cfg(test)]
mod lenient_scan_tests {
    use super::has_preprocessor_directives;

    #[test]
    fn detects_preprocessor_directives() {
        assert!(!has_preprocessor_directives("class X {}\n// #ifdef in comment\n"));
        assert!(has_preprocessor_directives("#ifdef SERVER\nclass X {}\n#endif\n"));
        assert!(has_preprocessor_directives("  #define FOO 1\n"));
        assert!(has_preprocessor_directives("\u{feff}#ifndef SERVER\n"));
    }

    #[test]
    fn mentions_only_whole_define_names() {
        use std::collections::HashSet;
        let defines: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        assert!(super::mentions_any_define("#ifdef SERVER\n", &defines));
        assert!(super::mentions_any_define("#if defined(SERVER) && X\n", &defines));
        assert!(!super::mentions_any_define("#ifdef SERVER_EXTRA\n", &defines));
        assert!(!super::mentions_any_define("#ifdef CLIENT\n", &defines));
        assert!(!super::mentions_any_define("class X {}", &HashSet::new()));
    }
}

#[cfg(test)]
mod collect_undefined {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use super::SymbolIndex;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::semantic::SemanticAnalyzer;
    use crate::workspace::Workspace;

    fn walk_c_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk_c_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("c") {
                out.push(path);
            }
        }
    }

    fn undefined_name(w: &str) -> Option<String> {
        let rest = w.strip_prefix("Undefined identifier '")?;
        let end = rest.find('\'')?;
        Some(rest[..end].to_string())
    }

    /// Bulk-collect the unique "undefined identifier" names across the vanilla
    /// (Steam pack) dependency root. Run with:
    ///   cargo test --release collect_undefined -- --ignored --nocapture
    #[test]
    #[ignore]
    fn collect_undefined() {
        let root = Path::new("/home/devalio/dayz/Work/botorama");
        let steam = Path::new("/mnt/deep-space/Steam/steamapps/compatdata/830640/pfx/drive_c/users/steamuser/Documents/DayZ Projects/scripts");
        let expansion = Path::new("/home/devalio/dayz/Work/DayZ-Expansion-Scripts");
        let deps = vec![steam.to_path_buf(), expansion.to_path_buf()];
        let ws = Workspace::build(root, deps, vec!["FEATURE_NETWORK_RECONCILIATION".to_string()]);
        let index = SymbolIndex::build(&ws);
        let env = index.environment();

        let mut files = Vec::new();
        walk_c_files(steam, &mut files);

        let mut undefined: BTreeMap<String, usize> = BTreeMap::new();
        let mut analyzed = 0usize;
        for path in &files {
            let Ok(bytes) = std::fs::read(path) else { continue };
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let mut lexer = Lexer::new(&text);
            lexer.set_active_defines(&ws.defines_for(path));
            let tokens = lexer.tokenize();
            let mut parser = Parser::new(tokens);
            let Ok(program) = parser.parse() else { continue };
            let mut analyzer = SemanticAnalyzer::new();
            analyzer.set_global_environment(env.clone());
            let _ = analyzer.analyze(&program);
            analyzed += 1;
            for w in analyzer.get_warnings() {
                if let Some(name) = undefined_name(w) {
                    *undefined.entry(name).or_insert(0) += 1;
                }
            }
        }

        println!("--- analyzed {} files ---", analyzed);
        for (name, count) in &undefined {
            println!("{}  x{}", name, count);
        }
        println!("--- {} unique undefined identifiers ---", undefined.len());
    }
}

#[cfg(test)]
mod collect_usages_tests {
    use super::{collect_usages, UsageRole, PROFILE_BOTH};
    use crate::lexer::Lexer;
    use crate::parser::{Parser, Program};
    use std::collections::HashMap;

    fn parse(code: &str) -> Program {
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        parser.parse().expect("snippet should parse")
    }

    #[test]
    fn collects_bare_member_and_type_usages() {
        let code = r#"
class Foo
{
    MyType m_field;
    void Method(ParamType p)
    {
        int x = someVar;
        obj.Member();
    }
}
"#;
        let program = parse(code);
        let mut usages = Vec::new();
        collect_usages(&program, None, None, &mut HashMap::new(), &mut usages, PROFILE_BOTH);

        // Field type, with enclosing class context.
        let field = usages
            .iter()
            .find(|u| u.name == "MyType")
            .expect("field type usage");
        assert_eq!(field.role, UsageRole::Type);
        assert_eq!(field.enclosing_class.as_deref(), Some("Foo"));

        // Parameter type.
        assert!(usages.iter().any(|u| u.name == "ParamType" && u.role == UsageRole::Type));

        // Bare identifier in an expression.
        assert!(usages.iter().any(|u| u.name == "someVar" && u.role == UsageRole::Bare));

        // Member access: object and member.
        assert!(usages.iter().any(|u| u.name == "obj" && u.role == UsageRole::MemberObject));
        assert!(usages.iter().any(|u| u.name == "Member" && u.role == UsageRole::MemberMember));
    }

    #[test]
    fn index_parses_both_ifdef_branches() {
        use std::collections::HashSet;
        let code = r#"
class X
{
    #ifdef SERVER
    void ServerMethod() {}
    #else
    void ClientMethod() {}
    #endif
}
"#;
        let mut index = super::SymbolIndex::default();
        for defines in [HashSet::new(), ["SERVER".to_string()].into_iter().collect()] {
            let program = super::parse_program(code, &defines).expect("profile parse");
            super::index_program(&program, "file:///test.c", &mut index);
        }
        assert!(index.lookup("ServerMethod").iter().any(|o| o.symbol.parent.as_deref() == Some("X")));
        assert!(index.lookup("ClientMethod").iter().any(|o| o.symbol.parent.as_deref() == Some("X")));
    }

    #[test]
    fn enum_variants_are_not_collected() {
        let code = r#"
enum MyEnum : BaseEnum
{
    Alfa,
    Beta
}
"#;
        let program = parse(code);
        let mut usages = Vec::new();
        collect_usages(&program, None, None, &mut HashMap::new(), &mut usages, PROFILE_BOTH);

        assert!(usages.iter().any(|u| u.name == "BaseEnum" && u.role == UsageRole::Type));
        assert!(!usages.iter().any(|u| u.name == "Alfa" || u.name == "Beta"));
    }
}

#[cfg(test)]
mod identity_tests {
    use super::{index_program, IndexedUsage, SymbolIndex, UsageRole, PROFILE_BOTH};
    use crate::lexer::Lexer;
    use crate::parser::{Parser, Position, Span};
    use std::collections::HashMap;

    fn index_snippet(code: &str) -> SymbolIndex {
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().expect("snippet should parse");
        let mut index = SymbolIndex::default();
        index_program(&program, "file:///test.c", &mut index);
        index.resolve_identities();
        index
    }

    fn parse_code(code: &str) -> crate::parser::Program {
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        parser.parse().expect("snippet should parse")
    }

    #[test]
    fn resolves_bare_member_local_type_and_member_member() {
        let code = r#"
class MyClass
{
    void DoSomething();
}

class Foo
{
    int m_value;
    void MethodA()
    {
        MyClass obj;
        obj.DoSomething();
        int x;
        x = m_value;
    }
    void MethodB()
    {
        int x;
        x = 1;
    }
}

class Bar
{
    int m_value;
    void MethodC()
    {
        int y = m_value;
    }
}
"#;
        let index = index_snippet(code);

        // A bare member inside the class resolves to its declaring class.
        assert!(index.by_identity.contains_key("m:Foo:m_value"));
        assert!(index.by_identity.contains_key("m:Bar:m_value"));

        // A type usage resolves to a global identity.
        assert!(index.by_identity.contains_key("g:MyClass"));

        // Member access through a local variable resolves via its type.
        assert!(index.by_identity.contains_key("m:MyClass:DoSomething"));

        // The local `x` in two different methods gets two distinct identities.
        let local_x: Vec<&String> = index
            .by_identity
            .keys()
            .filter(|k| k.starts_with("l:") && k.ends_with(":x"))
            .collect();
        assert_eq!(local_x.len(), 2, "expected two distinct local x identities");

        // Primitives are not indexed as globals.
        assert!(!index.by_identity.contains_key("g:int"));
        assert!(!index.by_identity.contains_key("g:void"));
    }

    #[test]
    fn member_member_without_identifier_object_resolves_none() {
        let index = SymbolIndex::default();
        let local_types: HashMap<String, String> = HashMap::new();
        let usage = IndexedUsage {
            name: "Member".to_string(),
            uri: "file:///test.c".to_string(),
            span: Span::new(Position::new(1, 0, 0), Position::new(1, 6, 6)),
            role: UsageRole::MemberMember,
            enclosing_class: Some("Foo".to_string()),
            enclosing_method_line: Some(1),
            object_name: None,
            profiles: PROFILE_BOTH,
        };
        assert_eq!(index.resolve_usage_identity(&usage, &local_types), None);
    }

    #[test]
    fn local_types_are_scoped_per_method_for_member_references() {
        let code = r#"
class Target { float OffRadius; }
class Dispatch {
    static bool Check(Target cond) {
        return cond.OffRadius > 0;
    }
    static void Other() {
        bool cond;
    }
}
"#;
        let index = index_snippet(code);
        let occs = index
            .by_identity
            .get("m:Target:OffRadius")
            .expect("field usage via parameter must resolve");
        assert!(
            occs.iter().any(|(_, span)| span.start.line == 5),
            "expected usage at line 5, got {:?}",
            occs
        );
    }

    #[test]
    fn chained_member_access_resolves_field_owner() {
        let code = r#"
class Complete { int Quantity; }
class Objective { ref Complete ToComplete; }
class Use {
    static bool F(Objective objective) {
        return objective.ToComplete.Quantity > 0;
    }
}
"#;
        let index = index_snippet(code);
        assert!(
            index
                .by_identity
                .get("m:Complete:Quantity")
                .is_some_and(|occs| !occs.is_empty()),
            "expected chained field usage, keys: {:?}",
            index.by_identity.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn primitive_type_usage_resolves_none() {
        let index = SymbolIndex::default();
        let local_types: HashMap<String, String> = HashMap::new();
        let usage = IndexedUsage {
            name: "int".to_string(),
            uri: "file:///test.c".to_string(),
            span: Span::new(Position::new(1, 0, 0), Position::new(1, 3, 3)),
            role: UsageRole::Type,
            enclosing_class: None,
            enclosing_method_line: None,
            object_name: None,
            profiles: PROFILE_BOTH,
        };
        assert_eq!(index.resolve_usage_identity(&usage, &local_types), None);
    }

    #[test]
    fn modded_class_super_call_resolves_to_origin_member() {
        let base_code = "class X\n{\n    static bool Check(int a) { return true; }\n}\n";
        let mod_code = "modded class X\n{\n    override static bool Check(int a)\n    {\n        return super.Check(a);\n    }\n}\n";
        let base_uri = "file:///base/X.c";
        let mod_uri = "file:///mod/X.c";
        let mut index = SymbolIndex::default();
        index_program(&parse_code(base_code), base_uri, &mut index);
        index_program(&parse_code(mod_code), mod_uri, &mut index);
        index.resolve_identities();

        let occs = index
            .by_identity
            .get("m:X:Check")
            .expect("super.Check should resolve to origin member");
        assert!(
            occs.iter()
                .any(|(uri, span)| uri == mod_uri && span.start.line == 5),
            "expected super.Check usage in {mod_uri} at line 5, got {:?}",
            occs
        );

        // Synthetic usage as built by lsp.rs references at `super.Check`.
        let synthetic = IndexedUsage {
            name: "Check".to_string(),
            uri: mod_uri.to_string(),
            span: Span::new(Position::new(0, 0, 0), Position::new(0, 0, 0)),
            role: UsageRole::MemberMember,
            enclosing_class: Some("X".to_string()),
            enclosing_method_line: Some(3),
            object_name: Some("super".to_string()),
            profiles: PROFILE_BOTH,
        };
        let local_types = HashMap::new();
        assert_eq!(
            index.resolve_usage_identity(&synthetic, &local_types),
            Some("m:X:Check".to_string())
        );
    }

    #[test]
    fn normal_inherited_super_call_resolves_to_base_member() {
        let code = "class Base\n{\n    static void BaseMethod() {}\n}\nclass Child extends Base\n{\n    void F()\n    {\n        super.BaseMethod();\n    }\n}\n";
        let index = index_snippet(code);
        let occs = index
            .by_identity
            .get("m:Base:BaseMethod")
            .expect("super.BaseMethod should resolve to base member");
        assert!(
            occs.iter()
                .any(|(uri, span)| uri == "file:///test.c" && span.start.line == 9),
            "expected super.BaseMethod usage at line 9, got {:?}",
            occs
        );

        let synthetic = IndexedUsage {
            name: "BaseMethod".to_string(),
            uri: "file:///test.c".to_string(),
            span: Span::new(Position::new(0, 0, 0), Position::new(0, 0, 0)),
            role: UsageRole::MemberMember,
            enclosing_class: Some("Child".to_string()),
            enclosing_method_line: Some(7),
            object_name: Some("super".to_string()),
            profiles: PROFILE_BOTH,
        };
        let local_types = HashMap::new();
        assert_eq!(
            index.resolve_usage_identity(&synthetic, &local_types),
            Some("m:Base:BaseMethod".to_string())
        );
    }

    #[test]
    fn modded_class_with_explicit_extends_super_resolves_to_parent() {
        let base_code = "class X { static void Check() {} }\nclass Y { static void Check() {} }\n";
        let mod_code = "modded class X extends Y\n{\n    override static void Check()\n    {\n        return super.Check();\n    }\n}\n";
        let base_uri = "file:///base/XY.c";
        let mod_uri = "file:///mod/X.c";
        let mut index = SymbolIndex::default();
        index_program(&parse_code(base_code), base_uri, &mut index);
        index_program(&parse_code(mod_code), mod_uri, &mut index);
        index.resolve_identities();

        let occs = index
            .by_identity
            .get("m:Y:Check")
            .expect("super.Check in modded X extends Y should resolve to Y");
        assert!(
            occs.iter().any(|(uri, _)| uri == mod_uri),
            "expected usage in {mod_uri}, got {:?}",
            occs
        );
    }

    #[test]
    fn implicit_class_cast_resolves_static_call() {
        let code = r#"
class Class
{
    static Class Cast(Class from) { return from; }
}
class ItemBase {}
class User
{
    void F(ItemBase obj)
    {
        ItemBase.Cast(obj);
    }
}
"#;
        let index = index_snippet(code);
        let usages = index.usages_for_identity("m:Class:Cast");
        assert!(
            usages.iter().any(|u| u.role == UsageRole::MemberMember),
            "expected Cast usage on implicit Class root, keys: {:?}",
            index.by_identity.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn implicit_class_members_resolve_on_instances_and_this() {
        let code = r#"
class Class
{
    static Class Cast(Class from) { return from; }
    static bool CastTo(out Class to, Class from) { to = from; return true; }
    string ToString() { return ""; }
}
class ItemBase {}
class Holder
{
    void F(ItemBase item, Class obj)
    {
        item.Cast(obj);
        this.ToString();
        Class.CastTo(obj, obj);
    }
}
"#;
        let index = index_snippet(code);
        assert!(
            !index.usages_for_identity("m:Class:Cast").is_empty(),
            "instance Cast should resolve via implicit Class root"
        );
        assert!(
            index
                .usages_for_identity("m:Class:ToString")
                .iter()
                .any(|u| u.role == UsageRole::MemberMember),
            "this.ToString should resolve via implicit Class root"
        );
        assert!(
            index
                .usages_for_identity("m:Class:CastTo")
                .iter()
                .any(|u| u.role == UsageRole::MemberMember),
            "Class.CastTo should resolve to Class member"
        );
    }

    #[test]
    fn explicit_parent_member_takes_priority_over_implicit_class() {
        let code = r#"
class Class { static Class Cast(Class from) { return from; } }
class Base { void Cast(Class from) {} }
class Child extends Base {}
class User { void F(Child c, Class obj) { c.Cast(obj); } }
"#;
        let index = index_snippet(code);
        assert!(
            index
                .usages_for_identity("m:Base:Cast")
                .iter()
                .any(|u| u.role == UsageRole::MemberMember),
            "explicit parent override should win"
        );
        assert!(
            index.usages_for_identity("m:Class:Cast").is_empty(),
            "implicit Class root must not shadow explicit parent member"
        );
    }

    #[test]
    fn missing_class_root_keeps_unresolved_member_behavior() {
        let code = r#"
class Plain {}
class User { void F(Plain item) { item.Cast(item); } }
"#;
        let index = index_snippet(code);
        assert!(
            !index.by_identity.contains_key("m:Class:Cast"),
            "without a Class declaration, Cast must stay unresolved"
        );
        assert!(index.usages_for_identity("m:Class:Cast").is_empty());
    }
}

#[cfg(test)]
mod call_hierarchy_tests {
    use super::{index_program, SymbolIndex};
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use std::collections::{HashMap, HashSet};

    fn parse_code(code: &str) -> crate::parser::Program {
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        parser.parse().expect("snippet should parse")
    }

    fn index_snippet(code: &str) -> SymbolIndex {
        let mut index = SymbolIndex::default();
        index_program(&parse_code(code), "file:///test.c", &mut index);
        index.resolve_identities();
        index
    }

    #[test]
    fn outgoing_and_incoming_group_call_spans() {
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
        let index = index_snippet(code);
        let uri = "file:///test.c";

        let outgoing = index.outgoing_calls_for(uri, 3, None);
        assert_eq!(outgoing.len(), 2, "{:?}", outgoing);
        assert_eq!(outgoing[0].identity, "m:A:Middle");
        assert_eq!(outgoing[0].declaration.symbol.span.start.line, 9);
        assert_eq!(
            outgoing[0]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![5, 6]
        );
        assert_eq!(outgoing[1].identity, "m:A:Helper");
        assert_eq!(
            outgoing[1]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![7]
        );

        let middle_outgoing = index.outgoing_calls_for(uri, 9, None);
        assert_eq!(middle_outgoing.len(), 1);
        assert_eq!(middle_outgoing[0].identity, "m:A:Helper");
        assert_eq!(
            middle_outgoing[0]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![11]
        );

        let usages = index.usages_for_identity("m:A:Helper");
        assert_eq!(
            usages
                .iter()
                .map(|usage| usage.span.start.line)
                .collect::<Vec<_>>(),
            vec![7, 11]
        );

        let incoming = index.incoming_calls_for("m:A:Helper");
        assert_eq!(incoming.len(), 2, "{:?}", incoming);
        assert_eq!(incoming[0].identity, "m:A:Start");
        assert_eq!(incoming[0].declaration.symbol.span.start.line, 3);
        assert_eq!(
            incoming[0]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![7]
        );
        assert_eq!(incoming[1].identity, "m:A:Middle");
        assert_eq!(incoming[1].declaration.symbol.span.start.line, 9);
        assert_eq!(
            incoming[1]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![11]
        );
    }

    #[test]
    fn top_level_functions_are_callable() {
        let code = r#"void GlobalOne()
{
    GlobalTwo();
}
void GlobalTwo() {}
"#;
        let index = index_snippet(code);
        let uri = "file:///test.c";

        let outgoing = index.outgoing_calls_for(uri, 1, None);
        assert_eq!(outgoing.len(), 1, "{:?}", outgoing);
        assert_eq!(outgoing[0].identity, "g:GlobalTwo");
        assert_eq!(outgoing[0].declaration.symbol.span.start.line, 5);
        assert_eq!(
            outgoing[0]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![3]
        );

        let incoming = index.incoming_calls_for("g:GlobalTwo");
        assert_eq!(incoming.len(), 1, "{:?}", incoming);
        assert_eq!(incoming[0].identity, "g:GlobalOne");
        assert_eq!(
            incoming[0]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![3]
        );
    }

    #[test]
    fn modded_override_and_super_use_shared_identity() {
        let base_uri = "file:///base/X.c";
        let mod_uri = "file:///mod/X.c";
        let base_code = r#"class X
{
    void CallBase()
    {
        Check();
    }
    void Check() {}
}
"#;
        let mod_code = r#"modded class X
{
    override void Check()
    {
        super.Check();
    }
}
"#;
        let mut index = SymbolIndex::default();
        index_program(&parse_code(base_code), base_uri, &mut index);
        index_program(&parse_code(mod_code), mod_uri, &mut index);
        index.resolve_identities();

        let usages = index.usages_for_identity("m:X:Check");
        assert_eq!(usages.len(), 2, "{:?}", usages);
        assert!(usages.iter().any(|u| u.uri == base_uri && u.span.start.line == 5));
        assert!(usages.iter().any(|u| u.uri == mod_uri && u.span.start.line == 5));

        let incoming = index.incoming_calls_for("m:X:Check");
        assert_eq!(incoming.len(), 2, "{:?}", incoming);
        assert!(
            incoming
                .iter()
                .any(|target| target.identity == "m:X:CallBase"
                    && target.declaration.uri == base_uri)
        );
        assert!(
            incoming
                .iter()
                .any(|target| target.identity == "m:X:Check"
                    && target.declaration.uri == mod_uri)
        );

        // Super in a modded override prefers the base/plain declaration even
        // when the caller's module has a modded declaration (no self-edge).
        let outgoing = index.outgoing_calls_for(mod_uri, 3, Some("modB"));
        assert_eq!(outgoing.len(), 1, "{:?}", outgoing);
        assert_eq!(outgoing[0].identity, "m:X:Check");
        assert_eq!(outgoing[0].declaration.uri, base_uri);
        assert_eq!(outgoing[0].spans[0].start.line, 5);

        assert!(
            index.outgoing_calls_for(base_uri, 7, None).is_empty(),
            "Check() body has no calls"
        );
    }

    #[test]
    fn declaration_prefers_target_module_then_deterministic_uri() {
        let base_uri = "file:///base/X.c";
        let mod_uri = "file:///mod/X.c";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            base_uri,
            "class X { void Check() {} }\n",
            &empty,
            true,
            Some("modA".to_string()),
        );
        index.index_text_with_options(
            mod_uri,
            "modded class X { override void Check() {} }\n",
            &empty,
            true,
            Some("modB".to_string()),
        );
        index.resolve_identities();

        let by_uri = index
            .declaration_for_identity("m:X:Check", None)
            .expect("base declaration");
        assert_eq!(by_uri.uri, base_uri);

        let modb = index
            .declaration_for_identity("m:X:Check", Some("modB"))
            .expect("modB declaration");
        assert_eq!(modb.uri, mod_uri);

        let moda = index
            .declaration_for_identity("m:X:Check", Some("modA"))
            .expect("modA declaration");
        assert_eq!(moda.uri, base_uri);

        assert!(
            index
                .declaration_for_identity("g:Check", Some("modA"))
                .is_none(),
            "methods are not global functions"
        );
    }

    #[test]
    fn override_family_aggregates_incoming_from_base_and_derived() {
        let code = r#"class Base
{
    void M() {}
}
class Derived extends Base
{
    override void M() {}
}
class Caller
{
    void Run()
    {
        Base b;
        Derived d;
        b.M();
        d.M();
    }
}
"#;
        let index = index_snippet(code);
        let family = index.call_hierarchy_family_identities("m:Base:M");
        assert_eq!(
            family,
            vec!["m:Base:M".to_string(), "m:Derived:M".to_string()]
        );
        assert_eq!(
            index.call_hierarchy_family_identities("m:Derived:M"),
            family
        );

        for identity in ["m:Base:M", "m:Derived:M"] {
            let incoming = index.incoming_calls_for(identity);
            assert_eq!(incoming.len(), 1, "{identity}: {:?}", incoming);
            assert_eq!(incoming[0].identity, "m:Caller:Run");
            assert_eq!(
                incoming[0]
                    .spans
                    .iter()
                    .map(|span| span.start.line)
                    .collect::<Vec<_>>(),
                vec![15, 16]
            );
        }

        let outgoing = index.outgoing_calls_for("file:///test.c", 11, None);
        assert_eq!(outgoing.len(), 2, "{:?}", outgoing);
        assert_eq!(outgoing[0].identity, "m:Base:M");
        assert_eq!(outgoing[0].declaration.symbol.span.start.line, 3);
        assert_eq!(
            outgoing[0]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![15]
        );
        assert_eq!(outgoing[1].identity, "m:Derived:M");
        assert_eq!(outgoing[1].declaration.symbol.span.start.line, 7);
        assert_eq!(
            outgoing[1]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![16]
        );
    }

    #[test]
    fn normal_derived_super_prefers_base_declaration() {
        let code = r#"class Base
{
    void M() {}
}
class Derived extends Base
{
    override void M()
    {
        super.M();
    }
}
"#;
        let index = index_snippet(code);
        let outgoing = index.outgoing_calls_for("file:///test.c", 7, None);
        assert_eq!(outgoing.len(), 1, "{:?}", outgoing);
        assert_eq!(outgoing[0].identity, "m:Base:M");
        assert_eq!(outgoing[0].declaration.symbol.span.start.line, 3);
        assert_eq!(
            outgoing[0]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![9]
        );

        // Base implementation itself has no outgoing calls.
        assert!(index.outgoing_calls_for("file:///test.c", 3, None).is_empty());
    }

    #[test]
    fn declaration_prefers_transitive_dependency_module() {
        let uri_a = "file:///modA/4_World/X.c";
        let uri_d = "file:///modD/4_World/X.c";
        let empty: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        index.index_text_with_options(
            uri_a,
            "class X { void Check() {} }\n",
            &empty,
            true,
            Some("modA".to_string()),
        );
        index.index_text_with_options(
            uri_d,
            "class X { void Check() {} }\n",
            &empty,
            true,
            Some("modD".to_string()),
        );
        let mut deps: HashMap<String, HashSet<String>> = HashMap::new();
        deps.insert(
            "modC".to_string(),
            ["modB".to_string()].into_iter().collect(),
        );
        deps.insert(
            "modB".to_string(),
            ["modA".to_string()].into_iter().collect(),
        );
        index.set_module_dependencies_for_test(deps);

        let decl = index
            .declaration_for_identity("m:X:Check", Some("modC"))
            .expect("transitive dependency declaration");
        assert_eq!(decl.uri, uri_a);
    }

    #[test]
    fn usage_names_index_is_cleared_on_remove_and_reindex() {
        let uri = "file:///test.c";
        let empty: HashSet<String> = HashSet::new();
        let code1 = "class A\n{\n    void Run()\n    {\n        Old();\n    }\n    void Old() {}\n}\n";
        let mut index = SymbolIndex::default();
        index.index_text_with_options(uri, code1, &empty, true, None);
        index.resolve_identities();
        let outgoing = index.outgoing_calls_for(uri, 3, None);
        assert_eq!(outgoing.len(), 1, "{:?}", outgoing);
        assert_eq!(outgoing[0].identity, "m:A:Old");
        assert!(
            index
                .usage_names_by_method
                .contains_key(&(uri.to_string(), 3))
        );

        index.remove_file(uri);
        assert!(index.usage_names_by_method.is_empty());
        assert!(index.outgoing_calls_for(uri, 3, None).is_empty());

        let code2 = "class A\n{\n    void Run()\n    {\n        New();\n    }\n    void New() {}\n}\n";
        index.index_text_with_options(uri, code2, &empty, true, None);
        index.resolve_identities();
        let outgoing = index.outgoing_calls_for(uri, 3, None);
        assert_eq!(outgoing.len(), 1, "{:?}", outgoing);
        assert_eq!(outgoing[0].identity, "m:A:New");
        assert!(
            !index
                .usage_names_by_method
                .get(&(uri.to_string(), 3))
                .is_some_and(|names| names.contains("Old")),
            "stale usage name after reindex"
        );
    }

    #[test]
    fn tutorial_fixture_base_get_health_has_derived_incoming_call() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = manifest.join("examples/tutorial-mod");
        let deps = manifest.join("examples/tutorial-deps");
        let ws = crate::workspace::Workspace::build(&root, vec![deps], Vec::new());
        let index = SymbolIndex::build(&ws);
        let incoming = index.incoming_calls_for("m:TutorialBase:GetHealth");
        assert!(
            incoming.iter().any(|target| {
                target.identity == "m:TutorialMod:Init"
                    && target
                        .spans
                        .iter()
                        .any(|span| span.start.line == 90)
            }),
            "expected stored.GetHealth() through override family, got {:?}",
            incoming
        );
    }
}

#[cfg(test)]
mod class_parent_recompute_tests {
    use super::{
        FileIndexData, SymbolIndex, PROFILE_BOTH, PROFILE_CLIENT, PROFILE_SERVER,
    };
    use std::collections::HashSet;

    fn apply(index: &mut SymbolIndex, uri: &str, code: &str, module: &str) {
        let empty: HashSet<String> = HashSet::new();
        index.index_text_with_options(uri, code, &empty, true, Some(module.to_string()));
    }

    #[test]
    fn modded_reindex_preserves_origin_parent() {
        let base_uri = "file:///exp/4_World/eAIBase.c";
        let mod_uri = "file:///osd/4_World/OSD_QuestBotNpc.c";
        let base_code = "class eAIBase : PlayerBase {}\n";
        let mod_code = "modded class eAIBase { void M() {} }\n";
        let mut index = SymbolIndex::default();
        apply(&mut index, base_uri, base_code, "exp");
        apply(&mut index, mod_uri, mod_code, "osd");
        assert_eq!(
            index.class_parents.get("eAIBase"),
            Some(&Some("PlayerBase".to_string()))
        );

        // Reindex the modded file (remove + apply), like startup pending edit.
        index.remove_file(mod_uri);
        assert_eq!(
            index.class_parents.get("eAIBase"),
            Some(&Some("PlayerBase".to_string()))
        );
        apply(&mut index, mod_uri, mod_code, "osd");
        assert_eq!(
            index.class_parents.get("eAIBase"),
            Some(&Some("PlayerBase".to_string()))
        );
        assert_eq!(
            index.environment().class_parents.get("eAIBase"),
            Some(&Some("PlayerBase".to_string()))
        );
        assert_eq!(
            index.class_decl_parent_in_uri("eAIBase", base_uri),
            Some(Some("PlayerBase".to_string()))
        );
        assert!(index.class_decl_parent_in_uri("eAIBase", mod_uri).is_some());
    }

    #[test]
    fn several_modded_files_and_explicit_extends() {
        let base_uri = "file:///a/base.c";
        let mod1_uri = "file:///b/mod1.c";
        let mod2_uri = "file:///c/mod2.c";
        let mod3_uri = "file:///d/mod3.c";
        let base_code = "class X : P {}\n";
        let mod_code = "modded class X { void M() {} }\n";
        let mod_extends_code = "class Y {}\nmodded class X extends Y { void M2() {} }\n";
        let mut index = SymbolIndex::default();
        apply(&mut index, base_uri, base_code, "m");
        apply(&mut index, mod1_uri, mod_code, "m");
        apply(&mut index, mod2_uri, mod_code, "m");
        apply(&mut index, mod3_uri, mod_extends_code, "m");
        // Explicit `extends Y` overwrites the origin's `P` in URI order.
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("Y".to_string()))
        );

        index.remove_file(mod3_uri);
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("P".to_string()))
        );
        apply(&mut index, mod3_uri, mod_extends_code, "m");
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("Y".to_string()))
        );

        // Repeated remove/reindex stays stable.
        index.remove_file(mod3_uri);
        index.remove_file(mod3_uri);
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("P".to_string()))
        );
        apply(&mut index, mod3_uri, mod_extends_code, "m");
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("Y".to_string()))
        );
    }

    #[test]
    fn removing_plain_base_leaves_modded_none_or_removes_key() {
        let base_uri = "file:///a/base.c";
        let mod_uri = "file:///b/mod.c";
        let mut index = SymbolIndex::default();
        apply(&mut index, base_uri, "class X : P {}\n", "m");
        apply(&mut index, mod_uri, "modded class X { void M() {} }\n", "m");
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("P".to_string()))
        );

        index.remove_file(base_uri);
        // Only `modded class X` remains: full merge gives `None`.
        assert_eq!(index.class_parents.get("X"), Some(&None));

        index.remove_file(mod_uri);
        assert!(!index.class_parents.contains_key("X"));
    }

    #[test]
    fn duplicate_plain_classes_recompute_remaining_parent() {
        let a_uri = "file:///a/X.c";
        let c_uri = "file:///c/X.c";
        let mut index = SymbolIndex::default();
        apply(&mut index, a_uri, "class X : P1 {}\n", "ma");
        apply(&mut index, c_uri, "class X : P2 {}\n", "mc");
        // URI order: C overwrites A.
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("P2".to_string()))
        );
        index.remove_file(a_uri);
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("P2".to_string()))
        );
        index.remove_file(c_uri);
        assert!(!index.class_parents.contains_key("X"));

        let mut index = SymbolIndex::default();
        apply(&mut index, a_uri, "class X : P1 {}\n", "ma");
        apply(&mut index, c_uri, "class X : P2 {}\n", "mc");
        index.remove_file(c_uri);
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("P1".to_string()))
        );
        index.remove_file(a_uri);
        assert!(!index.class_parents.contains_key("X"));
    }

    #[test]
    fn template_params_and_type_aliases_survive_other_declaration_removal() {
        let box_uri = "file:///a/Box.c";
        let mod_uri = "file:///b/Mod.c";
        let mut index = SymbolIndex::default();
        apply(
            &mut index,
            box_uri,
            "class Box<Class T> { T Value; }\n",
            "m",
        );
        apply(
            &mut index,
            mod_uri,
            "modded class Box { void M() {} }\n",
            "m",
        );
        assert_eq!(
            index.class_template_params.get("Box"),
            Some(&vec!["T".to_string()])
        );

        index.remove_file(mod_uri);
        assert_eq!(
            index.class_template_params.get("Box"),
            Some(&vec!["T".to_string()])
        );
        apply(
            &mut index,
            mod_uri,
            "modded class Box { void M() {} }\n",
            "m",
        );
        assert_eq!(
            index.class_template_params.get("Box"),
            Some(&vec!["T".to_string()])
        );

        index.remove_file(box_uri);
        assert!(!index.class_template_params.contains_key("Box"));

        // Type aliases: last URI wins, removal restores the remaining one.
        let alias_a = "file:///a/Alias.c";
        let alias_c = "file:///c/Alias.c";
        let mut index = SymbolIndex::default();
        apply(&mut index, alias_a, "typedef array<string> TStrings;\n", "ma");
        apply(&mut index, alias_c, "typedef array<int> TStrings;\n", "mc");
        assert_eq!(
            index
                .type_aliases
                .get("TStrings")
                .map(crate::parser::type_ref_display),
            Some("array<int>".to_string())
        );
        index.remove_file(alias_c);
        assert_eq!(
            index
                .type_aliases
                .get("TStrings")
                .map(crate::parser::type_ref_display),
            Some("array<string>".to_string())
        );
        index.remove_file(alias_a);
        assert!(!index.type_aliases.contains_key("TStrings"));
    }

    #[test]
    fn remove_file_clears_new_in_memory_maps() {
        let base_uri = "file:///a/base.c";
        let mod_uri = "file:///b/mod.c";
        let mut index = SymbolIndex::default();
        apply(&mut index, base_uri, "class X : P {}\n", "m");
        apply(&mut index, mod_uri, "modded class X { void M() {} }\n", "m");
        assert!(!index.class_ops_by_name.is_empty());

        index.remove_file(base_uri);
        index.remove_file(mod_uri);
        assert!(index.class_ops_by_name.is_empty());
        assert!(index.template_params_by_name.is_empty());
        assert!(index.type_aliases_by_name.is_empty());
        assert!(index.class_op_names_by_uri.is_empty());
        assert!(index.template_params_names_by_uri.is_empty());
        assert!(index.type_alias_names_by_uri.is_empty());
        assert!(!index.class_decl_parents.contains_key("X"));
        assert!(!index.class_parents.contains_key("X"));

        // Reapply after a double remove works from a clean state.
        apply(&mut index, base_uri, "class X : P {}\n", "m");
        assert_eq!(
            index.class_parents.get("X"),
            Some(&Some("P".to_string()))
        );
    }

    fn profile_sets() -> Vec<(HashSet<String>, u8)> {
        let client: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        vec![(client, PROFILE_CLIENT), (server, PROFILE_SERVER)]
    }

    #[test]
    fn profile_masks_split_ifdef_branches_and_merge_shared_code() {
        let code = "class Shared { void Common() {} }\n#ifdef SERVER\nclass ServerOnly : ServerBase { void ServerMethod() {} }\n#else\nclass ClientOnly : ClientBase { void ClientMethod() {} }\n#endif\nclass X\n{\n#ifdef SERVER\n    void S() {}\n#else\n    void C() {}\n#endif\n}\n";
        let uri = "file:///mod/X.c";
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(
            uri,
            code,
            &profile_sets(),
            true,
            Some("/mod/config.cpp".to_string()),
        );

        let server_method = index.lookup("ServerMethod");
        assert_eq!(server_method.len(), 1);
        assert_eq!(server_method[0].profiles, PROFILE_SERVER);
        let client_method = index.lookup("ClientMethod");
        assert_eq!(client_method.len(), 1);
        assert_eq!(client_method[0].profiles, PROFILE_CLIENT);
        assert_eq!(index.lookup("Common")[0].profiles, PROFILE_BOTH);
        assert_eq!(index.lookup("Shared")[0].profiles, PROFILE_BOTH);
        assert_eq!(index.lookup("X")[0].profiles, PROFILE_BOTH);

        assert!(index.lookup_in_profile("ServerMethod", PROFILE_CLIENT).is_empty());
        assert_eq!(index.lookup_in_profile("ServerMethod", PROFILE_SERVER).len(), 1);
        assert_eq!(index.lookup_in_profile("ServerMethod", PROFILE_BOTH).len(), 1);
        assert_eq!(index.lookup_in_profile("Common", PROFILE_CLIENT).len(), 1);

        let server_usages = index.by_usage.get("ServerBase").expect("ServerBase usage");
        assert!(server_usages.iter().all(|u| u.profiles == PROFILE_SERVER));
        let client_usages = index.by_usage.get("ClientBase").expect("ClientBase usage");
        assert!(client_usages.iter().all(|u| u.profiles == PROFILE_CLIENT));
    }

    #[test]
    fn class_parent_in_profile_uses_profile_branch_and_recomputes() {
        let code = "#ifdef SERVER\nclass A : ServerBase {}\nclass Man : ManBase {}\n#else\nclass A : ClientBase {}\nclass Man : InventoryBase {}\n#endif\n";
        let uri = "file:///mod/A.c";
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(uri, code, &profile_sets(), true, None);

        assert_eq!(
            index.class_parent_in_profile("A", PROFILE_CLIENT).as_deref(),
            Some("ClientBase")
        );
        assert_eq!(
            index.class_parent_in_profile("A", PROFILE_SERVER).as_deref(),
            Some("ServerBase")
        );
        assert_eq!(
            index.class_parent_in_profile("Man", PROFILE_CLIENT).as_deref(),
            Some("InventoryBase")
        );
        assert_eq!(
            index.class_parent_in_profile("Man", PROFILE_SERVER).as_deref(),
            Some("ManBase")
        );
        assert!(index.class_parent_in_profile("A", 0).is_none());
        // Union keeps working; the server branch was parsed last.
        assert_eq!(
            index.class_parents.get("A"),
            Some(&Some("ServerBase".to_string()))
        );
        assert_eq!(
            index.class_parent_in_profile("A", PROFILE_BOTH).as_deref(),
            Some("ServerBase")
        );
        assert_eq!(index.class_decl_profiles_in_uri("A", uri), PROFILE_BOTH);
        assert_eq!(
            index.class_decl_parents_in_profile("A", PROFILE_CLIENT),
            vec![(uri.to_string(), Some("ClientBase".to_string()))]
        );
        assert_eq!(
            index.class_decl_parents_in_profile("A", PROFILE_SERVER),
            vec![(uri.to_string(), Some("ServerBase".to_string()))]
        );
        assert!(
            index
                .lookup("A")
                .iter()
                .any(|occ| occ.profiles == PROFILE_CLIENT)
        );
        assert!(
            index
                .lookup("A")
                .iter()
                .any(|occ| occ.profiles == PROFILE_SERVER)
        );

        index.remove_file(uri);
        assert!(index.class_parent_in_profile("A", PROFILE_CLIENT).is_none());
        assert!(index.class_parent_in_profile("A", PROFILE_SERVER).is_none());
        assert!(index.class_parent_in_profile("A", PROFILE_BOTH).is_none());
        assert!(!index.class_parents.contains_key("A"));
    }

    #[test]
    fn modded_class_does_not_override_origin_parent_per_profile() {
        let base_uri = "file:///base/A.c";
        let mod_uri = "file:///mod/A.c";
        let mut index = SymbolIndex::default();
        apply(&mut index, base_uri, "class A : Base {}\n", "m");
        let mod_code = "#ifdef SERVER\nmodded class A extends ServerBase { void M() {} }\n#else\nmodded class A { void M() {} }\n#endif\n";
        index.index_text_multi_profiles(mod_uri, mod_code, &profile_sets(), true, Some("m".to_string()));
        assert_eq!(
            index.class_parent_in_profile("A", PROFILE_CLIENT).as_deref(),
            Some("Base")
        );
        assert_eq!(
            index.class_parent_in_profile("A", PROFILE_SERVER).as_deref(),
            Some("ServerBase")
        );

        index.remove_file(mod_uri);
        assert_eq!(
            index.class_parent_in_profile("A", PROFILE_CLIENT).as_deref(),
            Some("Base")
        );
        assert_eq!(
            index.class_parent_in_profile("A", PROFILE_SERVER).as_deref(),
            Some("Base")
        );
        index.index_text_multi_profiles(mod_uri, mod_code, &profile_sets(), true, Some("m".to_string()));
        assert_eq!(
            index.class_parent_in_profile("A", PROFILE_CLIENT).as_deref(),
            Some("Base")
        );
        assert_eq!(
            index.class_parent_in_profile("A", PROFILE_SERVER).as_deref(),
            Some("ServerBase")
        );
    }

    #[test]
    fn dedup_merges_profile_masks_for_duplicate_declarations() {
        let code = "class X : Base { void M() {} }\n";
        let program = super::parse_program(code, &HashSet::new()).expect("parse");
        let mut data = FileIndexData {
            uri: "file:///x.c".to_string(),
            ..Default::default()
        };
        super::index_program_into(&program, &mut data, true, true, PROFILE_CLIENT);
        super::index_program_into(&program, &mut data, true, true, PROFILE_SERVER);
        data.dedup();
        assert_eq!(data.symbols.len(), 2);
        assert!(
            data.symbol_profiles.iter().all(|mask| *mask == PROFILE_BOTH),
            "{:?}",
            data.symbol_profiles
        );
        assert_eq!(data.usages.len(), 1);
        assert!(
            data.usage_profiles.iter().all(|mask| *mask == PROFILE_BOTH),
            "{:?}",
            data.usage_profiles
        );
        assert!(data.usages.iter().all(|usage| usage.profiles == PROFILE_BOTH));
        assert_eq!(data.class_parent_ops.len(), 1);
        assert_eq!(data.class_parent_profiles, vec![PROFILE_BOTH]);
        assert_eq!(data.class_decl_parents.len(), 1);
        assert_eq!(data.class_decl_parent_masks, vec![PROFILE_BOTH]);
    }
}

#[cfg(test)]
mod module_resolution_tests {
    use super::*;
    use crate::parser::type_ref_display;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "enf-lsp-index-test-{}-{}-{}",
                tag,
                std::process::id(),
                id
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            TestTempDir { path }
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_file(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn typedef_of_template_maps_to_template_class() {
        use std::collections::HashSet;
        let code = r#"
class Param4<Class T1, Class T2, Class T3, Class T4> {
    T1 param1;
    T2 param2;
    T3 param3;
    T4 param4;
}
typedef Param4<int, string, string, string> ChatMessageEventParams;
"#;
        let program = parse_program(code, &HashSet::new()).expect("should parse");
        let mut index = SymbolIndex::default();
        index_program(&program, "file:///test.c", &mut index);
        let env = index.environment();
        assert_eq!(
            env.class_parents.get("ChatMessageEventParams"),
            Some(&Some("Param4".to_string()))
        );
        assert!(env.has_member("ChatMessageEventParams", "param3"));
    }

    #[test]
    fn reference_field_names_follows_inheritance_and_modifier() {
        use std::collections::HashSet;
        let code = r#"
class Base {
    reference string m_Label;
    int m_NotReference;
}
class Child extends Base {
    reference int m_Count;
}
"#;
        let program = parse_program(code, &HashSet::new()).expect("should parse");
        let mut index = SymbolIndex::default();
        index_program(&program, "file:///test.c", &mut index);
        let fields = index.reference_field_names("Child");
        assert!(fields.contains("m_Label"), "{:?}", fields);
        assert!(fields.contains("m_Count"), "{:?}", fields);
        assert!(!fields.contains("m_NotReference"), "{:?}", fields);
    }

    #[test]
    fn duplicate_class_prefers_required_addon_module() {
        let tmp = TestTempDir::new("dup-reqaddons");
        let root = &tmp.path;
        // Legacy mod (alphabetically earlier URI than ModDep).
        write_file(
            &root.join("src/mods/ModLegacy/config.cpp"),
            r#"class CfgPatches { class ModLegacy { requiredAddons[] = {}; }; };
class CfgMods { class ModLegacy { class defs {
    class worldScriptModule { files[] = { "ModLegacy/4_World" }; };
}; }; };"#,
        );
        write_file(
            &root.join("src/mods/ModLegacy/4_World/Shared.c"),
            "class Shared { int legacyField; }",
        );
        // Required dependency module.
        write_file(
            &root.join("src/mods/ModDep/config.cpp"),
            r#"class CfgPatches { class ModDep { requiredAddons[] = {}; }; };
class CfgMods { class ModDep { class defs {
    class worldScriptModule { files[] = { "ModDep/4_World" }; };
}; }; };"#,
        );
        write_file(
            &root.join("src/mods/ModDep/4_World/Shared.c"),
            "class Shared { int depField; }",
        );
        // Consumer depends on ModDep but declares no Shared itself.
        write_file(
            &root.join("src/mods/ModConsumer/config.cpp"),
            r#"class CfgPatches { class ModConsumer { requiredAddons[] = { "ModDep" }; }; };
class CfgMods { class ModConsumer { class defs {
    class worldScriptModule { files[] = { "ModConsumer/4_World" }; };
}; }; };"#,
        );
        let target = root.join("src/mods/ModConsumer/4_World/User.c");
        write_file(&target, "class User { void F(Shared s) { int x = s.depField; } }");

        let ws = Workspace::build(&root, Vec::new(), Vec::new());
        let index = SymbolIndex::build(&ws);
        let uri = url::Url::from_file_path(&target).unwrap().to_string();
        let env = index.environment_for_uri(&uri);
        let fields = env.class_member_types.get("Shared").expect("Shared members");
        assert!(fields.contains_key("depField"), "expected dependency module members, got {:?}", fields);
        assert!(!fields.contains_key("legacyField"), "{:?}", fields);
    }

    #[test]
    fn dependency_usages_are_skipped_by_default() {
        let tmp = TestTempDir::new("dep-usages");
        let root = tmp.path.to_path_buf();
        let proj = root.join("src/Proj/4_World");
        let dep = root.join("dep/scripts");
        write_file(
            &proj.join("Proj.c"),
            "class ProjClass { void F() { int projLocal = 1; projLocal = 2; } }",
        );
        write_file(
            &dep.join("Dep.c"),
            "class DepClass { void G() { int depLocal = 1; depLocal = 2; } }",
        );
        let mut ws = Workspace::default();
        ws.root = root;
        ws.compiled_dirs.insert(proj);
        ws.dependency_roots = vec![dep];

        let idx_no = SymbolIndex::build_lenient_with_options(&[ws.clone()], false, false);
        assert!(idx_no.by_usage.contains_key("projLocal"));
        assert!(!idx_no.by_usage.contains_key("depLocal"));
        assert!(idx_no.lookup("DepClass").iter().any(|o| o.symbol.parent.is_none()));

        let idx_all = SymbolIndex::build_lenient_with_options(&[ws], true, false);
        assert!(idx_all.by_usage.contains_key("depLocal"));
    }

    #[test]
    fn index_text_multi_keeps_both_ifdef_branches_and_module() {
        let code = r#"
class X
{
    #ifdef SERVER
    void ServerMethod() {}
    #else
    void ClientMethod() {}
    #endif
}
"#;
        let d1: HashSet<String> = HashSet::new();
        let d2: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        let mut index = SymbolIndex::default();
        index.index_text_multi(
            "file:///mod/X.c",
            code,
            &[d1, d2],
            true,
            Some("/mod/config.cpp".to_string()),
        );
        assert!(index.lookup("ServerMethod").iter().any(|o| o.symbol.parent.as_deref() == Some("X")));
        assert!(index.lookup("ClientMethod").iter().any(|o| o.symbol.parent.as_deref() == Some("X")));
        assert_eq!(index.lookup("ServerMethod")[0].profiles, super::PROFILE_BOTH);
        assert_eq!(index.lookup("ClientMethod")[0].profiles, super::PROFILE_BOTH);
        assert_eq!(
            index.preferred_module_for_uri("file:///mod/X.c").as_deref(),
            Some("/mod/config.cpp")
        );
        assert!(index.file_env_signature("file:///mod/X.c").is_some());
    }

    #[test]
    fn env_signature_ignores_body_edits_but_not_declaration_changes() {
        let d: HashSet<String> = HashSet::new();
        let mut index = SymbolIndex::default();
        let uri = "file:///mod/A.c";
        let code1 = "class A { void F() { int x = 1; } }";
        let code2 = "class A { void F() { int x = 2; } }";
        let code3 = "class A { void F(int y) { int x = 2; } }";
        index.index_text_with_options(uri, code1, &d, true, None);
        let sig1 = index.file_env_signature(uri).unwrap();
        index.remove_file(uri);
        index.index_text_with_options(uri, code2, &d, true, None);
        let sig2 = index.file_env_signature(uri).unwrap();
        assert_eq!(sig1, sig2, "body-only edit must keep env signature");
        index.remove_file(uri);
        index.index_text_with_options(uri, code3, &d, true, None);
        let sig3 = index.file_env_signature(uri).unwrap();
        assert_ne!(sig1, sig3, "declaration change must change env signature");
    }

    #[test]
    fn duplicate_class_prefers_same_module() {
        let tmp = TestTempDir::new("dup-class");
        let root = &tmp.path;
        write_file(
            &root.join("src/mods/ModA/config.cpp"),
            r#"class CfgMods { class ModA { class defs {
                class worldScriptModule { files[] = { "ModA/4_World" }; };
            }; }; };"#,
        );
        write_file(
            &root.join("src/mods/ModB/config.cpp"),
            r#"class CfgMods { class ModB { class defs {
                class worldScriptModule { files[] = { "ModB/4_World" }; };
            }; }; };"#,
        );
        let file_a = root.join("src/mods/ModA/4_World/Quest.c");
        let file_b = root.join("src/mods/ModB/4_World/Quest.c");
        write_file(
            &file_a,
            "class Quest { array<DataA> m_Objectives; }\nclass DataA {}\n",
        );
        write_file(
            &file_b,
            "class Quest { array<DataB> m_Objectives; }\nclass DataB {}\n",
        );

        let ws = Workspace::build(&root, Vec::new(), Vec::new());
        let index = SymbolIndex::build(&ws);
        let uri_a = url::Url::from_file_path(&file_a).unwrap().to_string();
        let uri_b = url::Url::from_file_path(&file_b).unwrap().to_string();

        let env_a = index.environment_for_uri(&uri_a);
        let env_b = index.environment_for_uri(&uri_b);
        let type_a = env_a
            .class_member_types
            .get("Quest")
            .and_then(|m| m.get("m_Objectives"))
            .map(type_ref_display)
            .unwrap();
        let type_b = env_b
            .class_member_types
            .get("Quest")
            .and_then(|m| m.get("m_Objectives"))
            .map(type_ref_display)
            .unwrap();
        assert_eq!(type_a, "array<DataA>");
        assert_eq!(type_b, "array<DataB>");

        // Determinism: a fresh build resolves the same declarations.
        for _ in 0..3 {
            let rebuilt = SymbolIndex::build(&ws);
            let env_a = rebuilt.environment_for_uri(&uri_a);
            let type_a = env_a
                .class_member_types
                .get("Quest")
                .and_then(|m| m.get("m_Objectives"))
                .map(type_ref_display)
                .unwrap();
            assert_eq!(type_a, "array<DataA>");
        }
    }
    #[test]
    fn local_shadowing_and_this_member_use_scope_aware_identities() {
        use std::collections::HashSet;
        let code = "class A\n{\n    int x;\n    void F(int x)\n    {\n        x = 1;\n    }\n    void G()\n    {\n        x = 2;\n        this.x = 3;\n    }\n}\n";
        let program = parse_program(code, &HashSet::new()).expect("parse");
        let uri = "file:///test.c";
        let mut index = SymbolIndex::default();
        index_program(&program, uri, &mut index);
        index.resolve_identities();

        let lines: Vec<&str> = code.lines().collect();
        let f_line = lines.iter().position(|l| l.contains("void F")).unwrap() + 1;
        let local_identity = format!("l:{}:{}:x", uri, f_line);
        assert!(index.by_identity.contains_key(&local_identity), "{:?}", index.by_identity.keys());
        // Field `x` usages: bare in G and `this.x`; the local `x` in F is separate.
        let field_occs = index.by_identity.get("m:A:x").expect("field identity");
        assert_eq!(field_occs.len(), 2, "{:?}", field_occs);
        assert!(field_occs.iter().all(|(_, s)| s.start.line != f_line + 2));

        let decls = index.local_declaration_spans(&local_identity);
        assert_eq!(decls.len(), 1);
        assert_eq!(decls[0].1.start.line, f_line);
        assert_eq!(decls[0].1.start.column, 16);

        // Exact declaration name span for the field (not its type/whole decl).
        let field_sym = index
            .lookup("x")
            .iter()
            .find(|o| o.symbol.kind == SymbolKind::Field)
            .unwrap();
        let field_name_span = index.name_span_for_symbol(&field_sym.uri, &field_sym.symbol).unwrap();
        assert_eq!(field_name_span.start.line, 3);
        assert_eq!(field_name_span.start.column, 9);
        assert_eq!(field_name_span.end.column, 10);
    }


    #[test]
    fn typedef_template_alias_records_parent_and_template_params() {
        use std::collections::HashSet;
        let code = "class array<Class T> {}\ntypedef array<string> TStringArray;\nclass Box<Class T> { T Value; }\n";
        let program = parse_program(code, &HashSet::new()).expect("parse");
        let uri = "file:///alias.c";
        let mut index = SymbolIndex::default();
        index_program(&program, uri, &mut index);
        let env = index.environment();
        assert_eq!(env.class_parents.get("TStringArray").cloned().flatten().as_deref(), Some("array"));
        assert_eq!(env.class_template_params.get("Box"), Some(&vec!["T".to_string()]));
    }
}

#[cfg(test)]
mod scope_environment_tests {
    use super::*;

    fn scope(modules: &[&str], all_dependency_roots: bool) -> ModuleScope {
        ModuleScope {
            modules: modules.iter().map(|m| (*m).to_string()).collect(),
            all_dependency_roots,
        }
    }

    fn index_file(index: &mut SymbolIndex, uri: &str, code: &str, module: &str) {
        let empty: HashSet<String> = HashSet::new();
        index.index_text_with_options(
            uri,
            code,
            &empty,
            true,
            Some(module.to_string()),
        );
    }

    fn profile_sets() -> Vec<(HashSet<String>, u8)> {
        let client: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        vec![(client, PROFILE_CLIENT), (server, PROFILE_SERVER)]
    }

    #[test]
    fn environment_for_scope_hides_invisible_module_symbols() {
        let mut index = SymbolIndex::default();
        index_file(
            &mut index,
            "file:///modA/A.c",
            "class AClass { int aField; }\nvoid AGlobal() {}\n",
            "/modA/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modB/B.c",
            "class BClass { int bField; }\nvoid BGlobal() {}\n",
            "/modB/config.cpp",
        );
        let scope = scope(&["/modA/config.cpp"], true);
        let env = index.environment_for_scope(Some("/modA/config.cpp"), &scope, PROFILE_BOTH);
        assert!(env.globals.contains("AClass"));
        assert!(env.globals.contains("AGlobal"));
        assert!(!env.globals.contains("BClass"));
        assert!(!env.globals.contains("BGlobal"));
        assert!(
            env.class_members
                .get("AClass")
                .is_some_and(|members| members.contains("aField"))
        );
        assert!(env.class_members.get("BClass").is_none());
        assert!(!env.all_members.contains("bField"));
        assert_eq!(index.lookup_in_scope("AClass", &scope, PROFILE_BOTH).len(), 1);
        assert!(index.lookup_in_scope("BClass", &scope, PROFILE_BOTH).is_empty());
        assert!(index.uri_visible_in_scope("file:///modA/A.c", &scope));
        assert!(!index.uri_visible_in_scope("file:///modB/B.c", &scope));
    }

    #[test]
    fn environment_for_scope_selects_profile_branch_and_members() {
        let code = "#ifdef SERVER\nclass Man : ManBase { void ServerOnly() {} }\n#else\nclass Man : InventoryBase { void ClientOnly() {} }\n#endif\n";
        let uri = "file:///mod/Man.c";
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(
            uri,
            code,
            &profile_sets(),
            true,
            Some("/mod/config.cpp".to_string()),
        );
        let scope = scope(&["/mod/config.cpp"], true);

        let server = index.environment_for_scope(None, &scope, PROFILE_SERVER);
        assert_eq!(
            server.class_parents.get("Man"),
            Some(&Some("ManBase".to_string()))
        );
        assert!(
            server
                .class_members
                .get("Man")
                .is_some_and(|m| m.contains("ServerOnly"))
        );
        assert!(
            !server
                .class_members
                .get("Man")
                .is_some_and(|m| m.contains("ClientOnly"))
        );

        let client = index.environment_for_scope(None, &scope, PROFILE_CLIENT);
        assert_eq!(
            client.class_parents.get("Man"),
            Some(&Some("InventoryBase".to_string()))
        );
        assert!(
            client
                .class_members
                .get("Man")
                .is_some_and(|m| m.contains("ClientOnly"))
        );
        assert!(
            !client
                .class_members
                .get("Man")
                .is_some_and(|m| m.contains("ServerOnly"))
        );

        assert_eq!(
            index
                .class_parent_in_scope("Man", &scope, PROFILE_SERVER)
                .as_deref(),
            Some("ManBase")
        );
        assert_eq!(
            index
                .class_parent_in_scope("Man", &scope, PROFILE_CLIENT)
                .as_deref(),
            Some("InventoryBase")
        );
    }

    #[test]
    fn environment_for_scope_includes_dependency_roots_and_visible_modded_only() {
        let mut index = SymbolIndex::default();
        index.set_dependency_roots_for_test(vec![PathBuf::from("/dep")]);
        index_file(
            &mut index,
            "file:///dep/vanilla/4_World/Dep.c",
            "class DepBase { int baseField; }\nclass DepOnly { int depOnlyField; }\nclass Dup { int depField; }\n",
            "/dep/vanilla/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modA/A.c",
            "modded class DepBase { int modField; }\nclass Dup { int aField; }\nmodded class Dup { int aMod; }\n",
            "/modA/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modB/B.c",
            "class Dup { int bField; }\nmodded class Dup { int bMod; }\n",
            "/modB/config.cpp",
        );
        let vis = scope(&["/modA/config.cpp"], true);
        let env = index.environment_for_scope(Some("/modA/config.cpp"), &vis, PROFILE_BOTH);
        assert!(env.has_member("DepBase", "baseField"));
        assert!(env.has_member("DepBase", "modField"));
        assert!(env.has_member("Dup", "aField"));
        assert!(env.has_member("Dup", "aMod"));
        assert!(!env.has_member("Dup", "depField"));
        assert!(!env.has_member("Dup", "bField"));
        assert!(!env.has_member("Dup", "bMod"));

        let no_dep_scope = scope(&["/modA/config.cpp"], false);
        assert!(!index.uri_visible_in_scope("file:///dep/vanilla/4_World/Dep.c", &no_dep_scope));
        let no_dep_env =
            index.environment_for_scope(Some("/modA/config.cpp"), &no_dep_scope, PROFILE_BOTH);
        assert!(!no_dep_env.contains_global("DepOnly"));
        assert!(!no_dep_env.contains_type("DepOnly"));
        assert!(no_dep_env.has_member("DepBase", "modField"));
        assert!(!no_dep_env.has_member("DepBase", "baseField"));
        assert!(no_dep_env.has_member("Dup", "aField"));
        assert!(!no_dep_env.has_member("Dup", "depField"));
    }

    #[test]
    fn class_parent_in_scope_respects_profile_and_uri_visibility() {
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(
            "file:///modA/A.c",
            "#ifdef SERVER\nclass X : ServerBase {}\n#else\nclass X : ClientBase {}\n#endif\n",
            &profile_sets(),
            true,
            Some("/modA/config.cpp".to_string()),
        );
        index_file(
            &mut index,
            "file:///modB/B.c",
            "class X : BBase {}\n",
            "/modB/config.cpp",
        );
        let scope_a = scope(&["/modA/config.cpp"], true);
        let scope_both = scope(&["/modA/config.cpp", "/modB/config.cpp"], true);
        assert_eq!(
            index
                .class_parent_in_scope("X", &scope_a, PROFILE_SERVER)
                .as_deref(),
            Some("ServerBase")
        );
        assert_eq!(
            index
                .class_parent_in_scope("X", &scope_a, PROFILE_CLIENT)
                .as_deref(),
            Some("ClientBase")
        );
        assert_eq!(
            index.class_decl_parents_in_scope("X", &scope_a, PROFILE_CLIENT),
            vec![(
                "file:///modA/A.c".to_string(),
                Some("ClientBase".to_string())
            )]
        );
        let decls_both = index.class_decl_parents_in_scope("X", &scope_both, PROFILE_CLIENT);
        assert_eq!(decls_both.len(), 2, "{:?}", decls_both);
        assert_eq!(
            index
                .class_parent_in_scope("X", &scope_both, PROFILE_CLIENT)
                .as_deref(),
            Some("BBase")
        );
    }

    #[test]
    fn identity_occurrences_in_scope_respect_profile_and_scope() {
        let uri = "file:///modA/Profile.c";
        let code = "class X\n{\n    void Check() {}\n}\nclass Caller\n{\n    void Common()\n    {\n        X x;\n        x.Check();\n    }\n#ifdef SERVER\n    void ServerOnly()\n    {\n        X x;\n        x.Check();\n    }\n#endif\n}\n";
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(
            uri,
            code,
            &profile_sets(),
            true,
            Some("/modA/config.cpp".to_string()),
        );
        index_file(
            &mut index,
            "file:///modB/Other.c",
            "class Caller { void Call(X x) { x.Check(); } }\nclass X { void Check() {} }\n",
            "/modB/config.cpp",
        );
        index.resolve_identities();
        let scope_a = scope(&["/modA/config.cpp"], true);
        let scope_both = scope(&["/modA/config.cpp", "/modB/config.cpp"], true);

        let client_occs =
            index.identity_occurrences_in_scope("m:X:Check", &scope_a, PROFILE_CLIENT);
        let server_occs =
            index.identity_occurrences_in_scope("m:X:Check", &scope_a, PROFILE_SERVER);
        assert_eq!(client_occs.len(), 1, "{:?}", client_occs);
        assert_eq!(server_occs.len(), 2, "{:?}", server_occs);
        assert!(
            index
                .identity_occurrences_in_scope("m:X:Check", &scope_a, PROFILE_SERVER)
                .iter()
                .all(|(occurrence_uri, _)| occurrence_uri.as_str() == uri)
        );

        let both_occs =
            index.identity_occurrences_in_scope("m:X:Check", &scope_both, PROFILE_SERVER);
        assert!(
            both_occs
                .iter()
                .any(|(occurrence_uri, _)| occurrence_uri.as_str() == "file:///modB/Other.c"),
            "{:?}",
            both_occs
        );
        let client_usages =
            index.usages_for_identity_in_scope("m:X:Check", &scope_a, PROFILE_CLIENT);
        assert_eq!(client_usages.len(), 1, "{:?}", client_usages);
        let server_usages =
            index.usages_for_identity_in_scope("m:X:Check", &scope_a, PROFILE_SERVER);
        assert_eq!(server_usages.len(), 2, "{:?}", server_usages);

        // Reusable-view API returns the same scoped/profile usages/occurrences
        // as the wrappers, and the usages match the legacy global by-identity
        // result (which includes hidden-module and inactive-branch usages).
        let client_view = ScopeView::new(&index, scope_a.clone(), PROFILE_CLIENT);
        let client_usages_with_view =
            index.usages_for_identity_in_scope_with_view(&client_view, "m:X:Check");
        assert_eq!(client_usages_with_view, client_usages);
        let client_occs_with_view =
            index.identity_occurrences_in_scope_with_view(&client_view, "m:X:Check");
        assert_eq!(client_occs_with_view, client_occs);
        let legacy_usages = index.usages_for_identity("m:X:Check");
        assert_eq!(legacy_usages.len(), 3, "{:?}", legacy_usages);
        for usage in &server_usages {
            assert!(
                legacy_usages
                    .iter()
                    .any(|legacy| legacy.uri == usage.uri && legacy.span == usage.span),
                "scoped usage missing from legacy set: {:?}",
                usage
            );
        }
    }

    #[test]
    fn incoming_calls_scoped_family_reuses_view_across_identities() {
        let mut index = SymbolIndex::default();
        let code = "class Base\n{\n    void M() {}\n}\nclass Derived extends Base\n{\n    override void M() {}\n}\nclass Caller\n{\n    void Run()\n    {\n        Base b;\n        Derived d;\n        b.M();\n        d.M();\n    }\n}\n";
        index_file(&mut index, "file:///modA/Base.c", code, "/modA/config.cpp");
        index_file(
            &mut index,
            "file:///modB/Hidden.c",
            "class Other { void F(Base b, Derived d) { b.M(); d.M(); } }\n",
            "/modB/config.cpp",
        );
        let scope_a = scope(&["/modA/config.cpp"], true);
        let scope_both = scope(&["/modA/config.cpp", "/modB/config.cpp"], true);

        let view_a = ScopeView::new(&index, scope_a.clone(), PROFILE_BOTH);
        let family = index.call_hierarchy_family_identities_with_view(&view_a, "m:Base:M");
        assert_eq!(
            family,
            vec!["m:Base:M".to_string(), "m:Derived:M".to_string()]
        );
        for identity in &family {
            let usages = index.usages_for_identity_in_scope_with_view(&view_a, identity);
            assert_eq!(
                usages,
                index.usages_for_identity_in_scope(identity, &scope_a, PROFILE_BOTH)
            );
        }
        let incoming = index.incoming_calls_for_in_scope("m:Base:M", &scope_a, PROFILE_BOTH);
        assert_eq!(incoming.len(), 1, "{:?}", incoming);
        assert_eq!(incoming[0].identity, "m:Caller:Run");
        assert_eq!(
            incoming[0]
                .spans
                .iter()
                .map(|span| span.start.line)
                .collect::<Vec<_>>(),
            vec![15, 16]
        );

        let incoming_both =
            index.incoming_calls_for_in_scope("m:Base:M", &scope_both, PROFILE_BOTH);
        assert!(
            incoming_both
                .iter()
                .any(|target| target.identity == "m:Other:F"),
            "hidden-module caller must appear when its module is in scope: {:?}",
            incoming_both
        );
    }
}

#[cfg(test)]
mod class_hierarchy_tests {
    use super::*;

    fn scope(modules: &[&str], all_dependency_roots: bool) -> ModuleScope {
        ModuleScope {
            modules: modules.iter().map(|m| (*m).to_string()).collect(),
            all_dependency_roots,
        }
    }

    fn index_file(index: &mut SymbolIndex, uri: &str, code: &str, module: &str) {
        let empty: HashSet<String> = HashSet::new();
        index.index_text_with_options(
            uri,
            code,
            &empty,
            true,
            Some(module.to_string()),
        );
    }

    fn profile_sets() -> Vec<(HashSet<String>, u8)> {
        let client: HashSet<String> = HashSet::new();
        let server: HashSet<String> = ["SERVER".to_string()].into_iter().collect();
        vec![(client, PROFILE_CLIENT), (server, PROFILE_SERVER)]
    }

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn item_base_cast_resolves_implicit_class_root() {
        let mut index = SymbolIndex::default();
        index.set_dependency_roots_for_test(vec![PathBuf::from("/dep")]);
        index_file(
            &mut index,
            "file:///dep/enscript.c",
            "class Class { static Class Cast(Class from) {} }\n",
            "/dep/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modA/ItemBase.c",
            "class ItemBase { void Foo() {} }\n",
            "/modA/config.cpp",
        );
        let scope_mod_a = scope(&["/modA/config.cpp"], true);

        assert_eq!(
            index.class_chain_in_scope("ItemBase", &scope_mod_a, PROFILE_BOTH),
            names(&["ItemBase", "Class"])
        );
        let hits = index.class_member_hierarchy_hits("ItemBase", &scope_mod_a, PROFILE_BOTH);
        assert_eq!(hits.len(), 2, "{:?}", hits);
        assert_eq!(hits[0].occ.symbol.name, "Foo");
        assert_eq!(hits[0].class_name, "ItemBase");
        assert_eq!(hits[0].relation, MemberRelation::Origin);
        assert_eq!(hits[0].declaration, DeclarationKind::Inherit);
        assert_eq!(hits[0].depth, 0);

        assert_eq!(hits[1].occ.symbol.name, "Cast");
        assert_eq!(hits[1].class_name, "Class");
        assert_eq!(hits[1].relation, MemberRelation::Parent);
        assert_eq!(hits[1].declaration, DeclarationKind::Inherit);
        assert_eq!(hits[1].depth, 1);
        assert_eq!(hits[1].occ.uri, "file:///dep/enscript.c");

        let cast_hits =
            index.class_member_hierarchy_hits_by_name("ItemBase", "Cast", &scope_mod_a, PROFILE_BOTH);
        assert_eq!(cast_hits.len(), 1, "{:?}", cast_hits);
        assert_eq!(cast_hits[0].class_name, "Class");
        let foo_hits =
            index.class_member_hierarchy_hits_by_name("ItemBase", "Foo", &scope_mod_a, PROFILE_BOTH);
        assert_eq!(foo_hits.len(), 1, "{:?}", foo_hits);
        assert_eq!(foo_hits[0].relation, MemberRelation::Origin);
    }

    #[test]
    fn override_chain_orders_origin_then_parents_with_plain_before_modded() {
        let mut index = SymbolIndex::default();
        index_file(
            &mut index,
            "file:///modA/A.c",
            "class A extends B { void Check() {} }\nclass B extends C { void Check() {} }\nclass C { void Check() {} }\n",
            "/modA/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modB/AMod.c",
            "modded class A { override void Check() {} }\n",
            "/modB/config.cpp",
        );
        let scope_ab = scope(&["/modA/config.cpp", "/modB/config.cpp"], true);

        assert_eq!(
            index.class_chain_in_scope("A", &scope_ab, PROFILE_BOTH),
            names(&["A", "B", "C"])
        );
        let hits = index.class_member_hierarchy_hits("A", &scope_ab, PROFILE_BOTH);
        let summary: Vec<(&str, &str, MemberRelation, DeclarationKind, usize)> = hits
            .iter()
            .map(|hit| {
                (
                    hit.class_name.as_str(),
                    hit.occ.uri.as_str(),
                    hit.relation,
                    hit.declaration,
                    hit.depth,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "A",
                    "file:///modA/A.c",
                    MemberRelation::Origin,
                    DeclarationKind::Inherit,
                    0
                ),
                (
                    "A",
                    "file:///modB/AMod.c",
                    MemberRelation::Origin,
                    DeclarationKind::Modded,
                    0
                ),
                (
                    "B",
                    "file:///modA/A.c",
                    MemberRelation::Parent,
                    DeclarationKind::Inherit,
                    1
                ),
                (
                    "C",
                    "file:///modA/A.c",
                    MemberRelation::Parent,
                    DeclarationKind::Inherit,
                    2
                ),
            ]
        );
    }

    #[test]
    fn modded_declarations_are_visible_in_scope_only() {
        let mut index = SymbolIndex::default();
        index_file(
            &mut index,
            "file:///modA/A.c",
            "class OSD_ObjectiveDispatch { void Check() {} }\n",
            "/modA/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modB/B.c",
            "modded class OSD_ObjectiveDispatch { override void Check() {} }\n",
            "/modB/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modC/C.c",
            "modded class OSD_ObjectiveDispatch { override void Check() {} }\n",
            "/modC/config.cpp",
        );
        let scope_ab = scope(&["/modA/config.cpp", "/modB/config.cpp"], true);
        let scope_a = scope(&["/modA/config.cpp"], true);

        let hits_ab = index.class_member_hierarchy_hits("OSD_ObjectiveDispatch", &scope_ab, PROFILE_BOTH);
        assert_eq!(hits_ab.len(), 2, "{:?}", hits_ab);
        assert_eq!(hits_ab[0].occ.uri, "file:///modA/A.c");
        assert_eq!(hits_ab[0].declaration, DeclarationKind::Inherit);
        assert_eq!(hits_ab[1].occ.uri, "file:///modB/B.c");
        assert_eq!(hits_ab[1].declaration, DeclarationKind::Modded);
        assert!(hits_ab.iter().all(|hit| hit.relation == MemberRelation::Origin));
        assert!(hits_ab
            .iter()
            .all(|hit| hit.occ.uri != "file:///modC/C.c"));

        assert_eq!(
            index.class_declaring_modules("OSD_ObjectiveDispatch", &scope_ab, PROFILE_BOTH),
            names(&["/modA/config.cpp", "/modB/config.cpp"])
        );
        assert_eq!(
            index.class_declaring_modules("OSD_ObjectiveDispatch", &scope_a, PROFILE_BOTH),
            names(&["/modA/config.cpp"])
        );

        let hits_a = index.class_member_hierarchy_hits("OSD_ObjectiveDispatch", &scope_a, PROFILE_BOTH);
        assert_eq!(hits_a.len(), 1, "{:?}", hits_a);
        assert_eq!(hits_a[0].occ.uri, "file:///modA/A.c");

        assert!(index.class_decl_is_modded_in_profile(
            "OSD_ObjectiveDispatch",
            "file:///modB/B.c",
            PROFILE_BOTH
        ));
        assert!(!index.class_decl_is_plain_in_profile(
            "OSD_ObjectiveDispatch",
            "file:///modB/B.c",
            PROFILE_BOTH
        ));
    }

    #[test]
    fn class_member_lookup_does_not_descend_into_children() {
        let mut index = SymbolIndex::default();
        index_file(
            &mut index,
            "file:///modA/Class.c",
            "class Class { void Check() {} }\n",
            "/modA/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modA/Child.c",
            "class Child extends Class { void Check() {} }\n",
            "/modA/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modB/ClassMod.c",
            "modded class Class { override void Check() {} }\n",
            "/modB/config.cpp",
        );
        let scope_ab = scope(&["/modA/config.cpp", "/modB/config.cpp"], true);

        assert_eq!(
            index.class_chain_in_scope("Class", &scope_ab, PROFILE_BOTH),
            names(&["Class"])
        );
        let hits = index.class_member_hierarchy_hits("Class", &scope_ab, PROFILE_BOTH);
        assert_eq!(hits.len(), 2, "{:?}", hits);
        assert!(hits.iter().all(|hit| hit.class_name == "Class"));
        assert!(hits.iter().all(|hit| hit.relation == MemberRelation::Origin));
        assert!(hits
            .iter()
            .all(|hit| hit.occ.uri != "file:///modA/Child.c"));
        assert_eq!(hits[0].declaration, DeclarationKind::Inherit);
        assert_eq!(hits[1].declaration, DeclarationKind::Modded);
    }

    #[test]
    fn modded_ancestor_and_explicit_modded_parent_are_resolved() {
        let mut index = SymbolIndex::default();
        index_file(
            &mut index,
            "file:///modA/A.c",
            "class Child extends Parent { void ChildMethod() {} }\nclass GrandParent { void G() {} }\nclass Other extends ModParent {}\n",
            "/modA/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modB/ParentMod.c",
            "modded class Parent extends GrandParent { void M() {} }\n",
            "/modB/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modC/ModParent.c",
            "modded class ModParent { void ModM() {} }\n",
            "/modC/config.cpp",
        );
        let scope_abc = scope(
            &["/modA/config.cpp", "/modB/config.cpp", "/modC/config.cpp"],
            true,
        );

        assert_eq!(
            index.class_chain_in_scope("Child", &scope_abc, PROFILE_BOTH),
            names(&["Child", "Parent", "GrandParent"])
        );
        let hits = index.class_member_hierarchy_hits("Child", &scope_abc, PROFILE_BOTH);
        let summary: Vec<(&str, &str, MemberRelation, DeclarationKind, usize)> = hits
            .iter()
            .map(|hit| {
                (
                    hit.occ.symbol.name.as_str(),
                    hit.class_name.as_str(),
                    hit.relation,
                    hit.declaration,
                    hit.depth,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "ChildMethod",
                    "Child",
                    MemberRelation::Origin,
                    DeclarationKind::Inherit,
                    0
                ),
                (
                    "M",
                    "Parent",
                    MemberRelation::Parent,
                    DeclarationKind::Modded,
                    1
                ),
                (
                    "G",
                    "GrandParent",
                    MemberRelation::Parent,
                    DeclarationKind::Inherit,
                    2
                ),
            ]
        );

        assert_eq!(
            index.class_chain_in_scope("Other", &scope_abc, PROFILE_BOTH),
            names(&["Other", "ModParent"])
        );
        let other_hits = index.class_member_hierarchy_hits("Other", &scope_abc, PROFILE_BOTH);
        assert_eq!(other_hits.len(), 1, "{:?}", other_hits);
        assert_eq!(other_hits[0].occ.symbol.name, "ModM");
        assert_eq!(other_hits[0].relation, MemberRelation::Parent);
        assert_eq!(other_hits[0].declaration, DeclarationKind::Modded);
        assert_eq!(other_hits[0].depth, 1);
    }

    #[test]
    fn profile_branches_select_parent_and_members_per_profile() {
        let mut index = SymbolIndex::default();
        index.index_text_multi_profiles(
            "file:///mod/A.c",
            "#ifdef SERVER\nclass A extends ServerBase { void ServerCheck() {} }\n#else\nclass A extends ClientBase { void ClientCheck() {} }\n#endif\n",
            &profile_sets(),
            true,
            Some("/mod/config.cpp".to_string()),
        );
        index_file(
            &mut index,
            "file:///mod/Bases.c",
            "class ServerBase { void ServerBaseCheck() {} }\nclass ClientBase { void ClientBaseCheck() {} }\n",
            "/mod/config.cpp",
        );
        let scope_mod = scope(&["/mod/config.cpp"], true);

        assert_eq!(
            index.class_chain_in_scope("A", &scope_mod, PROFILE_SERVER),
            names(&["A", "ServerBase"])
        );
        assert_eq!(
            index.class_chain_in_scope("A", &scope_mod, PROFILE_CLIENT),
            names(&["A", "ClientBase"])
        );

        let server_hits = index.class_member_hierarchy_hits("A", &scope_mod, PROFILE_SERVER);
        let server_names: Vec<&str> = server_hits
            .iter()
            .map(|hit| hit.occ.symbol.name.as_str())
            .collect();
        assert_eq!(server_names, vec!["ServerCheck", "ServerBaseCheck"]);
        assert_eq!(server_hits[1].relation, MemberRelation::Parent);
        assert!(server_hits
            .iter()
            .all(|hit| hit.occ.symbol.name != "ClientCheck"
                && hit.occ.symbol.name != "ClientBaseCheck"));

        let client_hits = index.class_member_hierarchy_hits("A", &scope_mod, PROFILE_CLIENT);
        let client_names: Vec<&str> = client_hits
            .iter()
            .map(|hit| hit.occ.symbol.name.as_str())
            .collect();
        assert_eq!(client_names, vec!["ClientCheck", "ClientBaseCheck"]);
        assert_eq!(client_hits[1].relation, MemberRelation::Parent);
        assert!(client_hits
            .iter()
            .all(|hit| hit.occ.symbol.name != "ServerCheck"
                && hit.occ.symbol.name != "ServerBaseCheck"));
    }

    #[test]
    fn resolve_class_name_is_case_insensitive_and_missing_class_is_empty() {
        let mut index = SymbolIndex::default();
        index_file(
            &mut index,
            "file:///modA/A.c",
            "class ItemBase { void Foo() {} }\nclass Foo {}\nclass foo {}\n",
            "/modA/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modB/Hidden.c",
            "class Hidden { void Bar() {} }\n",
            "/modB/config.cpp",
        );
        let scope_a = scope(&["/modA/config.cpp"], true);

        assert_eq!(
            index.resolve_class_name_in_scope("itemBase", &scope_a, PROFILE_BOTH),
            Some("ItemBase".to_string())
        );
        assert_eq!(
            index.resolve_class_name_in_scope("Foo", &scope_a, PROFILE_BOTH),
            Some("Foo".to_string())
        );
        assert_eq!(
            index.resolve_class_name_in_scope("foo", &scope_a, PROFILE_BOTH),
            Some("foo".to_string())
        );
        assert_eq!(
            index.resolve_class_name_in_scope("FOO", &scope_a, PROFILE_BOTH),
            Some("Foo".to_string())
        );
        assert_eq!(
            index.class_chain_in_scope("FOO", &scope_a, PROFILE_BOTH),
            names(&["Foo"])
        );

        assert_eq!(
            index.resolve_class_name_in_scope("NoSuch", &scope_a, PROFILE_BOTH),
            None
        );
        assert_eq!(
            index.resolve_class_name_in_scope("Hidden", &scope_a, PROFILE_BOTH),
            None
        );
        assert!(index
            .class_chain_in_scope("NoSuch", &scope_a, PROFILE_BOTH)
            .is_empty());
        assert!(index
            .class_member_hierarchy_hits("NoSuch", &scope_a, PROFILE_BOTH)
            .is_empty());
        assert!(index
            .class_member_hierarchy_hits_by_name("NoSuch", "Foo", &scope_a, PROFILE_BOTH)
            .is_empty());
        assert!(index
            .class_declaring_modules("NoSuch", &scope_a, PROFILE_BOTH)
            .is_empty());
    }

    #[test]
    fn dependency_uri_classification_and_roots() {
        let mut index = SymbolIndex::default();
        index.set_dependency_roots_for_test(vec![PathBuf::from("/dep")]);
        index_file(
            &mut index,
            "file:///dep/scripts/Vanilla.c",
            "class Vanilla {}\n",
            "/dep/config.cpp",
        );
        index_file(
            &mut index,
            "file:///modA/A.c",
            "class A {}\n",
            "/modA/config.cpp",
        );
        assert_eq!(index.dependency_roots().len(), 1);
        assert_eq!(index.dependency_roots()[0], PathBuf::from("/dep"));
        assert!(index.is_dependency_uri("file:///dep/scripts/Vanilla.c"));
        assert!(index.is_dependency_uri("file:///dep/other/NoModule.c"));
        assert!(!index.is_dependency_uri("file:///modA/A.c"));
    }

    #[test]
    fn identity_occurrences_use_scoped_profile_parents() {
        let mut index = SymbolIndex::default();
        let code = "#ifdef SERVER\nclass ServerBase { void Foo() {} }\nclass Man : ServerBase {}\n#else\nclass ClientBase { void Foo() {} }\nclass Man : ClientBase {}\n#endif\nclass Use { void Run(Man m) { m.Foo(); } }\n";
        let uri = "file:///mod/Man.c";
        index.index_text_multi_profiles(
            uri,
            code,
            &profile_sets(),
            true,
            Some("/mod/config.cpp".to_string()),
        );
        index.resolve_identities();
        let scope_mod = scope(&["/mod/config.cpp"], true);
        let server_occ = index.identity_occurrences_in_scope(
            "m:ServerBase:Foo",
            &scope_mod,
            PROFILE_SERVER,
        );
        assert_eq!(server_occ.len(), 1, "{:?}", server_occ);
        assert_eq!(server_occ[0].0, uri);
        assert!(index
            .identity_occurrences_in_scope("m:ServerBase:Foo", &scope_mod, PROFILE_CLIENT)
            .is_empty());
        let client_occ = index.identity_occurrences_in_scope(
            "m:ClientBase:Foo",
            &scope_mod,
            PROFILE_CLIENT,
        );
        assert_eq!(client_occ.len(), 1, "{:?}", client_occ);
        assert_eq!(client_occ[0].0, uri);
        assert!(index
            .identity_occurrences_in_scope("m:ClientBase:Foo", &scope_mod, PROFILE_SERVER)
            .is_empty());
        let server_usages = index.usages_for_identity_in_scope(
            "m:ServerBase:Foo",
            &scope_mod,
            PROFILE_SERVER,
        );
        assert_eq!(server_usages.len(), 1, "{:?}", server_usages);
        assert_eq!(server_usages[0].name, "Foo");
    }

    #[test]
    fn identity_occurrences_use_scoped_duplicate_class_parents() {
        let mut index = SymbolIndex::default();
        let uri_a = "file:///modA/Use.c";
        let code_a = "class BaseA { void Foo() {} }\nclass Dup extends BaseA {}\nclass UseA { void Run(Dup d) { d.Foo(); } }\n";
        let uri_b = "file:///modB/Use.c";
        let code_b = "class BaseB { void Foo() {} }\nclass Dup extends BaseB {}\nclass UseB { void Run(Dup d) { d.Foo(); } }\n";
        index_file(&mut index, uri_a, code_a, "/modA/config.cpp");
        index_file(&mut index, uri_b, code_b, "/modB/config.cpp");
        index.resolve_identities();
        let scope_a = scope(&["/modA/config.cpp"], true);
        let scope_b = scope(&["/modB/config.cpp"], true);
        let a_occ =
            index.identity_occurrences_in_scope("m:BaseA:Foo", &scope_a, PROFILE_BOTH);
        assert_eq!(a_occ.len(), 1, "{:?}", a_occ);
        assert_eq!(a_occ[0].0, uri_a);
        assert!(index
            .identity_occurrences_in_scope("m:BaseA:Foo", &scope_b, PROFILE_BOTH)
            .is_empty());
        let b_occ =
            index.identity_occurrences_in_scope("m:BaseB:Foo", &scope_b, PROFILE_BOTH);
        assert_eq!(b_occ.len(), 1, "{:?}", b_occ);
        assert_eq!(b_occ[0].0, uri_b);
        assert!(index
            .identity_occurrences_in_scope("m:BaseB:Foo", &scope_a, PROFILE_BOTH)
            .is_empty());
    }

    #[test]
    fn class_member_classification_uses_member_span_within_modded_declaration() {
        let mut index = SymbolIndex::default();
        let uri = "file:///mod/X.c";
        let code = "class X\n{\n    void a() {}\n}\nmodded class X\n{\n    override void b() {}\n}\n";
        index_file(&mut index, uri, code, "/mod/config.cpp");
        let scope_mod = scope(&["/mod/config.cpp"], true);
        let hits = index.class_member_hierarchy_hits("X", &scope_mod, PROFILE_BOTH);
        let a = hits
            .iter()
            .find(|hit| hit.occ.symbol.name == "a")
            .expect("plain member a");
        let b = hits
            .iter()
            .find(|hit| hit.occ.symbol.name == "b")
            .expect("modded member b");
        assert_eq!(a.declaration, DeclarationKind::Inherit);
        assert_eq!(b.declaration, DeclarationKind::Modded);
    }

    #[test]
    fn class_member_classification_respects_profile_in_same_file() {
        let mut index = SymbolIndex::default();
        let uri = "file:///mod/X.c";
        let code = "#ifdef SERVER\nclass X { void s() {} }\nmodded class X { override void sm() {} }\n#else\nclass X { void c() {} }\nmodded class X { override void cm() {} }\n#endif\n";
        index.index_text_multi_profiles(
            uri,
            code,
            &profile_sets(),
            true,
            Some("/mod/config.cpp".to_string()),
        );
        let scope_mod = scope(&["/mod/config.cpp"], true);
        let server_hits = index.class_member_hierarchy_hits("X", &scope_mod, PROFILE_SERVER);
        let server_s = server_hits
            .iter()
            .find(|hit| hit.occ.symbol.name == "s")
            .expect("server plain member");
        let server_sm = server_hits
            .iter()
            .find(|hit| hit.occ.symbol.name == "sm")
            .expect("server modded member");
        assert_eq!(server_s.declaration, DeclarationKind::Inherit);
        assert_eq!(server_sm.declaration, DeclarationKind::Modded);
        assert!(server_hits.iter().all(|hit| {
            hit.occ.symbol.name.as_str() != "c"
                && hit.occ.symbol.name.as_str() != "cm"
        }));

        let client_hits = index.class_member_hierarchy_hits("X", &scope_mod, PROFILE_CLIENT);
        let client_c = client_hits
            .iter()
            .find(|hit| hit.occ.symbol.name == "c")
            .expect("client plain member");
        let client_cm = client_hits
            .iter()
            .find(|hit| hit.occ.symbol.name == "cm")
            .expect("client modded member");
        assert_eq!(client_c.declaration, DeclarationKind::Inherit);
        assert_eq!(client_cm.declaration, DeclarationKind::Modded);
        assert!(client_hits.iter().all(|hit| {
            hit.occ.symbol.name.as_str() != "s"
                && hit.occ.symbol.name.as_str() != "sm"
        }));
    }

    #[test]
    fn environment_for_scope_filters_templates_and_aliases_by_profile() {
        let mut index = SymbolIndex::default();
        let code = "class CommonBox<Class T> {}\ntypedef array<int> CommonAlias;\n#ifdef SERVER\nclass ServerBox<Class T> {}\ntypedef array<string> ServerAlias;\n#endif\n";
        index.index_text_multi_profiles(
            "file:///mod/A.c",
            code,
            &profile_sets(),
            true,
            Some("/mod/config.cpp".to_string()),
        );
        let scope_mod = scope(&["/mod/config.cpp"], true);
        let client = index.environment_for_scope(None, &scope_mod, PROFILE_CLIENT);
        let server = index.environment_for_scope(None, &scope_mod, PROFILE_SERVER);
        assert!(!client.class_template_params.contains_key("ServerBox"));
        assert!(server.class_template_params.contains_key("ServerBox"));
        assert!(client.class_template_params.contains_key("CommonBox"));
        assert!(server.class_template_params.contains_key("CommonBox"));
        assert!(!client.type_aliases.contains_key("ServerAlias"));
        assert!(server.type_aliases.contains_key("ServerAlias"));
        assert!(client.type_aliases.contains_key("CommonAlias"));
        assert!(server.type_aliases.contains_key("CommonAlias"));
        assert!(index.class_template_params.contains_key("ServerBox"));
        assert!(index.type_aliases.contains_key("ServerAlias"));
    }

    fn assert_environment_equivalent(
        index: &SymbolIndex,
        preferred: Option<&str>,
        scope: &ModuleScope,
        profile: u8,
    ) {
        use std::collections::BTreeSet;
        let full = index.environment_with_scope_full(preferred, scope, profile);
        let layered = index.environment_for_scope(preferred, scope, profile);
        let mut names: BTreeSet<String> = index.by_name.keys().cloned().collect();
        names.extend(full.globals.iter().cloned());
        names.extend(full.types.iter().cloned());
        names.extend(full.class_parents.keys().cloned());
        names.extend(full.class_members.keys().cloned());
        names.extend(full.all_members.iter().cloned());
        names.extend(full.class_template_params.keys().cloned());
        names.extend(full.type_aliases.keys().cloned());
        names.extend(full.global_function_params.keys().cloned());
        names.extend(full.global_function_types.keys().cloned());
        names.extend(full.ambiguous_functions.iter().cloned());

        for name in &names {
            assert_eq!(
                layered.contains_global(name),
                full.globals.contains(name),
                "global {}",
                name
            );
            assert_eq!(
                layered.contains_type(name),
                full.types.contains(name),
                "type {}",
                name
            );
            assert_eq!(
                layered.is_known_env_type(name),
                full.types.contains(name)
                    || full.class_parents.contains_key(name)
                    || full.class_members.contains_key(name),
                "known type {}",
                name
            );
            assert_eq!(
                layered.class_parent(name),
                full.class_parents.get(name).cloned().flatten(),
                "parent {}",
                name
            );
            assert_eq!(
                layered.has_class_parent_entry(name),
                full.class_parents.contains_key(name),
                "parent entry {}",
                name
            );
            assert_eq!(
                layered.has_any_member(name),
                full.all_members.contains(name),
                "all member {}",
                name
            );
            let full_ambiguous = full.ambiguous_functions.contains(name);
            assert_eq!(
                layered.is_ambiguous_global_function(name),
                full_ambiguous,
                "ambiguous function {}",
                name
            );
            if full_ambiguous {
                assert!(layered.global_params(name).is_none(), "ambiguous params {}", name);
                assert!(
                    layered.global_return_type(name).is_none(),
                    "ambiguous return {}",
                    name
                );
            } else {
                assert_eq!(
                    layered.global_params(name).map(|p| p.len()),
                    full.global_function_params.get(name).map(Vec::len),
                    "global params {}",
                    name
                );
                let full_return = full.global_function_types.get(name).map(type_ref_display);
                let layered_return = layered.global_return_type(name).map(type_ref_display);
                assert_eq!(layered_return, full_return, "global return {}", name);
            }
            assert_eq!(
                layered.template_params_of(name),
                full.class_template_params.get(name),
                "template {}",
                name
            );
            assert_eq!(
                layered.type_alias_of(name).map(type_ref_display),
                full.type_aliases.get(name).map(type_ref_display),
                "alias {}",
                name
            );
        }

        let mut pairs: BTreeSet<(String, String)> = BTreeSet::new();
        for (class_name, members) in &full.class_members {
            for member in members {
                pairs.insert((class_name.clone(), member.clone()));
            }
        }
        for (class_name, members) in &layered.class_members {
            for member in members {
                pairs.insert((class_name.clone(), member.clone()));
            }
        }
        if let Some(base) = layered.base.as_ref() {
            for (class_name, members) in &base.class_members {
                for member in members {
                    pairs.insert((class_name.clone(), member.clone()));
                }
            }
        }
        for (class_name, member) in &pairs {
            let full_has = full
                .class_members
                .get(class_name)
                .is_some_and(|members| members.contains(member));
            assert_eq!(
                layered.class_has_member(class_name, member),
                full_has,
                "member {}::{}",
                class_name,
                member
            );
            assert_eq!(
                layered.member_type(class_name, member).map(type_ref_display),
                full
                    .class_member_types
                    .get(class_name)
                    .and_then(|members| members.get(member))
                    .map(type_ref_display),
                "member type {}::{}",
                class_name,
                member
            );
            let full_member_ambiguous = full
                .ambiguous_members
                .contains(&(class_name.clone(), member.clone()));
            assert_eq!(
                layered.member_is_ambiguous(class_name, member),
                full_member_ambiguous,
                "member ambiguous {}::{}",
                class_name,
                member
            );
            if full_member_ambiguous {
                assert!(
                    layered.member_params(class_name, member).is_none(),
                    "ambiguous member params {}::{}",
                    class_name,
                    member
                );
            } else {
                assert_eq!(
                    layered.member_params(class_name, member).map(|p| p.len()),
                    full
                        .class_member_params
                        .get(class_name)
                        .and_then(|members| members.get(member))
                        .map(Vec::len),
                    "member params {}::{}",
                    class_name,
                    member
                );
            }
        }

        let mut member_names: BTreeSet<String> = full.all_members.iter().cloned().collect();
        if let Some(base) = layered.base.as_ref() {
            member_names.extend(base.all_members.iter().cloned());
            for members in base.class_members.values() {
                member_names.extend(members.iter().cloned());
            }
        }
        if let Some(base) = full.base.as_ref() {
            member_names.extend(base.all_members.iter().cloned());
        }
        for class_name in &names {
            for member in &member_names {
                assert_eq!(
                    layered.has_member(class_name, member),
                    full.has_member(class_name, member),
                    "has_member {}::{}",
                    class_name,
                    member
                );
            }
        }
    }

    fn layered_fixture_index() -> SymbolIndex {
        let mut index = SymbolIndex::default();
        index.set_dependency_roots_for_test(vec![PathBuf::from("/dep")]);
        index.index_text_multi_profiles(
            "file:///dep/scripts/Dep.c",
            "#ifdef SERVER\nclass ProfDep : ServerParent { void ServerOnly() {} }\n#else\nclass ProfDep : ClientParent { void ClientOnly() {} }\n#endif\n\
             class DepParent { void ParentMethod() {} }\n\
             class DepBase : DepParent { int baseField; void BaseMethod(int a) {} void Overloaded(int a) {} void Overloaded(string b) {} }\n\
             class Shared { int depField; void DepMethod() {} }\n\
             class GenDep<Class T> { T m_Value; }\n\
             typedef array<string> DepAlias;\n\
             void SharedFunc(int a) {}\n\
             void DupFunc(int a) {}\n\
             void DupFunc(string b) {}\n",
            &profile_sets(),
            true,
            Some("/dep/scripts/config.cpp".to_string()),
        );
        index.index_text_multi_profiles(
            "file:///dep/scripts/DepMod.c",
            "modded class Shared { int depModField; void DepModMethod(int a) {} void SharedOverload(int a) {} }\n\
             #ifdef SERVER\nmodded class Shared { int depModServerField; void DepModServerMethod() {} }\n#else\nmodded class Shared { int depModClientField; void DepModClientMethod() {} }\n#endif\n",
            &profile_sets(),
            true,
            Some("/dep/scripts/config.cpp".to_string()),
        );
        index.index_text_multi_profiles(
            "file:///modA/A.c",
            "#ifdef SERVER\nclass ProfProj : ProjServerBase { void ServerProj() {} }\n#else\nclass ProfProj : ProjClientBase { void ClientProj() {} }\n#endif\n\
             class ProjOnly { int pField; void P() {} }\n\
             class ProjDup { int aField; }\n\
             class Shared { int projField; void SharedOverload(string b) {} }\n\
             modded class Shared { int projModField; }\n\
             modded class DepBase { int modField; void ModdedMethod() {} }\n\
             class ProjBox<Class T> { T m_Item; }\n\
             typedef array<int> ProjAlias;\n\
             void ProjFunc(int x) {}\n\
             void SharedFunc(string b) {}\n",
            &profile_sets(),
            true,
            Some("/modA/config.cpp".to_string()),
        );
        index.index_text_with_options(
            "file:///modSub/Sub.c",
            "class SubOnly { int subField; }\nclass ProjDup { int subField; }\n",
            &HashSet::new(),
            true,
            Some("/modSub/config.cpp".to_string()),
        );
        index.index_text_with_options(
            "file:///modB/B.c",
            "class SiblingOnly { int sField; }\nclass ProjDup { int bField; }\nclass Shared { int siblingField; }\nmodded class DepBase { int siblingMod; }\n",
            &HashSet::new(),
            true,
            Some("/modB/config.cpp".to_string()),
        );
        index.index_text_with_options(
            "file:///loose/Loose.c",
            "class LooseClass { int looseField; }\nmodded class DepBase { int looseMod; }\n",
            &HashSet::new(),
            true,
            None,
        );
        index
    }

    #[test]
    fn layered_environment_matches_full_build_and_scope_semantics() {
        let index = layered_fixture_index();
        let scope_a = scope(&["/modA/config.cpp"], true);
        let scope_multi = scope(&["/modA/config.cpp", "/modSub/config.cpp"], true);
        let scope_global = index.global_scope();

        for profile in [PROFILE_CLIENT, PROFILE_SERVER, PROFILE_BOTH] {
            assert_environment_equivalent(
                &index,
                Some("/modA/config.cpp"),
                &scope_a,
                profile,
            );
            assert_environment_equivalent(
                &index,
                Some("/modA/config.cpp"),
                &scope_multi,
                profile,
            );
            assert_environment_equivalent(&index, None, &scope_multi, profile);
            assert_environment_equivalent(&index, None, &scope_global, profile);
        }

        let env = index.environment_for_scope(Some("/modA/config.cpp"), &scope_a, PROFILE_BOTH);
        assert!(!env.has_member("Shared", "depField"), "shadowed dependency member leaked");
        assert!(!env.class_has_member("Shared", "depField"));
        assert!(!env.has_any_member("depField"));
        assert!(!env.has_member("Shared", "DepMethod"));
        assert!(env.has_member("Shared", "projField"));
        assert!(env.has_member("Shared", "projModField"));
        assert!(env.has_member("Shared", "depModField"));
        assert!(env.has_member("Shared", "DepModMethod"));
        assert!(env.class_has_member("Shared", "depModField"));
        assert!(env.has_any_member("depModField"));
        assert_eq!(
            env.member_type("Shared", "depModField").map(type_ref_display).as_deref(),
            Some("int")
        );
        assert_eq!(
            env.member_params("Shared", "DepModMethod").map(|p| p.len()),
            Some(1)
        );
        assert!(env.member_is_ambiguous("Shared", "SharedOverload"));
        assert!(env.member_params("Shared", "SharedOverload").is_none());
        assert!(env.has_member("Shared", "depModServerField"));
        assert!(env.has_member("Shared", "depModClientField"));
        assert!(env.has_member("DepBase", "baseField"));
        assert!(env.has_member("DepBase", "modField"));
        assert_eq!(env.class_parent("DepBase").as_deref(), Some("DepParent"));
        assert!(env.has_member("DepBase", "looseMod"));
        assert!(!env.has_member("DepBase", "siblingMod"));
        assert!(!env.contains_global("SiblingOnly"));
        assert!(env.contains_global("LooseClass"));
        assert!(env.has_member("LooseClass", "looseField"));
        assert!(env.has_member("ProjOnly", "pField"));
        assert!(!env.has_member("SubOnly", "subField"));
        assert!(!env.has_member("ProjDup", "subField"));
        assert!(env.is_ambiguous_global_function("SharedFunc"));
        assert!(env.is_ambiguous_global_function("DupFunc"));
        assert!(env.member_is_ambiguous("DepBase", "Overloaded"));

        let multi = index.environment_for_scope(Some("/modA/config.cpp"), &scope_multi, PROFILE_BOTH);
        assert!(multi.has_member("SubOnly", "subField"));
        assert!(multi.has_member("ProjDup", "aField"));
        assert!(!multi.has_member("ProjDup", "subField"));
        let sub = index.environment_for_scope(Some("/modSub/config.cpp"), &scope_multi, PROFILE_BOTH);
        assert!(sub.has_member("ProjDup", "subField"));
        assert!(!sub.has_member("ProjDup", "aField"));

        let server = index.environment_for_scope(Some("/modA/config.cpp"), &scope_a, PROFILE_SERVER);
        assert_eq!(server.class_parent("ProfDep").as_deref(), Some("ServerParent"));
        assert!(server.has_member("ProfDep", "ServerOnly"));
        assert!(!server.has_member("ProfDep", "ClientOnly"));
        assert_eq!(server.class_parent("ProfProj").as_deref(), Some("ProjServerBase"));
        assert!(server.has_member("ProfProj", "ServerProj"));
        assert!(!server.has_member("ProfProj", "ClientProj"));
        assert!(server.has_member("Shared", "depModField"));
        assert!(server.has_member("Shared", "DepModMethod"));
        assert!(server.has_member("Shared", "depModServerField"));
        assert!(!server.has_member("Shared", "depModClientField"));
        assert!(server.class_has_member("Shared", "DepModServerMethod"));
        assert!(!server.class_has_member("Shared", "DepModClientMethod"));
        assert!(!server.has_member("Shared", "depField"));
        assert!(server.member_is_ambiguous("Shared", "SharedOverload"));
        assert!(server.template_params_of("GenDep").is_some());
        assert!(server.template_params_of("ProjBox").is_some());
        assert!(server.type_alias_of("ProjAlias").is_some());

        let client = index.environment_for_scope(Some("/modA/config.cpp"), &scope_a, PROFILE_CLIENT);
        assert_eq!(client.class_parent("ProfDep").as_deref(), Some("ClientParent"));
        assert!(client.has_member("ProfDep", "ClientOnly"));
        assert!(!client.has_member("ProfDep", "ServerOnly"));
        assert_eq!(client.class_parent("ProfProj").as_deref(), Some("ProjClientBase"));
        assert!(client.has_member("ProfProj", "ClientProj"));
        assert!(!client.has_member("ProfProj", "ServerProj"));
        assert!(client.has_member("Shared", "depModField"));
        assert!(client.has_member("Shared", "DepModMethod"));
        assert!(client.has_member("Shared", "depModClientField"));
        assert!(!client.has_member("Shared", "depModServerField"));
        assert!(client.class_has_member("Shared", "DepModClientMethod"));
        assert!(!client.class_has_member("Shared", "DepModServerMethod"));
        assert!(!client.has_member("Shared", "depField"));
        assert!(client.member_is_ambiguous("Shared", "SharedOverload"));
    }
}
