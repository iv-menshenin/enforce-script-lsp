use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use regex::Regex;

use crate::layout::LayoutIndex;
use crate::perf_log::{event, ms};

static DIR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"dir\s*=\s*"([^"]*)""#).expect("valid dir regex"));
static FILES_ARRAY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"files\[\]\s*=\s*\{([^}]*)\}"#).expect("valid files regex"));
static DEFINES_ARRAY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"defines\[\]\s*=\s*\{([^}]*)\}"#).expect("valid defines regex"));
static REQUIRED_ADDONS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"requiredAddons\[\]\s*=\s*\{([^}]*)\}"#).expect("valid requiredAddons regex")
});
static CLASS_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bclass\s+([A-Za-z_][A-Za-z0-9_]*)"#).expect("valid class regex"));
static STRING_LIT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""([^"]*)""#).expect("valid string regex"));

/// Source location of a `<Style Name="...">` declaration in a `.styles` file.
#[derive(Debug, Clone)]
pub struct StyleLocation {
    pub path: PathBuf,
    /// 0-based line and character column of the declaration.
    pub line: u32,
    pub col: u32,
}

/// One module's `config.cpp` (a `CfgMods` entry).
#[derive(Debug, Clone)]
pub struct ModuleConfig {
    /// Absolute path of the `config.cpp` file.
    pub path: PathBuf,
    /// The `dir` field (project-relative), if present.
    #[allow(dead_code)] // used for project-root discovery (next step)
    pub dir: Option<String>,
    /// All `files[]` entries (e.g. `"dm_cons/3_Game"` or a full project path).
    pub files: Vec<String>,
    /// All `defines[]` entries (active preprocessor defines for this module).
    #[allow(dead_code)] // used for defines-aware #ifdef (next step)
    pub defines: Vec<String>,
    /// `requiredAddons[]` entries (CfgPatches dependencies: addon/config names).
    pub required_addons: Vec<String>,
    /// Class names declared in this config (CfgPatches/CfgMods identifiers)
    /// used to map `requiredAddons[]` names to module configs.
    pub addon_names: Vec<String>,
}

impl ModuleConfig {
    /// Directory that holds this `config.cpp` (the module's script root).
    pub fn directory(&self) -> Option<&Path> {
        self.path.parent()
    }
}

/// Parse a `config.cpp` source, extracting `dir`, `files[]` and `defines[]`.
pub fn parse_config(path: &Path, text: &str) -> ModuleConfig {
    let mut addon_names: Vec<String> = CLASS_NAME_RE
        .captures_iter(text)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect();
    addon_names.sort();
    addon_names.dedup();
    ModuleConfig {
        path: path.to_path_buf(),
        dir: extract_string(text),
        files: extract_string_array(text, &FILES_ARRAY_RE),
        defines: extract_string_array(text, &DEFINES_ARRAY_RE),
        required_addons: extract_string_array(text, &REQUIRED_ADDONS_RE),
        addon_names,
    }
}

/// Extract a single `dir = "value"` string assignment.
fn extract_string(text: &str) -> Option<String> {
    DIR_RE.captures(text).map(|c| c[1].to_string())
}

/// Extract all string literals from every `key[] = { "a", "b" }` array in the text.
/// `files[]` appears once per script module (game/world/mission), so we gather all.
fn extract_string_array(text: &str, array_re: &Regex) -> Vec<String> {
    let mut result = Vec::new();
    for caps in array_re.captures_iter(text) {
        let inner = &caps[1];
        for s in STRING_LIT_RE.captures_iter(inner) {
            result.push(s[1].to_string());
        }
    }
    result
}

/// Split a `files[]` entry into (prefix, last-segment).
/// `"dm_cons/3_Game"` → `("dm_cons", "3_Game")`.
/// `"DayZExpansion/Core/Scripts/3_Game"` → `("DayZExpansion/Core/Scripts", "3_Game")`.
fn split_prefix(entry: &str) -> (&str, &str) {
    match entry.rfind('/') {
        Some(idx) => (&entry[..idx], &entry[idx + 1..]),
        None => (entry, ""),
    }
}

/// Project-level model: all modules' configs, the prefix→directory map, and the
/// set of directories that actually enter compilation.
#[derive(Debug, Default, Clone)]
pub struct Workspace {
    #[allow(dead_code)] // used for dependency/vanilla roots (later steps)
    pub root: PathBuf,
    /// Extra source roots to index "лайтово" (vanilla, Expansion, ...): all `.c`
    /// files under them, regardless of config.cpp.
    pub dependency_roots: Vec<PathBuf>,
    #[allow(dead_code)] // used for per-module defines/index (later steps)
    pub configs: Vec<ModuleConfig>,
    /// `files[]` prefix → directory of the `config.cpp` that declared it.
    #[allow(dead_code)] // used for cross-module resolution (later steps)
    pub prefix_map: HashMap<String, PathBuf>,
    /// Absolute paths of every compiled directory (module layer).
    pub compiled_dirs: HashSet<PathBuf>,
    /// Default preprocessor defines applied to every file (e.g. engine feature
    /// flags like `FEATURE_NETWORK_RECONCILIATION`), configured via
    /// `defaultDefines` in initializationOptions. Merged into `defines_for`.
    pub default_defines: HashSet<String>,
    /// Defines collected from preload/`*_Defines.c` files across the workspace
    /// and dependency roots. Merged into every file's active defines.
    pub preload_defines: HashSet<String>,
    /// `defines[]` declared in dependency-root `config.cpp` files (e.g.
    /// `EXPANSIONMODHARDLINE` from a nested `DayZExpansion/Hardline/Scripts/config.cpp`).
    /// Applied globally to all analyzed files.
    pub dependency_defines: HashSet<String>,
    /// module config path → module config paths of its `requiredAddons[]`
    /// (resolved to the config owning that addon name / directory).
    pub module_dependencies: HashMap<String, HashSet<String>>,
    /// Style names collected from `.styles` files (workspace, dependency roots,
    /// vanilla `gui/looknfeel`). Used to validate `style` attributes in layouts.
    pub style_names: HashSet<String>,
    /// Source location of the first declaration of each style name.
    pub style_locations: HashMap<String, StyleLocation>,
    /// Index of `.layout` files (workspace + dependency roots) with widget
    /// names and template references, used for cross-file layout checks.
    pub layout_index: Arc<LayoutIndex>,
}

impl Workspace {
    /// Discover every `config.cpp` under `root` and build the workspace model.
    /// `dependency_roots` are extra roots (vanilla/Expansion) indexed separately.
    pub fn build(
        root: &Path,
        dependency_roots: Vec<PathBuf>,
        default_defines: Vec<String>,
    ) -> Workspace {
        Self::build_with_overrides(root, dependency_roots, default_defines, &HashMap::new())
    }

    /// Like `build`, but uses the supplied in-memory texts for open
    /// `config.cpp` files (so an unsaved edit in the editor takes effect on the
    /// debounced workspace rebuild without writing to disk).
    pub fn build_with_overrides(
        root: &Path,
        dependency_roots: Vec<PathBuf>,
        default_defines: Vec<String>,
        overrides: &HashMap<PathBuf, String>,
    ) -> Workspace {
        let total_start = Instant::now();
        let default_defines: HashSet<String> = default_defines.into_iter().collect();

        let t = Instant::now();
        let root_configs = discover_config_files(root);
        let discover_root_ms = ms(t);

        let t = Instant::now();
        let mut configs = Vec::new();
        for path in &root_configs {
            let text = overrides
                .get(path)
                .cloned()
                .or_else(|| std::fs::read_to_string(path).ok());
            if let Some(text) = text {
                configs.push(parse_config(path, &text));
            }
        }
        let load_root_configs_ms = ms(t);
        let root_configs_count = root_configs.len();

        // Dependency roots also have config.cpp files (Expansion / COT /
        // frameworks): collect their `defines[]` for `defines_for`, but do not
        // add their `files[]` to `compiled_dirs` (dependency roots are indexed
        // separately and would otherwise be indexed twice).
        let t = Instant::now();
        for dep in &dependency_roots {
            for path in discover_config_files(dep) {
                let text = overrides
                    .get(&path)
                    .cloned()
                    .or_else(|| std::fs::read_to_string(&path).ok());
                if let Some(text) = text {
                    configs.push(parse_config(&path, &text));
                }
            }
        }
        let load_dep_configs_ms = ms(t);
        let dep_configs_count = configs.len().saturating_sub(root_configs_count);
        let dependency_defines: HashSet<String> = configs
            .iter()
            .skip(root_configs_count)
            .flat_map(|cfg| cfg.defines.iter().cloned())
            .collect();

        // Map addon names (CfgPatches/CfgMods class names and config directory
        // names) to their owning config.cpp, then resolve requiredAddons[] to
        // module dependencies. Used to disambiguate duplicate classes when the
        // current module has no own declaration.
        let mut addon_to_modules: HashMap<String, Vec<String>> = HashMap::new();
        for cfg in &configs {
            let key = cfg.path.to_string_lossy().into_owned();
            if let Some(dir_name) = cfg
                .path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
            {
                addon_to_modules
                    .entry(dir_name.to_string())
                    .or_default()
                    .push(key.clone());
            }
            for name in &cfg.addon_names {
                addon_to_modules
                    .entry(name.clone())
                    .or_default()
                    .push(key.clone());
            }
        }
        let mut module_dependencies: HashMap<String, HashSet<String>> = HashMap::new();
        for cfg in &configs {
            let key = cfg.path.to_string_lossy().into_owned();
            let deps = module_dependencies.entry(key.clone()).or_default();
            for addon in &cfg.required_addons {
                if let Some(targets) = addon_to_modules.get(addon) {
                    for target in targets {
                        if target != &key {
                            deps.insert(target.clone());
                        }
                    }
                }
            }
        }

        // prefix → directory: learn from every root config.cpp that declares it.
        let t = Instant::now();
        let mut prefix_map: HashMap<String, PathBuf> = HashMap::new();
        for cfg in &configs {
            if !cfg.path.starts_with(root) {
                continue;
            }
            let Some(dir) = cfg.directory() else { continue };
            for entry in &cfg.files {
                let (prefix, _) = split_prefix(entry);
                if !prefix.is_empty() {
                    prefix_map.insert(prefix.to_string(), dir.to_path_buf());
                }
            }
        }

        // compiled dirs: resolve each root config's `files[]` entry to an
        // existing directory first (`config_dir.parent()/entry` -> standard
        // `src/mods/<Mod>/config.cpp` with `"<Mod>/.../4_World"`; then
        // `config_dir/entry`; then `root/entry`), falling back to the legacy
        // prefix-map mapping (`prefix_map[prefix] + "/" + sub`) for synthetic
        // layouts where the directory does not exist yet.
        let mut compiled_dirs = HashSet::new();
        for cfg in &configs {
            if !cfg.path.starts_with(root) {
                continue;
            }
            let dir = cfg.directory();
            for entry in &cfg.files {
                let (prefix, sub) = split_prefix(entry);
                let mut resolved = None;
                if let Some(dir) = dir {
                    let mut candidates = Vec::new();
                    if let Some(parent) = dir.parent() {
                        candidates.push(parent.join(entry));
                    }
                    candidates.push(dir.join(entry));
                    candidates.push(root.join(entry));
                    resolved = candidates.into_iter().find(|p| p.is_dir());
                }
                if let Some(actual) = resolved {
                    compiled_dirs.insert(actual.clone());
                    if !prefix.is_empty()
                        && let Some(parent) = actual.parent()
                    {
                        // Keep prefix_map consistent with the resolved layout
                        // (prefix + "/" + sub == actual).
                        prefix_map.insert(prefix.to_string(), parent.to_path_buf());
                    }
                    continue;
                }
                let base = match (dir, prefix_map.get(prefix)) {
                    (_, Some(d)) => Some(d.clone()),
                    (Some(d), None) => Some(d.to_path_buf()),
                    (None, None) => None,
                };
                if let Some(base) = base {
                    if sub.is_empty() {
                        compiled_dirs.insert(base);
                    } else {
                        compiled_dirs.insert(base.join(sub));
                    }
                }
            }
        }
        let map_dirs_ms = ms(t);

        let t = Instant::now();
        let preload_defines =
            collect_preload_defines(root, &dependency_roots, &default_defines);
        let preload_ms = ms(t);

        let t = Instant::now();
        let (style_names, style_locations) = collect_style_names(root, &dependency_roots);
        let styles_ms = ms(t);

        let t = Instant::now();
        let layout_paths = collect_layout_paths(root, &dependency_roots);
        let mut layout_index = LayoutIndex::from_files(layout_paths);
        for cfg in &configs {
            let Some(dir) = cfg.directory() else { continue };
            let dir_key = dir
                .to_string_lossy()
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_ascii_lowercase();
            for entry in &cfg.files {
                let (prefix, _) = split_prefix(entry);
                if !prefix.is_empty() {
                    layout_index
                        .prefix_aliases
                        .insert(prefix.to_ascii_lowercase(), dir_key.clone());
                }
            }
        }
        let layout_index = Arc::new(layout_index);
        let layouts_ms = ms(t);

        let workspace = Workspace {
            root: root.to_path_buf(),
            dependency_roots,
            configs,
            prefix_map,
            compiled_dirs,
            default_defines,
            preload_defines,
            dependency_defines,
            module_dependencies,
            style_names,
            style_locations,
            layout_index,
        };
        event(
            "ws.build",
            serde_json::json!({
                "root": root.display().to_string(),
                "configs": workspace.configs.len(),
                "root_configs": root_configs_count,
                "dep_configs": dep_configs_count,
                "compiled_dirs": workspace.compiled_dirs.len(),
                "default_defines": workspace.default_defines.len(),
                "preload_defines": workspace.preload_defines.len(),
                "dependency_defines": workspace.dependency_defines.len(),
                "module_dependencies": workspace.module_dependencies.len(),
                "styles": workspace.style_names.len(),
                "layouts": workspace.layout_index.files.len(),
                "discover_root_ms": discover_root_ms,
                "load_root_configs_ms": load_root_configs_ms,
                "load_dep_configs_ms": load_dep_configs_ms,
                "map_dirs_ms": map_dirs_ms,
                "preload_ms": preload_ms,
                "styles_ms": styles_ms,
                "layouts_ms": layouts_ms,
                "total_ms": ms(total_start),
            }),
        );
        workspace
    }

    /// Derive a variant of this workspace with a different set of default
    /// defines (e.g. the other client/server profile), reusing the already
    /// discovered configs, compiled dirs and style names. Only the preload
    /// defines have to be re-collected because their `#ifdef`s depend on the
    /// active defines.
    pub fn derive_with_default_defines(&self, default_defines: Vec<String>) -> Workspace {
        let total_start = Instant::now();
        let default_defines: HashSet<String> = default_defines.into_iter().collect();
        let t = Instant::now();
        let preload_defines =
            collect_preload_defines(&self.root, &self.dependency_roots, &default_defines);
        let preload_ms = ms(t);
        let workspace = Workspace {
            root: self.root.clone(),
            dependency_roots: self.dependency_roots.clone(),
            configs: self.configs.clone(),
            prefix_map: self.prefix_map.clone(),
            compiled_dirs: self.compiled_dirs.clone(),
            default_defines,
            preload_defines,
            dependency_defines: self.dependency_defines.clone(),
            module_dependencies: self.module_dependencies.clone(),
            style_names: self.style_names.clone(),
            style_locations: self.style_locations.clone(),
            layout_index: self.layout_index.clone(),
        };
        event(
            "ws.derive",
            serde_json::json!({
                "root": workspace.root.display().to_string(),
                "configs": workspace.configs.len(),
                "compiled_dirs": workspace.compiled_dirs.len(),
                "default_defines": workspace.default_defines.len(),
                "preload_defines": workspace.preload_defines.len(),
                "dependency_defines": workspace.dependency_defines.len(),
                "module_dependencies": workspace.module_dependencies.len(),
                "styles": workspace.style_names.len(),
                "layouts": workspace.layout_index.files.len(),
                "preload_ms": preload_ms,
                "total_ms": ms(total_start),
            }),
        );
        workspace
    }

    /// Whether a script file lives under a compiled directory.
    pub fn is_compiled(&self, path: &Path) -> bool {
        self.compiled_dirs
            .iter()
            .any(|dir| path.starts_with(dir))
    }

    /// Nearest `config.cpp` that owns `path` (walking up from the file).
    pub fn module_key_for(&self, path: &Path) -> Option<String> {
        let mut dir = path.parent();
        while let Some(d) = dir {
            let config = d.join("config.cpp");
            if self.configs.iter().any(|c| c.path == config) {
                return Some(config.to_string_lossy().into_owned());
            }
            dir = d.parent();
        }
        None
    }

    /// Active `defines[]` for the module that owns `path`, found by walking up
    /// from the file to the nearest `config.cpp`.
    pub fn defines_for(&self, path: &Path) -> HashSet<String> {
        let mut defines = self.default_defines.clone();
        defines.extend(self.preload_defines.iter().cloned());
        defines.extend(self.dependency_defines.iter().cloned());
        let mut dir = path.parent();
        while let Some(d) = dir {
            let config = d.join("config.cpp");
            if let Some(cfg) = self.configs.iter().find(|c| c.path == config) {
                defines.extend(cfg.defines.iter().cloned());
                return defines;
            }
            dir = d.parent();
        }
        defines
    }
}

/// Whether a `.c` file is a preload/defines source whose `#define`s should be
/// collected (preload mods, `*_Defines.c`, vanilla `1_core/defines.c`).
fn is_preload_defines_file(path: &Path) -> bool {
    if path.extension().and_then(|e| e.to_str()) != Some("c") {
        return false;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();
    if name == "defines.c" || name.ends_with("_defines.c") {
        return true;
    }
    path.components().any(|component| {
        component
            .as_os_str()
            .to_string_lossy()
            .to_lowercase()
            .contains("preload")
    })
}

fn collect_preload_defines(
    root: &Path,
    dependency_roots: &[PathBuf],
    default_defines: &HashSet<String>,
) -> HashSet<String> {
    let mut files = Vec::new();
    let mut roots = vec![root.to_path_buf()];
    roots.extend(dependency_roots.iter().cloned());
    for scan_root in &roots {
        let mut found = Vec::new();
        walk_preload_files(scan_root, &mut found);
        files.extend(found);
    }
    files.sort();
    files.dedup();

    let mut collected = HashSet::new();
    let mut known = default_defines.clone();
    // A few fixpoint passes allow one preload file to define a flag used by
    // another preload file processed later (paths are sorted).
    for _ in 0..4 {
        let mut changed = false;
        for path in &files {
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            let before = known.clone();
            let mut lexer = crate::lexer::Lexer::new(&text);
            lexer.set_active_defines(&before);
            lexer.tokenize();
            for name in lexer.defined_names() {
                if !before.contains(name) && collected.insert(name.clone()) {
                    known.insert(name.clone());
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    collected
}

/// Walk `.styles` files under the workspace/dependencies and collect every
/// `<Style Name="...">` declaration. DayZ `.styles` files are XML-like.
fn collect_style_names(
    root: &Path,
    dependency_roots: &[PathBuf],
) -> (HashSet<String>, HashMap<String, StyleLocation>) {
    let mut scan_roots = vec![root.to_path_buf()];
    scan_roots.extend(dependency_roots.iter().cloned());
    let mut style_files = Vec::new();
    for scan_root in &scan_roots {
        walk_style_files(scan_root, &mut style_files);
        // Vanilla dependency roots usually point at `.../scripts`, while the
        // styles live in the sibling `gui/looknfeel` directory.
        if let Some(parent) = scan_root.parent() {
            let looknfeel = parent.join("gui/looknfeel");
            if looknfeel.is_dir() {
                walk_style_files(&looknfeel, &mut style_files);
            }
        }
        let local_looknfeel = scan_root.join("gui/looknfeel");
        if local_looknfeel.is_dir() {
            walk_style_files(&local_looknfeel, &mut style_files);
        }
    }
    style_files.sort();
    style_files.dedup();

    let re = Regex::new(r#"<Style\s+Name="([^"]+)""#).ok();
    let mut names = HashSet::new();
    let mut locations = HashMap::new();
    let Some(re) = re else {
        return (names, locations);
    };
    for path in style_files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for (line_idx, line) in text.lines().enumerate() {
            for caps in re.captures_iter(line) {
                if let Some(name) = caps.get(1) {
                    let name_str = name.as_str().to_string();
                    names.insert(name_str.clone());
                    locations.entry(name_str).or_insert_with(|| StyleLocation {
                        path: path.clone(),
                        line: line_idx as u32,
                        col: line.chars().take(name.start()).count() as u32,
                    });
                }
            }
        }
    }
    (names, locations)
}

/// Collect `.layout` files under the workspace and dependency roots (including
/// the sibling `gui` directory of script roots where DayZ layouts live).
fn collect_layout_paths(root: &Path, dependency_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut scan_roots = vec![root.to_path_buf()];
    scan_roots.extend(dependency_roots.iter().cloned());
    let mut layout_files = Vec::new();
    for scan_root in &scan_roots {
        walk_files_with_ext(scan_root, "layout", &mut layout_files);
        if let Some(parent) = scan_root.parent() {
            let gui = parent.join("gui");
            if gui.is_dir() {
                walk_files_with_ext(&gui, "layout", &mut layout_files);
            }
        }
        let local_gui = scan_root.join("gui");
        if local_gui.is_dir() {
            walk_files_with_ext(&local_gui, "layout", &mut layout_files);
        }
    }
    layout_files.sort();
    layout_files.dedup();
    layout_files
}

fn walk_style_files(dir: &Path, out: &mut Vec<PathBuf>) {
    walk_files_with_ext(dir, "styles", out);
}

fn walk_files_with_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            walk_files_with_ext(&path, ext, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        {
            out.push(path);
        }
    }
}

fn walk_preload_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            walk_preload_files(&path, out);
        } else if is_preload_defines_file(&path) {
            out.push(path);
        }
    }
}

/// Recursively find all `config.cpp` files under `root`, skipping junk dirs.
fn discover_config_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, &mut out);
    // Deterministic config order (prefix_map / compiled_dirs / index build).
    out.sort();
    out
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            walk(&path, out);
        } else if path.file_name().and_then(|n| n.to_str()) == Some("config.cpp") {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Per-test temporary directory with a unique name (safe under parallel
    /// test runs and never touching fixed paths such as the working server's).
    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "enf-lsp-test-{}-{}-{}",
                tag,
                std::process::id(),
                id
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            TestTempDir { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn test_split_prefix() {
        assert_eq!(split_prefix("dm_cons/3_Game"), ("dm_cons", "3_Game"));
        assert_eq!(
            split_prefix("DayZExpansion/Core/Scripts/3_Game"),
            ("DayZExpansion/Core/Scripts", "3_Game")
        );
        assert_eq!(split_prefix("noprefix"), ("noprefix", ""));
    }

    #[test]
    fn test_parse_config_prefix_style() {
        let src = r#"
class CfgMods
{
	class dmBotorama_Cons
	{
		defines[] = { "DM_BOT_PROFILE" };
		class defs
		{
			class gameScriptModule { files[] = { "dm_cons/3_Game" }; };
			class worldScriptModule { files[] = { "dm_cons/4_World" }; };
			class missionScriptModule { files[] = { "dm_cons/5_Mission" }; };
		};
	};
};
"#;
        let cfg = parse_config(Path::new("/proj/src/cons/config.cpp"), src);
        assert_eq!(cfg.dir, None);
        assert_eq!(cfg.defines, vec!["DM_BOT_PROFILE"]);
        assert_eq!(
            cfg.files,
            vec!["dm_cons/3_Game", "dm_cons/4_World", "dm_cons/5_Mission"]
        );
    }

    #[test]
    fn test_parse_config_full_path_style() {
        let src = r#"
class CfgMods
{
	class DZ_Expansion_Core
	{
		dir="DayZExpansion/Core";
		class defs
		{
			class gameScriptModule { files[] = { "DayZExpansion/Core/Scripts/3_Game" }; };
			class worldScriptModule { files[] = { "DayZExpansion/Core/Scripts/4_World" }; };
		};
	};
};
"#;
        let cfg = parse_config(Path::new("/proj/DayZExpansion/Core/Scripts/config.cpp"), src);
        assert_eq!(cfg.dir.as_deref(), Some("DayZExpansion/Core"));
        assert_eq!(
            cfg.files,
            vec![
                "DayZExpansion/Core/Scripts/3_Game",
                "DayZExpansion/Core/Scripts/4_World"
            ]
        );
    }

    #[test]
    fn test_workspace_build_and_is_compiled() {
        let tmp = TestTempDir::new("ws");
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join("src/cons/3_Game")).unwrap();
        std::fs::create_dir_all(root.join("src/cons/4_World")).unwrap();
        std::fs::write(
            root.join("src/cons/config.cpp"),
            r#"
class CfgMods
{
	class M { class defs {
		class gameScriptModule { files[] = { "dm_cons/3_Game" }; };
		class worldScriptModule { files[] = { "dm_cons/4_World" }; };
	}; };
};
"#,
        )
        .unwrap();

        let ws = Workspace::build(&root, Vec::new(), Vec::new());
        assert_eq!(ws.configs.len(), 1);
        assert!(ws.is_compiled(&root.join("src/cons/3_Game/foo.c")));
        assert!(ws.is_compiled(&root.join("src/cons/4_World/bar.c")));
        assert!(!ws.is_compiled(&root.join("src/cons/unlisted.c")));
    }

    #[test]
    fn test_workspace_nested_mod_config_resolves_relative_to_parent() {
        let tmp = TestTempDir::new("ws-nested");
        let root = tmp.path().to_path_buf();
        let dir = root.join("src/mods/tR_Custom/tR_Devaliada/4_World");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            root.join("src/mods/tR_Custom/config.cpp"),
            r#"
class CfgMods
{
	class tR_Devaliada { class defs {
		class worldScriptModule { files[] = { "tR_Custom/tR_Devaliada/4_World" }; };
	}; };
};
"#,
        )
        .unwrap();
        let ws = Workspace::build(&root, Vec::new(), Vec::new());
        assert!(ws.is_compiled(&dir.join("BanditCamp/OSD_ObjectiveDispatch_BanditCamp.c")));
        assert_eq!(
            ws.prefix_map.get("tR_Custom/tR_Devaliada").map(|p| p.as_path()),
            Some(dir.parent().unwrap())
        );
    }

    #[test]
    fn test_nested_dependency_config_defines_are_collected() {
        let root_tmp = TestTempDir::new("ws-depdef-root");
        let dep_tmp = TestTempDir::new("ws-depdef-dep");
        let root = root_tmp.path();
        let dep = dep_tmp.path();
        std::fs::create_dir_all(root.join("src/mod/4_World")).unwrap();
        std::fs::write(
            root.join("src/mod/config.cpp"),
            r#"class CfgMods { class M { class defs {
                class worldScriptModule { files[] = { "Mod/4_World" }; };
            }; }; };"#,
        )
        .unwrap();
        let source = root.join("src/mod/4_World/test.c");
        std::fs::write(&source, "void F() {}\n").unwrap();
        std::fs::create_dir_all(dep.join("DayZExpansion/Hardline/Scripts")).unwrap();
        std::fs::write(
            dep.join("DayZExpansion/Hardline/Scripts/config.cpp"),
            r#"class CfgMods { class DZ_Expansion_Hardline {
                class defs {};
                defines[] = { "EXPANSIONMODHARDLINE" };
            }; };"#,
        )
        .unwrap();

        let ws = Workspace::build(root, vec![dep.to_path_buf()], Vec::new());
        assert!(ws.dependency_defines.contains("EXPANSIONMODHARDLINE"));
        assert!(ws.defines_for(&source).contains("EXPANSIONMODHARDLINE"));
    }

    #[test]
    fn test_dependency_configs_and_preload_defines_are_collected() {
        let root_tmp = TestTempDir::new("ws-preload-root");
        let dep_tmp = TestTempDir::new("ws-preload-dep");
        let root = root_tmp.path();
        let dep = dep_tmp.path();

        std::fs::create_dir_all(root.join("src/mod/4_World")).unwrap();
        std::fs::write(
            root.join("src/mod/config.cpp"),
            r#"class CfgMods { class M { class defs {
                class worldScriptModule { files[] = { "Mod/4_World" }; };
            }; defines[] = { "MOD_DEFINE" }; }; };"#,
        )
        .unwrap();
        let source = root.join("src/mod/4_World/test.c");
        std::fs::write(&source, "void F() {}\n").unwrap();

        // Dependency root with its own config.cpp and a preload defines file.
        std::fs::create_dir_all(dep.join("0_Test_Preload/Common")).unwrap();
        std::fs::create_dir_all(dep.join("SomeMod/Scripts/4_World")).unwrap();
        std::fs::write(
            dep.join("SomeMod/Scripts/config.cpp"),
            r#"class CfgMods { class D { class defs {
                class worldScriptModule { files[] = { "SomeMod/Scripts/4_World" }; };
            }; defines[] = { "DEP_DEFINE" }; }; };"#,
        )
        .unwrap();
        let dep_source = dep.join("SomeMod/Scripts/4_World/dep.c");
        std::fs::write(&dep_source, "void G() {}\n").unwrap();
        std::fs::write(
            dep.join("0_Test_Preload/Common/Test_Defines.c"),
            "#define PRELOAD_DEFINE\n",
        )
        .unwrap();

        let ws = Workspace::build(
            root,
            vec![dep.to_path_buf()],
            vec!["DEFAULT_DEFINE".to_string()],
        );
        let defines = ws.defines_for(&source);
        assert!(defines.contains("DEFAULT_DEFINE"));
        assert!(defines.contains("MOD_DEFINE"));
        assert!(defines.contains("PRELOAD_DEFINE"));
        // Dependency root config for the dependency file.
        let dep_defines = ws.defines_for(&dep_source);
        assert!(dep_defines.contains("DEP_DEFINE"));

        // Dependency `files[]` must not be added to compiled_dirs (indexed twice).
        assert!(ws.is_compiled(&source));
        assert!(!ws.is_compiled(&dep_source));
    }

    #[test]
    fn test_build_with_overrides_uses_unsaved_config_text() {
        let tmp = TestTempDir::new("ws-override");
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join("src/mod/4_World")).unwrap();
        std::fs::create_dir_all(root.join("src/mod/5_Mission")).unwrap();
        let cfg_path = root.join("src/mod/config.cpp");
        std::fs::write(
            &cfg_path,
            r#"class CfgMods { class M { class defs {
                class worldScriptModule { files[] = { "Mod/4_World" }; };
            }; }; };"#,
        )
        .unwrap();
        let mission_file = root.join("src/mod/5_Mission/test.c");
        std::fs::write(&mission_file, "").unwrap();

        let disk_ws = Workspace::build(&root, Vec::new(), Vec::new());
        assert!(!disk_ws.is_compiled(&mission_file));

        let mut overrides = HashMap::new();
        overrides.insert(
            cfg_path,
            r#"class CfgMods { class M { class defs {
                class worldScriptModule { files[] = { "Mod/4_World" }; };
                class missionScriptModule { files[] = { "Mod/5_Mission" }; };
            }; }; };"#
                .to_string(),
        );
        let ws = Workspace::build_with_overrides(&root, Vec::new(), Vec::new(), &overrides);
        assert!(ws.is_compiled(&mission_file));
    }

    #[test]
    fn test_collect_style_names_from_workspace_and_vanilla_sibling() {
        let root_tmp = TestTempDir::new("ws-styles-root");
        let dep_tmp = TestTempDir::new("ws-styles-dep");
        let root = root_tmp.path();
        let dep = dep_tmp.path();

        let styles_dir = root.join("src/mod/GUI/looknfeel");
        std::fs::create_dir_all(&styles_dir).unwrap();
        std::fs::write(
            styles_dir.join("mod.styles"),
            r#"<WidgetStyles><Widget Name="PanelWidget"><Style Name="ModStyle" /></Widget></WidgetStyles>"#,
        )
        .unwrap();

        // Simulate `.../DayZ Projects/scripts` with `.../gui/looknfeel/dayzwidgets.styles`.
        let dep_scripts = dep.join("scripts");
        let vanilla_styles = dep.join("gui/looknfeel");
        std::fs::create_dir_all(&dep_scripts).unwrap();
        std::fs::create_dir_all(&vanilla_styles).unwrap();
        std::fs::write(
            vanilla_styles.join("dayzwidgets.styles"),
            r#"<WidgetStyles><Widget Name="PanelWidget"><Style Name="DayZDefaultPanel" /></Widget></WidgetStyles>"#,
        )
        .unwrap();

        let ws = Workspace::build(root, vec![dep_scripts], Vec::new());
        assert!(ws.style_names.contains("ModStyle"));
        assert!(ws.style_names.contains("DayZDefaultPanel"));
    }

    #[test]
    fn test_defines_for_applies_default_defines_to_vanilla_path() {
        let tmp = TestTempDir::new("ws-defines");
        let root = tmp.path().to_path_buf();

        let ws = Workspace::build(&root, Vec::new(), vec!["FEATURE_X".to_string()]);

        // A path with no config.cpp anywhere up the tree must still see the
        // default defines (vanilla/engine files have no config.cpp).
        let defines = ws.defines_for(Path::new("/nonexistent/vanilla/foo.c"));
        assert!(defines.contains("FEATURE_X"));
    }

    #[test]
    fn test_collect_layout_index_and_style_locations() {
        let root_tmp = TestTempDir::new("ws-layouts-root");
        let dep_tmp = TestTempDir::new("ws-layouts-dep");
        let root = root_tmp.path();
        let dep = dep_tmp.path();

        let layouts_dir = root.join("Mod/GUI");
        std::fs::create_dir_all(&layouts_dir).unwrap();
        std::fs::write(
            layouts_dir.join("Base.layout"),
            "FrameWidgetClass Base {\n  {\n    TextWidgetClass BaseText { text \"x\" }\n  }\n}\n",
        )
        .unwrap();
        std::fs::write(
            layouts_dir.join("Page.layout"),
            "FrameWidgetClass Page {\n  layout \"Mod/GUI/Base.layout\"\n  {\n    ButtonWidgetClass PageButton {}\n  }\n}\n",
        )
        .unwrap();

        std::fs::write(
            root.join("config.cpp"),
            "class CfgPatches { class dm_layout { files[] = { \"dm_layout/4_World\" }; }; };\n",
        )
        .unwrap();

        let styles_dir = root.join("Mod/GUI/looknfeel");
        std::fs::create_dir_all(&styles_dir).unwrap();
        std::fs::write(
            styles_dir.join("mod.styles"),
            "\n<WidgetStyles>\n  <Style Name=\"ModStyle\" />\n</WidgetStyles>\n",
        )
        .unwrap();

        // Dependency root script dir with a sibling `gui/layouts` directory.
        let dep_scripts = dep.join("scripts");
        let dep_layouts = dep.join("gui/layouts");
        std::fs::create_dir_all(&dep_scripts).unwrap();
        std::fs::create_dir_all(&dep_layouts).unwrap();
        std::fs::write(
            dep_layouts.join("Vanilla.layout"),
            "FrameWidgetClass Vanilla {}\n",
        )
        .unwrap();

        let ws = Workspace::build(root, vec![dep_scripts], Vec::new());
        assert_eq!(ws.layout_index.files.len(), 3, "{:?}", ws.layout_index.files.iter().map(|f| &f.key).collect::<Vec<_>>());
        assert!(ws.layout_index.has_file("Mod/GUI/Page.layout"));
        assert!(
            ws.layout_index.has_file("dm_layout/Mod/GUI/Page.layout"),
            "config.cpp prefix must map to the mod directory: {:?}",
            ws.layout_index.prefix_aliases
        );
        assert_eq!(
            ws.layout_index.widget_state("dm_layout/Mod/GUI/Page.layout", "BaseText"),
            Some(true)
        );
        assert!(ws.layout_index.has_file("Vanilla.layout"));
        assert!(!ws.layout_index.has_file("Mod/GUI/Absent.layout"));
        assert_eq!(
            ws.layout_index.widget_state("Mod/GUI/Page.layout", "BaseText"),
            Some(true)
        );
        assert_eq!(
            ws.layout_index.widget_state("Mod/GUI/Page.layout", "Nope"),
            Some(false)
        );
        let style_loc = ws.style_locations.get("ModStyle").unwrap();
        assert_eq!(style_loc.line, 2);
        assert!(style_loc.col > 0);
        assert!(style_loc.path.ends_with("mod.styles"));
    }
}
