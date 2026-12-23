//! Persistent dependency-index snapshot cache.
//!
//! Only dependency roots (vanilla/Expansion/COT/CF) are cached: they are ~5k
//! files and rarely change. Project files (~300) are always parsed fresh, which
//! keeps invalidation simple (no per-file partial cache for the active project).
//!
//! Cache format is a small self-contained binary format (no external
//! dependencies): header + FNV-1a checksum + payload. `Parameter.default_value`
//! (an AST `Expression`) is intentionally not stored: after indexing the LSP
//! uses the preformatted `Symbol.signature` and parameter `type_ref/name`, so
//! the expression is not needed. Everything is validated by format version,
//! fingerprint (dependency file metadata + defines/config state), magic and
//! checksum; any I/O/decode error silently falls back to a full build.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::index::{ClassParentOp, FileIndexData, IndexedUsage, UsageRole, PROFILE_BOTH};
use crate::parser::{Parameter, Position, Span, TypeRef};
use crate::perf_log::{event, ms, rss_mb};
use crate::semantic::{Symbol, SymbolKind};
use crate::workspace::Workspace;

const MAGIC: &[u8; 8] = b"ENFDC001";
const FORMAT_VERSION: u32 = 7;

fn valid_profile_mask(mask: u8) -> bool {
    mask != 0 && (mask & !PROFILE_BOTH) == 0
}
const MAX_CACHE_ENTRIES: usize = 5;

// ---------------------------------------------------------------------------
// Fingerprint (FNV-1a 64-bit over metadata/config state)
// ---------------------------------------------------------------------------

struct Fnv64(u64);

impl Fnv64 {
    fn new() -> Self {
        Fnv64(0xcbf29ce484222325)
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
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn u128(&mut self, v: u128) {
        self.bytes(&v.to_le_bytes());
    }
    fn usize(&mut self, v: usize) {
        self.u64(v as u64);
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
    fn finish(&self) -> u64 {
        self.0
    }
}

fn sorted_strings(set: &HashSet<String>) -> Vec<&String> {
    let mut v: Vec<&String> = set.iter().collect();
    v.sort();
    v
}

fn dependency_fingerprint(
    workspaces: &[Workspace],
    dep_files: &[PathBuf],
    index_dependency_usages: bool,
) -> String {
    let mut h = Fnv64::new();
    h.bytes(MAGIC);
    h.u32(FORMAT_VERSION);
    h.u8(index_dependency_usages as u8);
    h.usize(workspaces.len());
    for ws in workspaces {
        h.str(&ws.root.to_string_lossy());
        let mut deps = ws.dependency_roots.clone();
        deps.sort();
        h.usize(deps.len());
        for d in &deps {
            h.str(&d.to_string_lossy());
        }
        for set in [&ws.default_defines, &ws.preload_defines] {
            let names = sorted_strings(set);
            h.usize(names.len());
            for name in names {
                h.str(name);
            }
        }
        let mut configs: Vec<_> = ws.configs.iter().collect();
        configs.sort_by(|a, b| a.path.cmp(&b.path));
        h.usize(configs.len());
        for cfg in configs {
            h.str(&cfg.path.to_string_lossy());
            h.opt_str(&cfg.dir);
            h.usize(cfg.files.len());
            for f in &cfg.files {
                h.str(f);
            }
            h.usize(cfg.defines.len());
            for d in &cfg.defines {
                h.str(d);
            }
        }
    }
    h.usize(dep_files.len());
    for path in dep_files {
        h.str(&path.to_string_lossy());
        match std::fs::metadata(path) {
            Ok(md) => {
                h.u8(1);
                h.usize(md.len() as usize);
                let nanos = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                h.u128(nanos);
            }
            Err(_) => h.u8(0),
        }
    }
    format!("{:016x}", h.finish())
}

fn workspace_dir(workspaces: &[Workspace]) -> PathBuf {
    let mut h = Fnv64::new();
    if let Some(first) = workspaces.first() {
        h.str(&first.root.to_string_lossy());
        let mut deps = first.dependency_roots.clone();
        deps.sort();
        for d in &deps {
            h.str(&d.to_string_lossy());
        }
    }
    let base = if let Some(v) = std::env::var_os("XDG_CACHE_HOME") {
        PathBuf::from(v).join("enforce-script-lsp")
    } else if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join(".cache").join("enforce-script-lsp")
    } else {
        PathBuf::from("/tmp/enforce-script-lsp/cache")
    };
    base.join(format!("{:016x}", h.finish()))
}

// ---------------------------------------------------------------------------
// Binary writer / reader
// ---------------------------------------------------------------------------

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Writer {
            buf: Vec::with_capacity(1024 * 1024),
        }
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.u8(v as u8);
    }
    fn var_u64(&mut self, mut v: u64) {
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            self.buf.push(byte);
            if v == 0 {
                break;
            }
        }
    }
    fn usize(&mut self, v: usize) {
        self.var_u64(v as u64);
    }
    fn str(&mut self, s: &str) {
        self.usize(s.len());
        self.buf.extend_from_slice(s.as_bytes());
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
    fn span(&mut self, s: &Span) {
        self.usize(s.start.line);
        self.usize(s.start.column);
        self.usize(s.start.offset);
        self.usize(s.end.line);
        self.usize(s.end.column);
        self.usize(s.end.offset);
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
    fn parameter(&mut self, p: &Parameter) {
        self.usize(p.modifiers.len());
        for m in &p.modifiers {
            self.str(m);
        }
        self.type_ref(&p.type_ref);
        self.str(&p.name);
        self.span(&p.name_span);
        self.span(&p.type_span);
        self.span(&p.span);
    }
    fn symbol(&mut self, s: &Symbol) {
        self.str(&s.name);
        self.u8(symbol_kind_to_u8(&s.kind));
        match &s.type_ref {
            Some(t) => {
                self.u8(1);
                self.type_ref(t);
            }
            None => self.u8(0),
        }
        self.span(&s.span);
        self.usize(s.scope);
        self.usize(s.modifiers.len());
        for m in &s.modifiers {
            self.str(m);
        }
        self.opt_str(&s.parent);
        self.opt_str(&s.value);
        self.opt_str(&s.signature);
        self.usize(s.parameters.len());
        for p in &s.parameters {
            self.parameter(p);
        }
    }
    fn masks(&mut self, masks: &[u8], expected: usize) {
        self.usize(expected);
        for i in 0..expected {
            let mask = masks.get(i).copied().unwrap_or(PROFILE_BOTH);
            let mask = if valid_profile_mask(mask) {
                mask
            } else {
                PROFILE_BOTH
            };
            self.u8(mask);
        }
    }
    fn usage(&mut self, u: &IndexedUsage) {
        self.str(&u.name);
        self.str(&u.uri);
        self.span(&u.span);
        self.u8(usage_role_to_u8(u.role));
        self.opt_str(&u.enclosing_class);
        match u.enclosing_method_line {
            Some(line) => {
                self.u8(1);
                self.usize(line);
            }
            None => self.u8(0),
        }
        self.opt_str(&u.object_name);
    }
    fn file_data(&mut self, d: &FileIndexData) {
        self.str(&d.uri);
        self.opt_str(&d.module);
        self.usize(d.symbols.len());
        for s in &d.symbols {
            self.symbol(s);
        }
        self.masks(&d.symbol_profiles, d.symbols.len());
        self.usize(d.class_parent_ops.len());
        for op in &d.class_parent_ops {
            match op {
                ClassParentOp::Class {
                    name,
                    extends,
                    is_modded,
                } => {
                    self.u8(0);
                    self.str(name);
                    self.opt_str(extends);
                    self.bool(*is_modded);
                }
                ClassParentOp::Alias { name, target } => {
                    self.u8(1);
                    self.str(name);
                    self.str(target);
                }
            }
        }
        self.masks(&d.class_parent_profiles, d.class_parent_ops.len());
        self.usize(d.class_decl_parents.len());
        for (name, extends) in &d.class_decl_parents {
            self.str(name);
            self.opt_str(extends);
        }
        self.masks(&d.class_decl_parent_masks, d.class_decl_parents.len());
        self.usize(d.class_template_params.len());
        for (name, params) in &d.class_template_params {
            self.str(name);
            self.usize(params.len());
            for param in params {
                self.str(param);
            }
        }
        self.masks(&d.class_template_profiles, d.class_template_params.len());
        self.usize(d.type_aliases.len());
        for (name, ty) in &d.type_aliases {
            self.str(name);
            self.type_ref(ty);
        }
        self.masks(&d.type_alias_profiles, d.type_aliases.len());
        self.usize(d.local_types.len());
        for (k, v) in &d.local_types {
            self.str(k);
            self.str(v);
        }
        self.usize(d.usages.len());
        for u in &d.usages {
            self.usage(u);
        }
        let usage_masks: Vec<u8> = (0..d.usages.len())
            .map(|i| {
                d.usage_profiles
                    .get(i)
                    .copied()
                    .unwrap_or_else(|| d.usages.get(i).map(|u| u.profiles).unwrap_or(PROFILE_BOTH))
            })
            .collect();
        self.masks(&usage_masks, d.usages.len());
        self.usize(d.symbol_name_spans.len());
        for (name, start, end, name_span) in &d.symbol_name_spans {
            self.str(name);
            self.usize(*start);
            self.usize(*end);
            self.span(name_span);
        }
        self.usize(d.local_defs.len());
        for def in &d.local_defs {
            self.str(&def.name);
            self.span(&def.span);
            self.usize(def.method_line);
        }
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        if end > self.buf.len() {
            return None;
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Some(slice)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn var_u64(&mut self) -> Option<u64> {
        let mut result = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = self.u8()?;
            if shift >= 64 {
                return None;
            }
            result |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Some(result);
            }
            shift += 7;
        }
    }
    fn usize(&mut self) -> Option<usize> {
        let v = self.var_u64()?;
        usize::try_from(v).ok()
    }
    fn count(&mut self, max: usize) -> Option<usize> {
        let n = self.usize()?;
        if n > max {
            return None;
        }
        Some(n)
    }
    fn string(&mut self) -> Option<String> {
        let len = self.count(16 * 1024 * 1024)?;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).ok()
    }
    fn opt_str(&mut self) -> Option<Option<String>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(self.string()?)),
            _ => None,
        }
    }
    fn masks(&mut self, expected: usize) -> Option<Vec<u8>> {
        let n = self.usize()?;
        if n != expected {
            return None;
        }
        let mut masks = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            let mask = self.u8()?;
            if !valid_profile_mask(mask) {
                return None;
            }
            masks.push(mask);
        }
        Some(masks)
    }
    fn span(&mut self) -> Option<Span> {
        let start = Position::new(self.usize()?, self.usize()?, self.usize()?);
        let end = Position::new(self.usize()?, self.usize()?, self.usize()?);
        Some(Span::new(start, end))
    }
    fn type_ref(&mut self) -> Option<TypeRef> {
        match self.u8()? {
            0 => Some(TypeRef::Primitive(self.string()?)),
            1 => Some(TypeRef::Class(self.string()?)),
            2 => {
                let name = self.string()?;
                let n = self.count(1000)?;
                let mut args = Vec::with_capacity(n.min(64));
                for _ in 0..n {
                    args.push(self.type_ref()?);
                }
                Some(TypeRef::Template(name, args))
            }
            3 => {
                let inner = Box::new(self.type_ref()?);
                let size = match self.u8()? {
                    0 => None,
                    1 => Some(self.usize()?),
                    _ => return None,
                };
                Some(TypeRef::Array(inner, size))
            }
            4 => Some(TypeRef::Auto),
            _ => None,
        }
    }
    fn parameter(&mut self) -> Option<Parameter> {
        let n = self.count(1000)?;
        let mut modifiers = Vec::with_capacity(n.min(16));
        for _ in 0..n {
            modifiers.push(self.string()?);
        }
        let type_ref = self.type_ref()?;
        let name = self.string()?;
        let name_span = self.span()?;
        let type_span = self.span()?;
        let span = self.span()?;
        Some(Parameter {
            modifiers,
            type_ref,
            name,
            name_span,
            type_span,
            // Default value is an AST expression; not needed after indexing
            // (signature is preformatted in Symbol.signature).
            default_value: None,
            span,
        })
    }
    fn symbol(&mut self) -> Option<Symbol> {
        let name = self.string()?;
        let kind = symbol_kind_from_u8(self.u8()?)?;
        let type_ref = match self.u8()? {
            0 => None,
            1 => Some(self.type_ref()?),
            _ => return None,
        };
        let span = self.span()?;
        let scope = self.usize()?;
        let n = self.count(100_000)?;
        let mut modifiers = Vec::with_capacity(n.min(16));
        for _ in 0..n {
            modifiers.push(self.string()?);
        }
        let parent = self.opt_str()?;
        let value = self.opt_str()?;
        let signature = self.opt_str()?;
        let pn = self.count(10_000)?;
        let mut parameters = Vec::with_capacity(pn.min(64));
        for _ in 0..pn {
            parameters.push(self.parameter()?);
        }
        Some(Symbol {
            name,
            kind,
            type_ref,
            span,
            scope,
            modifiers,
            parent,
            value,
            signature,
            parameters,
        })
    }
    fn usage(&mut self) -> Option<IndexedUsage> {
        let name = self.string()?;
        let uri = self.string()?;
        let span = self.span()?;
        let role = usage_role_from_u8(self.u8()?)?;
        let enclosing_class = self.opt_str()?;
        let enclosing_method_line = match self.u8()? {
            0 => None,
            1 => Some(self.usize()?),
            _ => return None,
        };
        let object_name = self.opt_str()?;
        Some(IndexedUsage {
            name,
            uri,
            span,
            role,
            enclosing_class,
            enclosing_method_line,
            object_name,
            profiles: PROFILE_BOTH,
        })
    }
    fn file_data(&mut self) -> Option<FileIndexData> {
        let uri = self.string()?;
        let module = self.opt_str()?;
        let sn = self.count(10_000_000)?;
        let mut symbols = Vec::with_capacity(sn.min(4096));
        for _ in 0..sn {
            symbols.push(self.symbol()?);
        }
        let symbol_profiles = self.masks(symbols.len())?;
        let on = self.count(1_000_000)?;
        let mut class_parent_ops = Vec::with_capacity(on.min(1024));
        for _ in 0..on {
            class_parent_ops.push(match self.u8()? {
                0 => ClassParentOp::Class {
                    name: self.string()?,
                    extends: self.opt_str()?,
                    is_modded: self.bool()?,
                },
                1 => ClassParentOp::Alias {
                    name: self.string()?,
                    target: self.string()?,
                },
                _ => return None,
            });
        }
        let class_parent_profiles = self.masks(class_parent_ops.len())?;
        let cn = self.count(1_000_000)?;
        let mut class_decl_parents = Vec::with_capacity(cn.min(1024));
        for _ in 0..cn {
            class_decl_parents.push((self.string()?, self.opt_str()?));
        }
        let class_decl_parent_masks = self.masks(class_decl_parents.len())?;
        let tn = self.count(1_000_000)?;
        let mut class_template_params = Vec::with_capacity(tn.min(1024));
        for _ in 0..tn {
            let name = self.string()?;
            let pn = self.count(1000)?;
            let mut params = Vec::with_capacity(pn.min(16));
            for _ in 0..pn {
                params.push(self.string()?);
            }
            class_template_params.push((name, params));
        }
        let class_template_profiles = self.masks(class_template_params.len())?;
        let an = self.count(1_000_000)?;
        let mut type_aliases = Vec::with_capacity(an.min(1024));
        for _ in 0..an {
            type_aliases.push((self.string()?, self.type_ref()?));
        }
        let type_alias_profiles = self.masks(type_aliases.len())?;
        let ln = self.count(10_000_000)?;
        let mut local_types = HashMap::new();
        for _ in 0..ln {
            local_types.insert(self.string()?, self.string()?);
        }
        let un = self.count(10_000_000)?;
        let mut usages = Vec::with_capacity(un.min(4096));
        for _ in 0..un {
            usages.push(self.usage()?);
        }
        let usage_profiles = self.masks(usages.len())?;
        for (usage, mask) in usages.iter_mut().zip(usage_profiles.iter()) {
            usage.profiles = *mask;
        }
        let sn = self.count(10_000_000)?;
        let mut symbol_name_spans = Vec::with_capacity(sn.min(4096));
        for _ in 0..sn {
            let name = self.string()?;
            let start = self.usize()?;
            let end = self.usize()?;
            let name_span = self.span()?;
            symbol_name_spans.push((name, start, end, name_span));
        }
        let dn = self.count(10_000_000)?;
        let mut local_defs = Vec::with_capacity(dn.min(4096));
        for _ in 0..dn {
            local_defs.push(crate::index::LocalDef {
                name: self.string()?,
                span: self.span()?,
                method_line: self.usize()?,
            });
        }
        Some(FileIndexData {
            uri,
            module,
            symbols,
            symbol_profiles,
            class_parent_ops,
            class_parent_profiles,
            class_decl_parents,
            class_decl_parent_masks,
            class_template_params,
            class_template_profiles,
            type_aliases,
            type_alias_profiles,
            usages,
            usage_profiles,
            local_types,
            symbol_name_spans,
            local_defs,
        })
    }
}

fn symbol_kind_to_u8(kind: &SymbolKind) -> u8 {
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

fn symbol_kind_from_u8(v: u8) -> Option<SymbolKind> {
    Some(match v {
        0 => SymbolKind::Class,
        1 => SymbolKind::Enum,
        2 => SymbolKind::Function,
        3 => SymbolKind::Method,
        4 => SymbolKind::Field,
        5 => SymbolKind::Variable,
        6 => SymbolKind::Parameter,
        7 => SymbolKind::EnumVariant,
        _ => return None,
    })
}

fn usage_role_to_u8(role: UsageRole) -> u8 {
    match role {
        UsageRole::Bare => 0,
        UsageRole::MemberObject => 1,
        UsageRole::MemberMember => 2,
        UsageRole::Type => 3,
    }
}

fn usage_role_from_u8(v: u8) -> Option<UsageRole> {
    Some(match v {
        0 => UsageRole::Bare,
        1 => UsageRole::MemberObject,
        2 => UsageRole::MemberMember,
        3 => UsageRole::Type,
        _ => return None,
    })
}

fn checksum(bytes: &[u8]) -> u64 {
    let mut h = Fnv64::new();
    h.bytes(bytes);
    h.finish()
}

fn finalize_snapshot(body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 24);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&checksum(&body).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

#[allow(dead_code)] // used by tests (the index build streams via DependencySnapshotBuilder)
fn encode_snapshot(fingerprint: &str, files: &[FileIndexData]) -> Vec<u8> {
    let mut body = Writer::new();
    body.str(fingerprint);
    body.usize(files.len());
    for f in files {
        body.file_data(f);
    }
    finalize_snapshot(body.buf)
}

fn decode_snapshot(bytes: &[u8]) -> Option<(String, Vec<FileIndexData>)> {
    if bytes.len() < 8 + 4 + 8 + 8 {
        return None;
    }
    if &bytes[0..8] != MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    if version != FORMAT_VERSION {
        return None;
    }
    let expected_sum = u64::from_le_bytes(bytes[12..20].try_into().ok()?);
    let body = &bytes[20..];
    if checksum(body) != expected_sum {
        return None;
    }
    let mut r = Reader::new(body);
    let fingerprint = r.string()?;
    let n = r.count(10_000_000)?;
    let mut files = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        files.push(r.file_data()?);
    }
    if r.pos != body.len() {
        return None;
    }
    Some((fingerprint, files))
}

// ---------------------------------------------------------------------------
// Lookup / save API
// ---------------------------------------------------------------------------

pub struct DepCacheLookup {
    pub path: PathBuf,
    pub fingerprint: String,
    pub fingerprint_ms: f64,
    pub hit: bool,
    pub files: Vec<FileIndexData>,
    pub load_ms: f64,
    pub bytes: u64,
}

fn log_miss(path: &Path, fingerprint: &str, reason: &str, fingerprint_ms: f64, extra: serde_json::Value) {
    let mut fields = serde_json::json!({
        "path": path.display().to_string(),
        "fingerprint": fingerprint,
        "format_version": FORMAT_VERSION,
        "reason": reason,
        "fingerprint_ms": fingerprint_ms,
    });
    if let (Some(obj), serde_json::Value::Object(extra)) = (fields.as_object_mut(), extra) {
        for (k, v) in extra {
            obj.insert(k, v);
        }
    }
    event("cache.miss", fields);
}

/// Compute the dependency fingerprint and try to load a cached dependency
/// snapshot. Logs `cache.lookup`/`cache.hit`/`cache.miss` with timings and
/// failure reason. Never fails the build: any problem returns a miss.
pub fn lookup_dependency_snapshot(
    workspaces: &[Workspace],
    dep_files: &[PathBuf],
    index_dependency_usages: bool,
) -> DepCacheLookup {
    let fp_start = Instant::now();
    let fingerprint = dependency_fingerprint(workspaces, dep_files, index_dependency_usages);
    let fingerprint_ms = ms(fp_start);
    let dir = workspace_dir(workspaces);
    let path = dir.join(format!("dep-{}.bin", fingerprint));
    event(
        "cache.lookup",
        serde_json::json!({
            "path": path.display().to_string(),
            "fingerprint": fingerprint,
            "format_version": FORMAT_VERSION,
            "dep_files": dep_files.len(),
            "fingerprint_ms": fingerprint_ms,
        }),
    );
    if dep_files.is_empty() {
        log_miss(&path, &fingerprint, "no_dependency_files", fingerprint_ms, serde_json::json!({}));
        return DepCacheLookup {
            path,
            fingerprint,
            fingerprint_ms,
            hit: false,
            files: Vec::new(),
            load_ms: 0.0,
            bytes: 0,
        };
    }

    let load_start = Instant::now();
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(_) => {
            let reason = if dir
                .read_dir()
                .map(|mut it| {
                    it.any(|e| {
                        e.ok()
                            .map(|e| e.file_name().to_string_lossy().starts_with("dep-"))
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false)
            {
                "fingerprint_changed"
            } else {
                "no_file"
            };
            let load_ms = ms(load_start);
            log_miss(&path, &fingerprint, reason, fingerprint_ms, serde_json::json!({"load_ms": load_ms}));
            return DepCacheLookup {
                path,
                fingerprint,
                fingerprint_ms,
                hit: false,
                files: Vec::new(),
                load_ms,
                bytes: 0,
            };
        }
    };
    let bytes_len = bytes.len() as u64;
    let decoded = decode_snapshot(&bytes);
    let load_ms = ms(load_start);
    match decoded {
        Some((cached_fp, files)) if cached_fp == fingerprint => {
            let symbols: usize = files.iter().map(|f| f.symbols.len()).sum();
            event(
                "cache.hit",
                serde_json::json!({
                    "path": path.display().to_string(),
                    "fingerprint": fingerprint,
                    "format_version": FORMAT_VERSION,
                    "files": files.len(),
                    "symbols": symbols,
                    "bytes": bytes_len,
                    "fingerprint_ms": fingerprint_ms,
                    "load_ms": load_ms,
                    "rss_mb": rss_mb(),
                }),
            );
            DepCacheLookup {
                path,
                fingerprint,
                fingerprint_ms,
                hit: true,
                files,
                load_ms,
                bytes: bytes_len,
            }
        }
        Some((_cached_fp, _)) => {
            log_miss(
                &path,
                &fingerprint,
                "fingerprint_mismatch",
                fingerprint_ms,
                serde_json::json!({"load_ms": load_ms, "bytes": bytes_len}),
            );
            DepCacheLookup {
                path,
                fingerprint,
                fingerprint_ms,
                hit: false,
                files: Vec::new(),
                load_ms,
                bytes: bytes_len,
            }
        }
        None => {
            // Distinguish format/version mismatch from plain corruption.
            let reason = if bytes.len() >= 12
                && &bytes[0..8] == MAGIC
                && u32::from_le_bytes(bytes[8..12].try_into().unwrap_or([0; 4])) != FORMAT_VERSION
            {
                "format_version"
            } else {
                "corrupt"
            };
            log_miss(
                &path,
                &fingerprint,
                reason,
                fingerprint_ms,
                serde_json::json!({"load_ms": load_ms, "bytes": bytes_len}),
            );
            DepCacheLookup {
                path,
                fingerprint,
                fingerprint_ms,
                hit: false,
                files: Vec::new(),
                load_ms,
                bytes: bytes_len,
            }
        }
    }
}

/// Incrementally serializes dependency-index data into the snapshot format
/// while the index builder consumes freshly parsed dependency files. This
/// avoids cloning every dependency `FileIndexData` just to save the snapshot
/// after the merge (large temporary memory saving on cold cache builds).
pub struct DependencySnapshotBuilder {
    path: PathBuf,
    fingerprint: String,
    body: Writer,
    expected_files: usize,
    added_files: usize,
    encode_ms: f64,
}

impl DependencySnapshotBuilder {
    pub fn new(lookup: &DepCacheLookup, expected_files: usize) -> Self {
        let mut body = Writer::new();
        body.str(&lookup.fingerprint);
        body.usize(expected_files);
        DependencySnapshotBuilder {
            path: lookup.path.clone(),
            fingerprint: lookup.fingerprint.clone(),
            body,
            expected_files,
            added_files: 0,
            encode_ms: 0.0,
        }
    }

    /// Serialize one dependency file into the in-progress snapshot.
    pub fn add(&mut self, data: &FileIndexData) {
        let t = Instant::now();
        self.body.file_data(data);
        self.encode_ms += ms(t);
        self.added_files += 1;
    }

    /// Finish and atomically write the snapshot. Refuses to save if the number
    /// of added files does not match the header count (e.g. a read error).
    pub fn finish(self) -> bool {
        if self.added_files != self.expected_files {
            return false;
        }
        let bytes = finalize_snapshot(self.body.buf);
        write_snapshot_bytes(
            &self.path,
            &self.fingerprint,
            self.expected_files,
            &bytes,
            self.encode_ms,
        )
    }
}

/// Atomically write encoded snapshot bytes and log `cache.save`/`cache.save_error`.
fn write_snapshot_bytes(
    path: &Path,
    fingerprint: &str,
    files: usize,
    bytes: &[u8],
    serialize_ms: f64,
) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        event(
            "cache.save_error",
            serde_json::json!({"stage": "create_dir", "error": e.kind().to_string()}),
        );
        return false;
    }
    let tmp = dir.join(format!(
        ".dep-{}-{}.tmp",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    ));
    let t = Instant::now();
    let write_res = std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path));
    let write_ms = ms(t);
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        event(
            "cache.save_error",
            serde_json::json!({
                "stage": "write",
                "error": e.kind().to_string(),
                "path": path.display().to_string(),
            }),
        );
        return false;
    }
    event(
        "cache.save",
        serde_json::json!({
            "path": path.display().to_string(),
            "fingerprint": fingerprint,
            "format_version": FORMAT_VERSION,
            "files": files,
            "bytes": bytes.len(),
            "serialize_ms": serialize_ms,
            "write_ms": write_ms,
            "rss_mb": rss_mb(),
        }),
    );
    evict_old_entries(dir);
    true
}

fn evict_old_entries(dir: &Path) {
    let Ok(entries) = dir.read_dir() else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("dep-") && name.ends_with(".bin")) {
            continue;
        }
        let Ok(md) = entry.metadata() else { continue };
        let modified = md.modified().unwrap_or(UNIX_EPOCH);
        files.push((path, md.len(), modified));
    }
    if files.len() <= MAX_CACHE_ENTRIES {
        return;
    }
    files.sort_by_key(|(_, _, modified)| *modified);
    let mut removed_files = 0usize;
    let mut removed_bytes = 0u64;
    let keep_from = files.len() - MAX_CACHE_ENTRIES;
    for (path, len, _) in files.iter().take(keep_from) {
        if std::fs::remove_file(path).is_ok() {
            removed_files += 1;
            removed_bytes += *len;
        }
    }
    let kept_bytes: u64 = files.iter().skip(keep_from).map(|(_, len, _)| *len).sum();
    if removed_files > 0 {
        event(
            "cache.evict",
            serde_json::json!({
                "removed_files": removed_files,
                "removed_bytes": removed_bytes,
                "kept_bytes": kept_bytes,
            }),
        );
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{PROFILE_CLIENT, PROFILE_SERVER};
    use crate::parser::{Parameter, Position, Span, TypeRef};

    fn sample_data() -> FileIndexData {
        let span = Span::new(Position::new(1, 2, 3), Position::new(1, 8, 9));
        FileIndexData {
            uri: "file:///dep/Foo.c".to_string(),
            module: Some("/dep/config.cpp".to_string()),
            symbols: vec![Symbol {
                name: "Foo".to_string(),
                kind: SymbolKind::Class,
                type_ref: Some(TypeRef::Class("Foo".to_string())),
                span: span.clone(),
                scope: 0,
                modifiers: vec!["modded".to_string()],
                parent: None,
                value: None,
                signature: None,
                parameters: Vec::new(),
            }, Symbol {
                name: "Bar".to_string(),
                kind: SymbolKind::Method,
                type_ref: Some(TypeRef::Template(
                    "array".to_string(),
                    vec![TypeRef::Primitive("int".to_string())],
                )),
                span: span.clone(),
                scope: 0,
                modifiers: Vec::new(),
                parent: Some("Foo".to_string()),
                value: Some("42".to_string()),
                signature: Some("(out string s, int n = 5)".to_string()),
                parameters: vec![Parameter {
                    modifiers: vec!["out".to_string()],
                    type_ref: TypeRef::Class("string".to_string()),
                    name: "s".to_string(),
                    name_span: span.clone(),
                    type_span: span.clone(),
                    default_value: None,
                    span: span.clone(),
                }],
            }],
            symbol_profiles: vec![PROFILE_SERVER, PROFILE_BOTH],
            class_parent_ops: vec![
                ClassParentOp::Class {
                    name: "Foo".to_string(),
                    extends: Some("Base".to_string()),
                    is_modded: true,
                },
                ClassParentOp::Alias {
                    name: "Alias".to_string(),
                    target: "Foo".to_string(),
                },
            ],
            class_parent_profiles: vec![PROFILE_CLIENT, PROFILE_SERVER],
            class_decl_parents: vec![("Foo".to_string(), Some("Base".to_string()))],
            class_decl_parent_masks: vec![PROFILE_BOTH],
            class_template_params: vec![("Box".to_string(), vec!["T".to_string()])],
            class_template_profiles: vec![PROFILE_SERVER],
            type_aliases: vec![(
                "Strings".to_string(),
                TypeRef::Template("array".to_string(), vec![TypeRef::Primitive("string".to_string())]),
            )],
            type_alias_profiles: vec![PROFILE_CLIENT],
            local_types: HashMap::from([("x".to_string(), "Foo".to_string())]),
            symbol_name_spans: vec![("Foo".to_string(), span.start.offset, span.end.offset, span.clone())],
            local_defs: vec![crate::index::LocalDef {
                name: "local".to_string(),
                span: span.clone(),
                method_line: 3,
            }],
            usages: vec![IndexedUsage {
                name: "Bar".to_string(),
                uri: "file:///dep/Foo.c".to_string(),
                span: span.clone(),
                role: UsageRole::MemberMember,
                enclosing_class: Some("Foo".to_string()),
                enclosing_method_line: Some(7),
                object_name: Some("x".to_string()),
                profiles: PROFILE_CLIENT,
            }],
            usage_profiles: vec![PROFILE_CLIENT],
        }
    }

    #[test]
    fn snapshot_roundtrip() {
        let data = vec![sample_data()];
        let bytes = encode_snapshot("fp123", &data);
        let (fp, files) = decode_snapshot(&bytes).expect("decode");
        assert_eq!(fp, "fp123");
        assert_eq!(files.len(), 1);
        let f = &files[0];
        assert_eq!(f.uri, "file:///dep/Foo.c");
        assert_eq!(f.module.as_deref(), Some("/dep/config.cpp"));
        assert_eq!(f.symbols.len(), 2);
        assert_eq!(f.symbols[1].parameters.len(), 1);
        assert_eq!(f.symbols[1].parameters[0].name, "s");
        assert_eq!(f.symbols[1].signature.as_deref(), Some("(out string s, int n = 5)"));
        assert_eq!(f.class_parent_ops.len(), 2);
        assert_eq!(
            f.class_template_params,
            vec![("Box".to_string(), vec!["T".to_string()])]
        );
        assert_eq!(f.class_template_profiles, vec![PROFILE_SERVER]);
        assert_eq!(f.type_alias_profiles, vec![PROFILE_CLIENT]);
        assert_eq!(f.local_types.get("x").map(String::as_str), Some("Foo"));
        assert_eq!(f.usages.len(), 1);
        assert_eq!(f.usages[0].enclosing_method_line, Some(7));
        assert_eq!(f.symbol_profiles, vec![PROFILE_SERVER, PROFILE_BOTH]);
        assert_eq!(f.usage_profiles, vec![PROFILE_CLIENT]);
        assert_eq!(f.usages[0].profiles, PROFILE_CLIENT);
        assert_eq!(f.class_parent_profiles, vec![PROFILE_CLIENT, PROFILE_SERVER]);
        assert_eq!(f.class_decl_parent_masks, vec![PROFILE_BOTH]);
    }

    #[test]
    fn format_version_6_snapshot_is_rejected() {
        let mut bytes = encode_snapshot("fp", &[sample_data()]);
        bytes[8..12].copy_from_slice(&6u32.to_le_bytes());
        assert!(decode_snapshot(&bytes).is_none());
    }

    #[test]
    fn fingerprint_changes_with_flag_and_defines() {
        let ws = Workspace::default();
        let f1 = dependency_fingerprint(&[ws.clone()], &[], false);
        let f2 = dependency_fingerprint(&[ws.clone()], &[], true);
        assert_ne!(f1, f2);
        let mut ws2 = ws.clone();
        ws2.default_defines.insert("SERVER".to_string());
        let f3 = dependency_fingerprint(&[ws2], &[], false);
        assert_ne!(f1, f3);
    }

    #[test]
    fn corrupted_snapshot_is_rejected() {
        let mut bytes = encode_snapshot("fp", &[sample_data()]);
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        assert!(decode_snapshot(&bytes).is_none());
        // Wrong format version.
        let mut bytes = encode_snapshot("fp", &[sample_data()]);
        bytes[8..12].copy_from_slice(&999u32.to_le_bytes());
        assert!(decode_snapshot(&bytes).is_none());
        // Truncated.
        assert!(decode_snapshot(&bytes[..10]).is_none());
    }

    #[test]
    fn streaming_builder_writes_snapshot_in_same_format() {
        let path = std::env::temp_dir().join(format!(
            "enf-lsp-builder-{}-{}.bin",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let lookup = DepCacheLookup {
            path: path.clone(),
            fingerprint: "fp-stream".to_string(),
            fingerprint_ms: 0.0,
            hit: false,
            files: Vec::new(),
            load_ms: 0.0,
            bytes: 0,
        };
        let mut builder = DependencySnapshotBuilder::new(&lookup, 1);
        builder.add(&sample_data());
        assert!(builder.finish());
        let bytes = std::fs::read(&path).expect("snapshot written");
        let (fp, files) = decode_snapshot(&bytes).expect("decode");
        assert_eq!(fp, "fp-stream");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].uri, "file:///dep/Foo.c");
        assert_eq!(files[0].symbols.len(), 2);
        let _ = std::fs::remove_file(&path);

        // Count mismatch (e.g. read error) refuses to save.
        let missing = std::env::temp_dir().join(format!(
            "enf-lsp-builder-miss-{}-{}.bin",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let lookup2 = DepCacheLookup {
            path: missing.clone(),
            fingerprint: "fp".to_string(),
            fingerprint_ms: 0.0,
            hit: false,
            files: Vec::new(),
            load_ms: 0.0,
            bytes: 0,
        };
        let builder2 = DependencySnapshotBuilder::new(&lookup2, 2);
        assert!(!builder2.finish());
        assert!(!missing.exists());
    }
}
