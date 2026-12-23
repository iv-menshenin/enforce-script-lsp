/// Semantic analyzer for Enforce Script
/// Performs type checking, scope resolution, and builds symbol table
use crate::parser::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// C++ engine constants/enums that are available in vanilla scripts without a
/// script-side declaration. The analyzer flags these as "Undefined identifier"
/// otherwise, producing false positives. (Do NOT add `#ifdef`-gated enums here;
/// those are handled separately via `DEFAULT_DEFINES`.)
const KNOWN_ENGINE_CONSTANTS: &[&str] = &[
    "UAAction",
    "UAAimDown",
    "UAAimLeft",
    "UAAimRight",
    "UAAimUp",
    "UACarShiftGearDown",
    "UACarShiftGearUp",
    "UAChat",
    "UADefaultAction",
    "UADropitem",
    "UAGear",
    "UAGetOver",
    "UALeanLeft",
    "UALeanRight",
    "UALookAround",
    "UAMapToggle",
    "UAMoveBack",
    "UAMoveForward",
    "UAMoveLeft",
    "UAMoveRight",
    "UANextAction",
    "UANextActionCategory",
    "UAPersonView",
    "UAPrevAction",
    "UAPrevActionCategory",
    "UAReloadMagazine",
    "UASwitchPreset",
    "UATempRaiseWeapon",
    "UAThrowitem",
    "UAToggleWeapons",
    "UATurbo",
    "UAUIBack",
    "UAUICombine",
    "UAUICopyDebugMonitorPos",
    "UAUICredits",
    "UAUICtrlX",
    "UAUICtrlY",
    "UAUIDown",
    "UAUIGesturesOpen",
    "UAUILeft",
    "UAUIMenu",
    "UAUINextDown",
    "UAUINextUp",
    "UAUIQuickbarRadialOpen",
    "UAUIQuickbarToggle",
    "UAUIRight",
    "UAUIRotateInventory",
    "UAUISelect",
    "UAUITabLeft",
    "UAUITabRight",
    "UAUIThumbRight",
    "UAUIUp",
    "UAVoiceDistanceDown",
    "UAVoiceDistanceUp",
    "UAWalkRunForced",
    "UAWalkRunTemp",
    "UAZeroingDown",
    "UAZeroingUp",
    "UAZoomInOptics",
    "UAZoomInOpticsControllerHelper",
    "UAZoomOutOptics",
    "UAZoomOutOpticsControllerHelper",
    "DBB_CANCEL",
    "DBB_NO",
    "DBB_NONE",
    "DBB_OK",
    "DBB_YES",
    "DBT_OK",
    "DBT_YESNO",
    "DBT_YESNOCANCEL",
    "DMT_EXCLAMATION",
    "DMT_INFO",
    "DMT_QUESTION",
    "CCAdmin",
    "CCBattlEye",
    "CCDirect",
    "CCMegaphone",
    "CCPublicAddressSystem",
    "CCSystem",
    "CCTransmitter",
    "CT_ARRAY",
    "CT_CLASS",
    "DT_CUSTOM",
    "EUAINPUT_DEVICE_CONTROLLER",
    "EUAINPUT_DEVICE_KEYBOARD",
    "EUAINPUT_DEVICE_KEYBOARDMOUSE",
    "EUAINPUT_DEVICE_MOUSE",
    "FLT_MAX",
    "FLT_MIN",
    "MB_PRESSED_MASK",
    "OPTIONS_FIELD_OF_VIEW_MAX",
    "OPTIONS_FIELD_OF_VIEW_MIN",
    "ChatMaxSystemLength",
    "ChatMaxUserLength",
    "HIDE_INV_FROM_SCRIPT",
    "LOCK_FROM_SCRIPT",
    "FrameWidgetTypeID",
    "WindowsResizeEventTypeID",
    "LinebreakOverrideMode",
    "VoiceEffectObstruction",
];

#[derive(Debug, Clone, PartialEq)]
pub enum SymbolKind {
    Class,
    Enum,
    Function,
    Method,
    Field,
    Variable,
    Parameter,
    EnumVariant,
}

/// Symbol representation with metadata for LSP features
#[derive(Debug, Clone)]
#[allow(dead_code)] // All fields are part of the symbol table API for LSP
pub struct Symbol {
    pub name: String,
    pub kind: SymbolKind,
    pub type_ref: Option<TypeRef>,
    pub span: Span,
    pub scope: usize,
    pub modifiers: Vec<String>,
    pub parent: Option<String>, // Parent class/enum name
    /// Literal value of a constant/field initializer (e.g. `= 50.0`), shown in
    /// hover. `None` for complex or absent initializers.
    pub value: Option<String>,
    /// Formatted parameter list for methods/functions, e.g.
    /// `(out array<Man> players, int count = 0)`. Shown in hover.
    pub signature: Option<String>,
    /// Structured parameters of a method/function (empty for other symbols),
    /// used by signature/type checking.
    pub parameters: Vec<Parameter>,
}

#[derive(Debug, Clone)]
pub struct SymbolTable {
    symbols: HashMap<String, Vec<Symbol>>,
    scopes: Vec<HashMap<String, Symbol>>,
    current_scope: usize,
    current_class: Option<String>,
}

impl SymbolTable {
    pub fn new() -> Self {
        SymbolTable {
            symbols: HashMap::new(),
            scopes: vec![HashMap::new()], // Global scope
            current_scope: 0,
            current_class: None,
        }
    }

    pub fn enter_scope(&mut self) {
        self.current_scope += 1;
        if self.current_scope >= self.scopes.len() {
            self.scopes.push(HashMap::new());
        }
    }

    pub fn exit_scope(&mut self) {
        if self.current_scope > 0 {
            self.scopes[self.current_scope].clear();
            self.current_scope -= 1;
        }
    }

    pub fn define(&mut self, symbol: Symbol) -> Result<(), String> {
        let name = symbol.name.clone();

        // Check for duplicate in current scope. Method overloading (same name,
        // different parameters — or static vs instance) is legal in Enforce, so
        // same-named methods are not duplicates.
        if let Some(existing) = self.scopes[self.current_scope].get(&name) {
            let both_methods = matches!(symbol.kind, SymbolKind::Method)
                && matches!(existing.kind, SymbolKind::Method);
            if !both_methods {
                // `extract_line_from_error` uses the LAST "at line N" in the
                // message as the diagnostic location, so put the current
                // (duplicate) declaration line last.
                return Err(format!(
                    "Symbol '{}' already defined in current scope (previous declaration at line {}), duplicate at line {}",
                    name, existing.span.start.line, symbol.span.start.line
                ));
            }
        }

        // Add to current scope
        self.scopes[self.current_scope].insert(name.clone(), symbol.clone());

        // Add to global symbols list for cross-scope lookup
        self.symbols.entry(name).or_default().push(symbol);

        Ok(())
    }

    pub fn lookup(&self, name: &str) -> Option<&Symbol> {
        // Search from current scope up to global
        for scope_idx in (0..=self.current_scope).rev() {
            if let Some(symbol) = self.scopes[scope_idx].get(name) {
                return Some(symbol);
            }
        }
        None
    }

    /// Replace the declared type of a symbol (identified by its declaration
    /// span) in both the scope maps and the flat symbol list.
    pub fn set_symbol_type(&mut self, span: &Span, ty: &TypeRef) {
        for scope in &mut self.scopes {
            for symbol in scope.values_mut() {
                if symbol.span == *span {
                    symbol.type_ref = Some(ty.clone());
                }
            }
        }
        for symbols in self.symbols.values_mut() {
            for symbol in symbols.iter_mut() {
                if symbol.span == *span {
                    symbol.type_ref = Some(ty.clone());
                }
            }
        }
    }

    /// Lookup a member (field or method) within a specific class - used by LSP for member completion
    #[allow(dead_code)] // Used in tests and will be used by LSP features
    pub fn lookup_in_class(&self, class_name: &str, member_name: &str) -> Option<&Symbol> {
        if let Some(symbols) = self.symbols.get(member_name) {
            for symbol in symbols {
                if symbol.parent.as_ref() == Some(&class_name.to_string()) {
                    return Some(symbol);
                }
            }
        }
        None
    }

    pub fn get_all_symbols(&self) -> Vec<&Symbol> {
        let mut result = Vec::new();
        for symbols in self.symbols.values() {
            result.extend(symbols.iter());
        }
        result
    }

    /// Get all symbols of a specific kind - used by LSP for workspace symbols and completion
    #[allow(dead_code)] // Used in tests and will be used by LSP features
    pub fn get_symbols_by_kind(&self, kind: SymbolKind) -> Vec<&Symbol> {
        self.get_all_symbols()
            .into_iter()
            .filter(|s| s.kind == kind)
            .collect()
    }

    /// Get a class symbol by name - used by LSP for type lookup and completion
    #[allow(dead_code)] // Will be used by LSP features
    pub fn get_class(&self, name: &str) -> Option<&Symbol> {
        if let Some(symbols) = self.symbols.get(name) {
            symbols.iter().find(|s| s.kind == SymbolKind::Class)
        } else {
            None
        }
    }
}

/// Kind of a resolved widget-related source reference (used for LSP navigation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetRefKind {
    /// `CreateWidgets("path")` — value is a layout path.
    LayoutPath,
    /// `FindAnyWidget("Name")` — value is a widget name; `layout` is the bound
    /// canonical layout key (when resolvable).
    WidgetName,
}

/// A source reference recorded during semantic analysis for layout navigation.
#[derive(Debug, Clone)]
pub struct WidgetReference {
    pub kind: WidgetRefKind,
    pub value: String,
    pub layout: Option<String>,
    /// Span of the string literal argument (1-based parser coordinates).
    pub span: Span,
}

/// Severity for unknown type references (`TypeRef` names not found in the
/// current document, symbol index, template parameters or built-in types).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnknownTypeSeverity {
    Off,
    #[default]
    Warning,
    Error,
}

impl UnknownTypeSeverity {
    pub fn from_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "false" | "disabled" => Self::Off,
            "error" | "err" => Self::Error,
            _ => Self::Warning,
        }
    }
}

pub struct SemanticAnalyzer {
    symbol_table: SymbolTable,
    errors: Vec<String>,
    warnings: Vec<String>,
    class_hierarchy: HashMap<String, Option<String>>, // class -> parent class
    global_env: Arc<GlobalEnvironment>,
    current_return_type: Option<TypeRef>,
    /// Lenient member scoping: treat a bare name as defined if it's a member of
    /// *any* class (default false — strict namespace model).
    lenient_member_scope: bool,
    /// Suppress "Undefined identifier" warnings (used while the cross-file
    /// index is still building — cross-file symbols would read as undefined).
    suppress_undefined: bool,
    /// Generic class template parameter names (`class Foo<Class T>` → `T`).
    template_params: HashMap<String, Vec<String>>,
    /// Emit unknown-type diagnostics (disabled by the LSP when no dependency
    /// roots are configured, where engine types are absent from the index).
    check_unknown_types: bool,
    unknown_type_severity: UnknownTypeSeverity,
    /// Deduplicate per-(line, type name) unknown-type reports.
    reported_unknown_types: HashSet<(usize, String)>,
    /// Cross-file layout index for `CreateWidgets`/`FindAnyWidget` checks.
    layout_index: Option<Arc<crate::layout::LayoutIndex>>,
    /// Local variable/parameter → canonical layout key (assigned from
    /// `CreateWidgets`/`FindAnyWidget`), valid for the current method body.
    layout_locals: HashMap<String, String>,
    /// Class field (class, field) → canonical layout key.
    layout_fields: HashMap<(String, String), String>,
    /// Methods/functions whose body returns a single string literal (`GetLayoutFile`).
    string_callable_returns: HashMap<String, String>,
    /// Local typedef aliases declared in this document.
    type_aliases: HashMap<String, TypeRef>,
    /// Resolved `CreateWidgets`/`FindAnyWidget` literal references.
    widget_refs: Vec<WidgetReference>,
    /// True while analyzing a `modded class X` without explicit `extends`:
    /// `super` refers to the origin `X` itself, not to `X`'s parent. Stored
    /// outside `symbol_table.lookup(current)` because a constructor named like
    /// the class shadows the global class symbol in the class scope.
    current_class_super_target_is_self: bool,
}

/// Cross-file symbol environment: globals, class hierarchy and members, used to
/// resolve identifiers that live outside the current file (inherited fields,
/// global enums/classes/functions/constants).
#[derive(Debug, Default, Clone)]
pub struct GlobalEnvironment {
    /// Names of global symbols (classes, enums, typedefs, functions, globals).
    pub globals: HashSet<String>,
    /// Names of known class/enum/typedef types.
    pub types: HashSet<String>,
    /// class name → parent class name (from `class X : Parent`).
    pub class_parents: HashMap<String, Option<String>>,
    /// class name → generic template parameter names (e.g. `["T"]`).
    pub class_template_params: HashMap<String, Vec<String>>,
    /// typedef alias name → underlying type.
    pub type_aliases: HashMap<String, TypeRef>,
    /// class name → set of member names (fields, methods, enum variants).
    pub class_members: HashMap<String, HashSet<String>>,
    /// class name → member name → declared type (fields and method returns).
    pub class_member_types: HashMap<String, HashMap<String, TypeRef>>,
    /// class name → method name → parameters.
    pub class_member_params: HashMap<String, HashMap<String, Vec<Parameter>>>,
    /// Global/module-level function name → return type.
    pub global_function_types: HashMap<String, TypeRef>,
    /// Global/module-level function name → parameters.
    pub global_function_params: HashMap<String, Vec<Parameter>>,
    /// Global function names with conflicting/overloaded definitions in the index.
    pub ambiguous_functions: HashSet<String>,
    /// (class, member) pairs with multiple method overloads in the index.
    pub ambiguous_members: HashSet<(String, String)>,
    /// Every member name across all classes (union of `class_members` values).
    /// Used as a lenient "is this name defined anywhere" fallback, so a broken
    /// inheritance chain (a parent file that fails to parse) doesn't flood
    /// "undefined identifier" noise.
    pub all_members: HashSet<String>,
    /// Dependency-root base layer (None for flat environments, including
    /// synthetic unit-test environments). The fields above hold the overlay
    /// (visible project declarations) when a base is present.
    pub(crate) base: Option<Arc<GlobalEnvironment>>,
    /// Classes whose dependency-root entries are shadowed by an overlay plain
    /// class declaration (its members, parent and metadata are ignored).
    pub(crate) masked_classes: HashSet<String>,
    /// Member names that only exist in masked base classes and therefore must
    /// not count as known members via the base layer.
    pub(crate) excluded_all_members: HashSet<String>,
}

impl GlobalEnvironment {
    /// Effective parent of `class` in this environment (overlay first, then
    /// the dependency base unless the class is masked by an overlay plain
    /// declaration).
    pub fn class_parent(&self, class: &str) -> Option<String> {
        if let Some(parent) = self.class_parents.get(class) {
            return parent.clone();
        }
        if self.masked_classes.contains(class) {
            return None;
        }
        self.base
            .as_ref()
            .and_then(|base| base.class_parents.get(class).cloned().flatten())
    }

    /// Whether `class` has an effective parent entry (even if `None`).
    pub fn has_class_parent_entry(&self, class: &str) -> bool {
        if self.class_parents.contains_key(class) {
            return true;
        }
        !self.masked_classes.contains(class)
            && self
                .base
                .as_ref()
                .is_some_and(|base| base.class_parents.contains_key(class))
    }

    /// Whether `name` is a global symbol (class, enum, typedef, function,
    /// variable) in the overlay or the dependency base.
    pub fn contains_global(&self, name: &str) -> bool {
        self.globals.contains(name)
            || self
                .base
                .as_ref()
                .is_some_and(|base| base.globals.contains(name))
    }

    /// Whether `name` is a known class/enum/typedef type name.
    pub fn contains_type(&self, name: &str) -> bool {
        self.types.contains(name)
            || self
                .base
                .as_ref()
                .is_some_and(|base| base.types.contains(name))
    }

    /// Whether `name` is known as a type via any of the environment maps
    /// (types, class parent entries or member classes).
    pub fn is_known_env_type(&self, name: &str) -> bool {
        if self.types.contains(name)
            || self.class_parents.contains_key(name)
            || self.class_members.contains_key(name)
        {
            return true;
        }
        if self.masked_classes.contains(name) {
            return false;
        }
        self.base.as_ref().is_some_and(|base| {
            base.types.contains(name)
                || base.class_parents.contains_key(name)
                || base.class_members.contains_key(name)
        })
    }

    /// Whether `name` is declared as a member of `class` itself (no ancestor
    /// walk).
    pub fn class_has_member(&self, class: &str, name: &str) -> bool {
        if self
            .class_members
            .get(class)
            .is_some_and(|members| members.contains(name))
        {
            return true;
        }
        !self.masked_classes.contains(class)
            && self.base.as_ref().is_some_and(|base| {
                base.class_members
                    .get(class)
                    .is_some_and(|members| members.contains(name))
            })
    }

    /// Whether `name` is a member of `class` or any of its ancestors.
    pub fn has_member(&self, class: &str, name: &str) -> bool {
        let mut current = Some(class.to_string());
        let mut guard = 0;
        while let Some(c) = current {
            if self.class_has_member(&c, name) {
                return true;
            }
            current = self.class_parent(&c);
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        false
    }

    /// Whether `name` is a member of any class (lenient fallback).
    pub fn has_any_member(&self, name: &str) -> bool {
        if self.all_members.contains(name) {
            return true;
        }
        !self.excluded_all_members.contains(name)
            && self
                .base
                .as_ref()
                .is_some_and(|base| base.all_members.contains(name))
    }

    /// Declared type of member `name` on `class` (overlay overrides base;
    /// masked classes ignore the base).
    pub fn member_type(&self, class: &str, name: &str) -> Option<&TypeRef> {
        if let Some(ty) = self
            .class_member_types
            .get(class)
            .and_then(|members| members.get(name))
        {
            return Some(ty);
        }
        if self.masked_classes.contains(class) {
            return None;
        }
        self.base
            .as_ref()
            .and_then(|base| base.class_member_types.get(class).and_then(|m| m.get(name)))
    }

    /// Parameters of member `name` on `class`, or `None` when the member is
    /// overloaded/ambiguous across the visible declarations.
    pub fn member_params(&self, class: &str, name: &str) -> Option<&[Parameter]> {
        if self.member_is_ambiguous(class, name) {
            return None;
        }
        if let Some(params) = self
            .class_member_params
            .get(class)
            .and_then(|members| members.get(name))
        {
            return Some(params.as_slice());
        }
        if self.masked_classes.contains(class) {
            return None;
        }
        self.base.as_ref().and_then(|base| {
            base.class_member_params
                .get(class)
                .and_then(|members| members.get(name))
                .map(Vec::as_slice)
        })
    }

    /// Whether `(class, member)` has multiple visible method declarations
    /// (within the overlay, within the base, or one in each layer).
    pub fn member_is_ambiguous(&self, class: &str, name: &str) -> bool {
        let pair = (class.to_string(), name.to_string());
        if self.ambiguous_members.contains(&pair) {
            return true;
        }
        if self.masked_classes.contains(class) {
            return false;
        }
        let Some(base) = &self.base else {
            return false;
        };
        if base.ambiguous_members.contains(&pair) {
            return true;
        }
        self.class_member_params
            .get(class)
            .and_then(|members| members.get(name))
            .is_some()
            && base
                .class_member_params
                .get(class)
                .and_then(|members| members.get(name))
                .is_some()
    }

    /// Generic template parameter names of class `name`.
    pub fn template_params_of(&self, name: &str) -> Option<&Vec<String>> {
        self.class_template_params.get(name).or_else(|| {
            self.base
                .as_ref()
                .and_then(|base| base.class_template_params.get(name))
        })
    }

    /// Underlying type of typedef alias `name`.
    pub fn type_alias_of(&self, name: &str) -> Option<&TypeRef> {
        self.type_aliases.get(name).or_else(|| {
            self.base
                .as_ref()
                .and_then(|base| base.type_aliases.get(name))
        })
    }

    fn has_own_global_function(&self, name: &str) -> bool {
        self.global_function_params.contains_key(name)
            || self.global_function_types.contains_key(name)
    }

    /// Whether a global function `name` has conflicting definitions within a
    /// layer or across overlay and base.
    pub fn is_ambiguous_global_function(&self, name: &str) -> bool {
        if self.ambiguous_functions.contains(name) {
            return true;
        }
        let Some(base) = &self.base else {
            return false;
        };
        if base.ambiguous_functions.contains(name) {
            return true;
        }
        self.has_own_global_function(name)
            && (base.global_function_params.contains_key(name)
                || base.global_function_types.contains_key(name))
    }

    /// Parameters of global function `name` (`None` when ambiguous).
    pub fn global_params(&self, name: &str) -> Option<&[Parameter]> {
        if self.is_ambiguous_global_function(name) {
            return None;
        }
        if let Some(params) = self.global_function_params.get(name) {
            return Some(params.as_slice());
        }
        self.base
            .as_ref()
            .and_then(|base| base.global_function_params.get(name).map(Vec::as_slice))
    }

    /// Return type of global function `name` (`None` when ambiguous).
    pub fn global_return_type(&self, name: &str) -> Option<&TypeRef> {
        if self.is_ambiguous_global_function(name) {
            return None;
        }
        if let Some(ty) = self.global_function_types.get(name) {
            return Some(ty);
        }
        if self.has_own_global_function(name) {
            return None;
        }
        self.base
            .as_ref()
            .and_then(|base| base.global_function_types.get(name))
    }

    /// Collect known type candidate names from both layers for "did you mean"
    /// suggestions and derived-member hints.
    pub fn collect_type_candidates(&self, out: &mut BTreeSet<String>) {
        out.extend(self.types.iter().cloned());
        out.extend(self.class_parents.keys().cloned());
        out.extend(self.class_members.keys().cloned());
        if let Some(base) = &self.base {
            out.extend(base.types.iter().cloned());
            out.extend(
                base.class_parents
                    .keys()
                    .filter(|name| !self.masked_classes.contains(*name))
                    .cloned(),
            );
            out.extend(
                base.class_members
                    .keys()
                    .filter(|name| !self.masked_classes.contains(*name))
                    .cloned(),
            );
        }
    }
}

#[derive(Debug, Clone)]
struct CallableInfo {
    return_type: Option<TypeRef>,
    parameters: Vec<Parameter>,
}

enum ContextOutcome {
    Ok,
    Error(String),
    Generic,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BinaryOperandErrorKind {
    PercentFloatOperand,
    PercentNonIntBool,
    BitwiseNonIntBool,
    Comparison,
    Operands,
}

struct BinaryOperandInfo {
    left: Option<String>,
    right: Option<String>,
    error: Option<BinaryOperandErrorKind>,
}

fn percent_float_operand_msg(line: usize) -> String {
    format!(
        "Unknown operator '%': '%' does not support float operands; use Math.ModFloat(x, y) at line {}",
        line
    )
}

fn percent_float_context_msg(line: usize) -> String {
    format!(
        "Unknown operator '%': engine compiler rejects '%' in float context. Use Math.ModFloat(x, y) at line {}",
        line
    )
}

fn percent_non_int_bool_msg(line: usize) -> String {
    format!(
        "Unknown operator '%': '%' is only supported for int/bool operands at line {}",
        line
    )
}

fn bitwise_operand_msg(operator: &str, line: usize) -> String {
    format!(
        "Unknown operator '{}': only int/bool operands are supported at line {}",
        operator, line
    )
}

fn bitwise_float_context_msg(operator: &str, line: usize) -> String {
    format!(
        "Unknown operator '{}': engine compiler rejects '{}' in float context at line {}",
        operator, operator, line
    )
}

fn incompatible_comparison_msg(
    operator: &str,
    lhs: &str,
    rhs: &str,
    line: usize,
) -> String {
    format!(
        "Incompatible comparison: '{}' is not supported between '{}' and '{}' at line {}",
        operator, lhs, rhs, line
    )
}

fn incompatible_operands_msg(operator: &str, lhs: &str, rhs: &str, line: usize) -> String {
    format!(
        "Incompatible operands for '{}': '{}' and '{}' at line {}",
        operator, lhs, rhs, line
    )
}

fn condition_non_numeric_msg(line: usize) -> String {
    format!("Can't condition to non numeric type at line {}", line)
}

fn vector_component_context_msg(line: usize) -> String {
    format!(
        "Incompatible parameter: vector component can only be used in a 'float' context at line {}",
        line
    )
}

fn compound_ice_msg(operator: &str, lhs: &str, line: usize) -> String {
    format!(
        "Engine Internal compiler error on '{}': '{}' LHS is not supported (enf_scriptcompiler.cpp:11363) at line {}",
        operator, lhs, line
    )
}

fn compound_incompatible_msg(
    operator: &str,
    lhs: &str,
    rhs: &str,
    line: usize,
) -> String {
    format!(
        "Incompatible type in compound assignment '{}': '{}' {} '{}' at line {}",
        operator, lhs, operator, rhs, line
    )
}

fn binary_operand_error_message(
    operator: &str,
    line: usize,
    info: &BinaryOperandInfo,
) -> Option<String> {
    let kind = info.error?;
    let lhs = info.left.as_deref().unwrap_or("?");
    let rhs = info.right.as_deref().unwrap_or("?");
    Some(match kind {
        BinaryOperandErrorKind::PercentFloatOperand => percent_float_operand_msg(line),
        BinaryOperandErrorKind::PercentNonIntBool => percent_non_int_bool_msg(line),
        BinaryOperandErrorKind::BitwiseNonIntBool => bitwise_operand_msg(operator, line),
        BinaryOperandErrorKind::Comparison => {
            incompatible_comparison_msg(operator, lhs, rhs, line)
        }
        BinaryOperandErrorKind::Operands => {
            incompatible_operands_msg(operator, lhs, rhs, line)
        }
    })
}

fn boolean_context_outcome(expected_base: &str, line: usize) -> ContextOutcome {
    match expected_base {
        "int" | "float" | "bool" => ContextOutcome::Ok,
        "vector" | "string" => {
            ContextOutcome::Error(condition_non_numeric_msg(line))
        }
        _ => ContextOutcome::Generic,
    }
}

fn is_numeric_type(name: Option<&str>) -> bool {
    matches!(name, Some("int") | Some("float") | Some("bool"))
}

fn is_int_bool_type(name: &str) -> bool {
    matches!(name, "int" | "bool")
}

fn is_operator_primitive_type(name: &str) -> bool {
    matches!(name, "int" | "float" | "bool" | "vector" | "string")
}

fn is_primitive_type_name(name: &str) -> bool {
    is_operator_primitive_type(name) || name == "void"
}

fn is_compound_assignment_operator(operator: &str) -> bool {
    matches!(
        operator,
        "+=" | "-=" | "*=" | "/=" | "&=" | "|=" | "^=" | "<<=" | ">>="
    )
}

fn is_bitwise_compound_assignment_operator(operator: &str) -> bool {
    matches!(operator, "&=" | "|=" | "^=" | "<<=" | ">>=")
}

/// Constant integer index value, including a negative literal parsed as unary
/// minus (`-1` → `Unary("-", IntLiteral(1))`).
fn constant_int_value(expr: &Expression) -> Option<i64> {
    match expr {
        Expression::IntLiteral(value, _) => Some(*value),
        Expression::Unary {
            operator, operand, ..
        } if operator == "-" => match operand.as_ref() {
            Expression::IntLiteral(value, _) => Some(-*value),
            _ => None,
        },
        _ => None,
    }
}

/// Recursively substitute template parameters in a `TypeRef` using `map`
/// (parameter name → concrete `TypeRef`).
pub(crate) fn substitute_type_params(ty: TypeRef, map: &HashMap<String, TypeRef>) -> TypeRef {
    match ty {
        TypeRef::Class(name) => match map.get(&name) {
            Some(replacement) => replacement.clone(),
            None => TypeRef::Class(name),
        },
        TypeRef::Primitive(name) => match map.get(&name) {
            Some(replacement) => replacement.clone(),
            None => TypeRef::Primitive(name),
        },
        TypeRef::Template(name, args) => TypeRef::Template(
            name,
            args.into_iter()
                .map(|arg| substitute_type_params(arg, map))
                .collect(),
        ),
        TypeRef::Array(inner, size) => TypeRef::Array(
            Box::new(substitute_type_params(*inner, map)),
            size,
        ),
        TypeRef::Auto => TypeRef::Auto,
    }
}

/// Members that the engine injects at runtime without any script declaration.
/// `InventorySlots` is pre-populated with the first 32 CfgSlots entries
/// uppercased (e.g. `GLOVES`, `HEADGEAR`), so those constants are absent from
/// vanilla `inventoryslots.c` yet valid in scripts.
/// Whether an expression can be passed to an `out`/`inout` parameter:
/// identifiers, member accesses and index expressions are assignable lvalues;
/// literals, calls, casts, unary/binary expressions are not.
fn is_assignable_lvalue(expr: &Expression) -> bool {
    matches!(
        expr,
        Expression::Identifier(_, _)
            | Expression::MemberAccess { .. }
            | Expression::Index { .. }
            // Enforce accepts `this` as an `out` object target (e.g.
            // `JsonFileLoader<T>.LoadFile(file, this, error)`) and `null` as an
            // ignored `out` argument (`GetObjectsAtPosition3D(..., null)`).
            | Expression::This(_)
            | Expression::NullLiteral(_)
    )
}

/// Standard Levenshtein distance (for "did you mean" type suggestions).
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1)
                .min(cur[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn is_engine_dynamic_member(class: &str, member: &str) -> bool {
    match class {
        "InventorySlots" => {
            !member.is_empty()
                && member
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        }
        _ => false,
    }
}

impl SemanticAnalyzer {
    pub fn new() -> Self {
        SemanticAnalyzer {
            symbol_table: SymbolTable::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
            class_hierarchy: HashMap::new(),
            global_env: Arc::new(GlobalEnvironment::default()),
            current_return_type: None,
            lenient_member_scope: false,
            suppress_undefined: false,
            template_params: HashMap::new(),
            check_unknown_types: true,
            unknown_type_severity: UnknownTypeSeverity::Warning,
            reported_unknown_types: HashSet::new(),
            layout_index: None,
            layout_locals: HashMap::new(),
            layout_fields: HashMap::new(),
            string_callable_returns: HashMap::new(),
            type_aliases: HashMap::new(),
            widget_refs: Vec::new(),
            current_class_super_target_is_self: false,
        }
    }

    #[allow(dead_code)] // test/convenience wrapper; the LSP uses the shared Arc setter
    pub fn set_global_environment(&mut self, env: GlobalEnvironment) {
        self.global_env = Arc::new(env);
    }

    /// Share an immutable, cached `GlobalEnvironment` instead of cloning it.
    pub fn set_global_environment_shared(&mut self, env: Arc<GlobalEnvironment>) {
        self.global_env = env;
    }

    pub fn set_lenient_member_scope(&mut self, lenient: bool) {
        self.lenient_member_scope = lenient;
    }

    pub fn set_suppress_undefined(&mut self, suppress: bool) {
        self.suppress_undefined = suppress;
    }

    pub fn set_unknown_type_severity(&mut self, severity: UnknownTypeSeverity) {
        self.unknown_type_severity = severity;
    }

    pub fn set_check_unknown_types(&mut self, check: bool) {
        self.check_unknown_types = check;
    }

    pub fn set_layout_index(&mut self, index: Arc<crate::layout::LayoutIndex>) {
        self.layout_index = Some(index);
    }

    pub fn analyze(&mut self, program: &Program) -> Result<(), Vec<String>> {
        // First pass: collect all class, enum, and typedef declarations
        for declaration in &program.declarations {
            match declaration {
                Declaration::Class(class) => {
                    self.register_class(class)?;
                }
                Declaration::Enum(enum_decl) => {
                    self.register_enum(enum_decl)?;
                }
                Declaration::Typedef(typedef) => {
                    self.register_typedef(typedef)?;
                }
                Declaration::Variable(field) => {
                    self.register_global_variable(field)?;
                }
                Declaration::Function(function) => {
                    // Register module-level functions up front so forward
                    // references resolve (e.g. `Class.Func()` before `Func`'s
                    // declaration). The body is analyzed in the second pass.
                    self.register_method(function, None)?;
                }
            }
        }

        self.collect_string_callable_returns(program);

        // Second pass: validate type references, then analyze method bodies and
        // expressions. All declarations are already registered above, so
        // forward references resolve.
        for declaration in &program.declarations {
            match declaration {
                Declaration::Enum(enum_decl) => {
                    if let Some(base) = &enum_decl.extends {
                        self.check_type_name(base, enum_decl.span.start.line);
                    }
                }
                Declaration::Typedef(typedef) => {
                    self.check_type_ref(&typedef.type_ref, typedef.span.start.line);
                }
                Declaration::Variable(field) => {
                    self.check_type_ref(&field.type_ref, field.span.start.line);
                }
                _ => {}
            }
        }
        for declaration in &program.declarations {
            match declaration {
                Declaration::Class(class) => {
                    self.analyze_class(class)?;
                }
                Declaration::Function(function) => {
                    // Already registered in the first pass; validate types and
                    // analyze the body now.
                    self.check_callable_types(function);
                    self.analyze_method_body(function, None)?;
                }
                _ => {}
            }
        }

        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(self.errors.clone())
        }
    }

    pub fn get_symbol_table(&self) -> &SymbolTable {
        &self.symbol_table
    }

    /// Get all semantic errors - used by LSP for diagnostics
    #[allow(dead_code)] // Used in tests and will be used by LSP features
    pub fn get_errors(&self) -> &[String] {
        &self.errors
    }

    pub fn get_warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn get_widget_refs(&self) -> &[WidgetReference] {
        &self.widget_refs
    }

    fn register_class(&mut self, class: &Class) -> Result<(), Vec<String>> {
        let symbol = Symbol {
            name: class.name.clone(),
            kind: SymbolKind::Class,
            type_ref: Some(TypeRef::Class(class.name.clone())),
            span: class.span.clone(),
            scope: 0, // Classes are always in global scope
            modifiers: class.modifiers.clone(),
            parent: None,
            value: None,
            signature: None,
            parameters: Vec::new(),
        };

        if let Err(e) = self.symbol_table.define(symbol) {
            self.errors.push(e);
        }

        if !class.template_params.is_empty() {
            self.template_params
                .insert(class.name.clone(), class.template_params.clone());
        }

        // Register class hierarchy. A `modded class X` without `extends` adds
        // members to the origin `class X`; it must not erase the origin's parent.
        let is_modded = class.modifiers.iter().any(|m| m == "modded");
        if let Some(base) = &class.extends {
            self.class_hierarchy
                .insert(class.name.clone(), Some(base.clone()));
        } else if !is_modded {
            self.class_hierarchy.insert(class.name.clone(), None);
        }

        Ok(())
    }

    fn register_enum(&mut self, enum_decl: &Enum) -> Result<(), Vec<String>> {
        let symbol = Symbol {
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
        };

        if let Err(e) = self.symbol_table.define(symbol) {
            self.errors.push(e);
        }

        if let Some(base) = &enum_decl.extends {
            self.class_hierarchy
                .insert(enum_decl.name.clone(), Some(base.clone()));
        } else {
            self.class_hierarchy.insert(enum_decl.name.clone(), None);
        }

        // Register enum variants
        for variant in &enum_decl.variants {
            let variant_symbol = Symbol {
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
            };

            if let Err(e) = self.symbol_table.define(variant_symbol) {
                self.errors.push(e);
            }
        }

        Ok(())
    }

    fn register_typedef(&mut self, typedef: &Typedef) -> Result<(), Vec<String>> {
        let symbol = Symbol {
            name: typedef.name.clone(),
            kind: SymbolKind::Class, // Typedef acts as an alias
            type_ref: Some(typedef.type_ref.clone()),
            span: typedef.span.clone(),
            scope: 0,
            modifiers: Vec::new(),
            parent: None,
            value: None,
            signature: None,
            parameters: Vec::new(),
        };

        if let Err(e) = self.symbol_table.define(symbol) {
            self.errors.push(e);
        }

        self.type_aliases
            .insert(typedef.name.clone(), typedef.type_ref.clone());
        let target = type_ref_base_name(&typedef.type_ref);
        if !matches!(
            target.as_str(),
            "int" | "float" | "bool" | "string" | "vector" | "void"
        ) {
            self.class_hierarchy
                .entry(typedef.name.clone())
                .or_insert(Some(target));
        }

        Ok(())
    }

    fn register_global_variable(&mut self, field: &Field) -> Result<(), Vec<String>> {
        let symbol = Symbol {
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
        };

        if let Err(e) = self.symbol_table.define(symbol) {
            self.errors.push(e);
        }

        Ok(())
    }

    fn analyze_class(&mut self, class: &Class) -> Result<(), Vec<String>> {
        let previous_class = self.symbol_table.current_class.clone();
        let previous_super_target_is_self = self.current_class_super_target_is_self;
        let is_modded = class.modifiers.iter().any(|m| m == "modded");
        self.symbol_table.current_class = Some(class.name.clone());
        self.current_class_super_target_is_self = is_modded && class.extends.is_none();
        // Class members live in their own scope, so same-named members across
        // different classes (e.g. `MIN` in `class int` and `class float`) don't collide.
        self.symbol_table.enter_scope();

        if let Some(base) = &class.extends {
            self.check_type_name(base, class.span.start.line);
        }

        // Register fields
        self.layout_fields.retain(|(class_name, _), _| class_name != &class.name);
        for field in &class.fields {
            self.check_type_ref(&field.type_ref, field.span.start.line);
            let mut declared_type = field.type_ref.clone();
            let mut actual_type = None;
            if let Some(init) = &field.initializer {
                self.analyze_expression(init)?;
                actual_type = self.expr_type_ref(init);
                if matches!(declared_type, TypeRef::Auto)
                    && let Some(actual) = &actual_type
                {
                    declared_type = actual.clone();
                }
            }
            let symbol = Symbol {
                name: field.name.clone(),
                kind: SymbolKind::Field,
                type_ref: Some(declared_type.clone()),
                span: field.span.clone(),
                scope: 0,
                modifiers: field.modifiers.clone(),
                parent: Some(class.name.clone()),
                value: field.initializer.as_ref().and_then(literal_value),
                signature: None,
                parameters: Vec::new(),
            };

            if let Err(e) = self.symbol_table.define(symbol) {
                self.errors.push(e);
            }

            // Analyze field initializer if present
            if let Some(init) = &field.initializer {
                if !self.suppress_undefined {
                    let run_generic = self.context_allows_generic(
                        init,
                        &field.type_ref,
                        init.span().start.line,
                    );
                    if run_generic
                        && !matches!(field.type_ref, TypeRef::Auto)
                        && let Some(actual) = &actual_type
                        && !self.types_compatible(&field.type_ref, actual)
                    {
                        self.errors.push(format!(
                            "Incompatible type: cannot initialize '{}' with '{}' at line {}",
                            type_ref_display(&field.type_ref),
                            type_ref_display(actual),
                            init.span().start.line
                        ));
                    }
                }
                let layout = self.expr_layout(init);
                self.set_layout_binding_for_name(&field.name, layout);
            }
        }

        // Register all methods first (so forward references within the class
        // resolve), then analyze their bodies.
        for method in &class.methods {
            self.check_callable_types(method);
            self.register_method(method, Some(class.name.clone()))?;
        }
        for method in &class.methods {
            self.analyze_method_body(method, Some(class.name.clone()))?;
        }

        self.symbol_table.exit_scope();
        self.symbol_table.current_class = previous_class;
        self.current_class_super_target_is_self = previous_super_target_is_self;
        Ok(())
    }

    fn register_method(
        &mut self,
        method: &Method,
        class_name: Option<String>,
    ) -> Result<(), Vec<String>> {
        // A method whose name equals its class name is a constructor — it must not
        // collide with the class symbol that lives in the same scope.
        let is_constructor = class_name.as_deref() == Some(method.name.as_str());

        let symbol = Symbol {
            name: method.name.clone(),
            kind: if class_name.is_some() {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            },
            type_ref: Some(method.return_type.clone()),
            span: method.span.clone(),
            scope: 0,
            modifiers: method.modifiers.clone(),
            parent: class_name.clone(),
            value: None,
            signature: Some(format_parameters(&method.parameters)),
            parameters: method.parameters.clone(),
        };

        if let Err(e) = self.symbol_table.define(symbol) {
            if !is_constructor {
                self.errors.push(e);
            }
        }

        Ok(())
    }

    fn analyze_method_body(
        &mut self,
        method: &Method,
        class_name: Option<String>,
    ) -> Result<(), Vec<String>> {
        // Enter method scope
        self.symbol_table.enter_scope();
        self.layout_locals.clear();
        let previous_return_type = self
            .current_return_type
            .replace(method.return_type.clone());

        // Register parameters
        for param in &method.parameters {
            let param_symbol = Symbol {
                name: param.name.clone(),
                kind: SymbolKind::Parameter,
                type_ref: Some(param.type_ref.clone()),
                span: param.span.clone(),
                scope: self.symbol_table.current_scope,
                modifiers: param.modifiers.clone(),
                parent: class_name.clone(),
                value: None,
                signature: None,
                parameters: Vec::new(),
            };

            if let Err(e) = self.symbol_table.define(param_symbol) {
                self.errors.push(e);
            }
        }

        // Analyze method body
        if let Some(body) = &method.body {
            self.analyze_statement(body)?;
        }

        // Exit method scope
        self.symbol_table.exit_scope();
        self.current_return_type = previous_return_type;

        Ok(())
    }

    fn analyze_statement(&mut self, statement: &Statement) -> Result<(), Vec<String>> {
        match statement {
            Statement::VariableDeclaration {
                modifiers,
                type_ref,
                declarators,
                span,
                ..
            } => {
                self.check_type_ref(type_ref, span.start.line);
                for (name, initializer) in declarators {
                    let mut actual_type = None;
                    if let Some(init) = initializer {
                        self.analyze_expression(init)?;
                        actual_type = self.expr_type_ref(init);
                    }
                    let declared_type = if matches!(type_ref, TypeRef::Auto) {
                        actual_type.clone().unwrap_or(TypeRef::Auto)
                    } else {
                        type_ref.clone()
                    };
                    let symbol = Symbol {
                        name: name.clone(),
                        kind: SymbolKind::Variable,
                        type_ref: Some(declared_type),
                        span: span.clone(),
                        scope: self.symbol_table.current_scope,
                        modifiers: modifiers.clone(),
                        parent: self.symbol_table.current_class.clone(),
                        value: initializer.as_ref().and_then(literal_value),
                        signature: None,
                        parameters: Vec::new(),
                    };

                    if let Err(e) = self.symbol_table.define(symbol) {
                        self.errors.push(e);
                    }

                    if let Some(init) = initializer {
                        if !self.suppress_undefined {
                            let run_generic = self.context_allows_generic(
                                init,
                                type_ref,
                                init.span().start.line,
                            );
                            if run_generic
                                && !matches!(type_ref, TypeRef::Auto)
                                && let Some(actual) = &actual_type
                                && !self.types_compatible(type_ref, actual)
                            {
                                self.errors.push(format!(
                                    "Incompatible type: cannot initialize '{}' with '{}' at line {}",
                                    type_ref_display(type_ref),
                                    type_ref_display(actual),
                                    init.span().start.line
                                ));
                            }
                        }
                        let layout = self.expr_layout(init);
                        self.set_layout_binding_for_name(name, layout);
                    }
                }
            }
            Statement::Expression { expression, .. } => {
                self.analyze_expression(expression)?;
            }
            // Enforce has no block scope: a variable declared inside any block
            // (or a for/foreach initializer) is method/function-scoped — visible
            // from its declaration line to the end of the method, regardless of
            // `{}` nesting. So blocks do NOT open a new scope.
            Statement::Block { statements, .. } => {
                for stmt in statements {
                    self.analyze_statement(stmt)?;
                }
            }
            Statement::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.analyze_expression(condition)?;
                self.analyze_statement(then_branch)?;
                if let Some(else_stmt) = else_branch {
                    self.analyze_statement(else_stmt)?;
                }
            }
            Statement::Switch {
                expression,
                pre_case_statements,
                cases,
                ..
            } => {
                self.analyze_expression(expression)?;
                for stmt in pre_case_statements {
                    self.analyze_statement(stmt)?;
                }
                for (case_expr, case_stmts) in cases {
                    if let Some(expr) = case_expr {
                        self.analyze_expression(expr)?;
                    }
                    for stmt in case_stmts {
                        self.analyze_statement(stmt)?;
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
                    self.analyze_statement(init)?;
                }
                if let Some(cond) = condition {
                    self.analyze_expression(cond)?;
                }
                if let Some(inc) = increment {
                    self.analyze_expression(inc)?;
                }
                self.analyze_statement(body)?;
            }
            Statement::Foreach {
                key_var,
                value_var,
                iterable,
                body,
                ..
            } => {
                if let Some((key_type, key_name, key_span)) = key_var {
                    self.check_type_ref(key_type, key_span.start.line);
                    let key_symbol = Symbol {
                        name: key_name.clone(),
                        kind: SymbolKind::Variable,
                        type_ref: Some(key_type.clone()),
                        span: key_span.clone(),
                        scope: self.symbol_table.current_scope,
                        modifiers: Vec::new(),
                        parent: self.symbol_table.current_class.clone(),
                        value: None,
                        signature: None,
                        parameters: Vec::new(),
                    };
                    if let Err(e) = self.symbol_table.define(key_symbol) {
                        self.errors.push(e);
                    }
                }

                let (value_type, value_name, value_span) = value_var;
                self.check_type_ref(value_type, value_span.start.line);
                let value_symbol = Symbol {
                    name: value_name.clone(),
                    kind: SymbolKind::Variable,
                    type_ref: Some(value_type.clone()),
                    span: value_span.clone(),
                    scope: self.symbol_table.current_scope,
                    modifiers: Vec::new(),
                    parent: self.symbol_table.current_class.clone(),
                    value: None,
                    signature: None,
                    parameters: Vec::new(),
                };
                if let Err(e) = self.symbol_table.define(value_symbol) {
                    self.errors.push(e);
                }

                self.analyze_expression(iterable)?;
                self.analyze_statement(body)?;
            }
            Statement::While {
                condition, body, ..
            } => {
                self.analyze_expression(condition)?;
                self.analyze_statement(body)?;
            }
            Statement::Return { value, .. } => {
                if let Some(expr) = value {
                    self.analyze_expression(expr)?;
                    if !self.suppress_undefined {
                        let expected = self.current_return_type.clone();
                        let run_generic = match &expected {
                            Some(expected) => self.context_allows_generic(
                                expr,
                                expected,
                                expr.span().start.line,
                            ),
                            None => true,
                        };
                        if run_generic
                            && let Some(expected) = &expected
                            && type_ref_base_name(expected) != "void"
                            && let Some(actual) = self.expr_type_ref(expr)
                            && !self.types_compatible(expected, &actual)
                        {
                            self.errors.push(format!(
                                "Incompatible return type: expected '{}', got '{}' at line {}",
                                type_ref_display(expected),
                                type_ref_display(&actual),
                                expr.span().start.line
                            ));
                        }
                    }
                }
            }
            Statement::Delete { expression, .. } => {
                self.analyze_expression(expression)?;
            }
            Statement::Break(_) | Statement::Continue(_) => {}
        }

        Ok(())
    }

    fn analyze_expression(&mut self, expression: &Expression) -> Result<(), Vec<String>> {
        match expression {
            Expression::Identifier(name, span) => {
                // Check if identifier is defined
                if self.symbol_table.lookup(name).is_none() {
                    // Resolve cross-file: a known global, or a member inherited
                    // from an ancestor. A bare name that is a member of an
                    // *unrelated* class is undefined (strict namespace model),
                    // unless `lenient_member_scope` opts back into the
                    // "member of any class" fallback.
                    let known_global = self.global_env.contains_global(name);
                    let inherited = self
                        .symbol_table
                        .current_class
                        .as_deref()
                        .is_some_and(|c| self.global_env.has_member(c, name));
                    let lenient_known = self.lenient_member_scope
                        && self.global_env.has_any_member(name);
                    let engine_known = KNOWN_ENGINE_CONSTANTS.contains(&name.as_str());
                    if !self.suppress_undefined
                        && !name.contains('.')
                        && !known_global
                        && !inherited
                        && !lenient_known
                        && !engine_known
                    {
                        self.warnings.push(format!(
                            "Undefined identifier '{}' at line {}",
                            name, span.start.line
                        ));
                    }
                }
            }
            Expression::Binary {
                left,
                operator,
                right,
                span,
            } => {
                self.analyze_expression(left)?;
                self.analyze_expression(right)?;
                if !self.suppress_undefined
                    && let Some(message) = self.binary_operator_operand_error(expression)
                {
                    self.errors.push(message);
                }
                if !self.suppress_undefined && is_compound_assignment_operator(operator) {
                    let is_vector_accessor = matches!(
                        left.as_ref(),
                        Expression::Index { object, .. }
                            if self.is_vector_expr(object.as_ref())
                    );
                    if is_vector_accessor {
                        self.errors.push(format!(
                            "Operator '{}' not supported with array accessor [] (TODO) at line {}",
                            operator, span.start.line
                        ));
                    } else if matches!(
                        left.as_ref(),
                        Expression::Identifier(_, _) | Expression::MemberAccess { .. }
                    ) && let Some(message) =
                        self.compound_assignment_error(left, operator, right, span.start.line)
                    {
                        self.errors.push(message);
                    }
                }
                if operator == "=" {
                    if let Expression::Identifier(name, _) = left.as_ref() {
                        let layout = self.expr_layout(right);
                        self.set_layout_binding_for_name(name, layout);
                    }
                    if !self.suppress_undefined {
                        let expected = self.expr_type_ref(left);
                        let run_generic = match &expected {
                            Some(expected) => self.context_allows_generic(
                                right,
                                expected,
                                span.start.line,
                            ),
                            None => true,
                        };
                        if run_generic
                            && let (Some(expected), Some(actual)) =
                                (expected.as_ref(), self.expr_type_ref(right))
                            && !self.types_compatible(expected, &actual)
                        {
                            self.errors.push(format!(
                                "Incompatible type in assignment: cannot assign '{}' to '{}' at line {}",
                                type_ref_display(&actual),
                                type_ref_display(expected),
                                span.start.line
                            ));
                        }
                    }
                }
            }
            Expression::Unary {
                operator,
                operand,
                span,
            } => {
                self.analyze_expression(operand)?;
                if !self.suppress_undefined
                    && operator == "-"
                    && self.expression_base_type_name(operand.as_ref()).as_deref()
                        == Some("string")
                {
                    self.errors.push(format!(
                        "Bad type: unary '-' is not supported on 'string' at line {}",
                        span.start.line
                    ));
                }
                // Calibration covered postfix `v[0]++/--`; prefix `++v[0]` is
                // extrapolated from the same temporary-value rule.
                if !self.suppress_undefined
                    && let Expression::Index { object, .. } = operand.as_ref()
                    && self.is_vector_expr(object.as_ref())
                {
                    if operator == "++" || operator == "post++" {
                        self.errors.push(format!(
                            "Operator '++' is not supported on temporary values (TODO) at line {}",
                            span.start.line
                        ));
                    } else if operator == "--" || operator == "post--" {
                        self.errors.push(format!(
                            "Operator '--' is not supported on temporary values (TODO) at line {}",
                            span.start.line
                        ));
                    }
                }
            }
            Expression::Call {
                callee, arguments, ..
            } => {
                self.analyze_expression(callee)?;
                for arg in arguments {
                    self.analyze_expression(arg)?;
                }
                if !self.suppress_undefined {
                    self.check_layout_call(callee, arguments, callee.span().start.line);
                    // Enforce treats `"TypeName".Method()` as a static call on
                    // the literal (`Undefined function 'TypeName.Method'`):
                    // the runtime compiler rejects methods on string literals.
                    if let Expression::MemberAccess {
                        object,
                        member,
                        member_span,
                        ..
                    } = callee.as_ref()
                        && let Expression::StringLiteral(literal, _) = object.as_ref()
                    {
                        self.errors.push(format!(
                            "Cannot call method '{}' on string literal \"{}\" (undefined function '{}.{}'; assign the string to a variable first) at line {}",
                            member,
                            literal,
                            literal,
                            member,
                            member_span.start.line
                        ));
                    }
                    self.check_call_arguments(callee, arguments);
                    // Enforce compiler warns on redundant `Target.Cast(expr)`
                    // when `expr` is already `Target` or a subclass (up-cast /
                    // no-op); down-casts and unknown types stay silent.
                    if let Expression::MemberAccess { object, member, .. } = callee.as_ref()
                        && member == "Cast"
                        && arguments.len() == 1
                        && let Some(target_type) = self.expr_object_type_ref(object)
                        && let Some(actual_type) = self.expr_type_ref(&arguments[0])
                    {
                        let target = type_ref_base_name(&target_type);
                        let actual = type_ref_base_name(&actual_type);
                        let target_known = self.is_known_type(&target);
                        let actual_known = self.is_known_type(&actual);
                        let primitives = |t: &str| {
                            is_primitive_type_name(t)
                                || matches!(t, "auto" | "typename" | "null" | "func")
                        };
                        if !primitives(&target)
                            && !primitives(&actual)
                            && target_known
                            && actual_known
                            && (actual == target || self.is_subclass_of(&actual, &target))
                        {
                            self.warnings.push(format!(
                                "No need to use 'Cast' for up-casting: expression already has type '{}' ({}) at line {}",
                                actual,
                                if actual == target {
                                    format!("same as '{}'", target)
                                } else {
                                    format!("subclass of '{}'", target)
                                },
                                arguments[0].span().start.line
                            ));
                        }
                    }
                }
            }
            Expression::MemberAccess {
                object,
                member,
                span,
                ..
            } => {
                self.analyze_expression(object)?;
                // Validate that the member exists on the receiver's static type
                // when both the type and the full inheritance chain are known.
                // Unknown/dynamic/unindexed types are skipped to avoid false
                // positives (C++-only members, missing dependency roots, etc.).
                if !self.suppress_undefined {
                    if let Some(type_name) = self.resolve_expr_type_semantic(object)
                        && self.is_known_type(&type_name)
                        && self.hierarchy_complete(&type_name)
                        && !self.member_exists(&type_name, member)
                    {
                        let hint = self
                            .find_derived_member_owner(&type_name, member)
                            .map(|owner| {
                                format!(
                                    " (exists on derived class '{}'; cast first, e.g. {}.Cast(...))",
                                    owner, owner
                                )
                            })
                            .unwrap_or_default();
                        self.errors.push(format!(
                            "Undefined member '{}' on type '{}' at line {}{}",
                            member, type_name, span.start.line, hint
                        ));
                    }
                }
            }
            Expression::Index {
                object,
                index,
                span,
            } => {
                self.analyze_expression(object)?;
                self.analyze_expression(index)?;
                if !self.suppress_undefined
                    && self.is_vector_expr(object.as_ref())
                    && let Some(value) = constant_int_value(index)
                    && (value < 0 || value >= 3)
                {
                    if let Expression::Identifier(name, _) = object.as_ref() {
                        self.errors.push(format!(
                            "Subscript out of range on variable {} at line {}",
                            name, span.start.line
                        ));
                    } else {
                        self.errors.push(format!(
                            "Subscript out of range on vector index at line {}",
                            span.start.line
                        ));
                    }
                }
            }
            Expression::New {
                type_ref,
                type_span,
                arguments,
                ..
            } => {
                self.check_type_ref(type_ref, type_span.start.line);
                for arg in arguments {
                    self.analyze_expression(arg)?;
                }
            }
            Expression::Cast {
                type_ref,
                type_span,
                expression,
                ..
            } => {
                self.check_type_ref(type_ref, type_span.start.line);
                self.analyze_expression(expression)?;
            }
            Expression::TypeRef(type_ref, span) => {
                self.check_type_ref(type_ref, span.start.line);
            }
            _ => {} // Literals, this, super don't need analysis
        }

        Ok(())
    }

    /// Check if a class is a subclass of another - used by LSP for type checking and inheritance validation
    #[allow(dead_code)] // Used in tests and will be used by LSP features
    pub fn is_subclass(&self, class: &str, potential_parent: &str) -> bool {
        let mut current = class;
        while let Some(parent) = self.class_hierarchy.get(current) {
            if let Some(parent_name) = parent {
                if parent_name == potential_parent {
                    return true;
                }
                current = parent_name;
            } else {
                break;
            }
        }
        false
    }

    /// Parent of `class`, preferring declarations in the current document.
    /// Every Enforce class implicitly derives from `Class` (which provides
    /// `Cast`, `CastTo`, `ToString`, etc.), even without an explicit `extends`.
    fn parent_of(&self, class: &str) -> Option<String> {
        let explicit = if let Some(parent) = self.class_hierarchy.get(class) {
            parent.clone()
        } else {
            self.global_env.class_parent(class)
        };
        if explicit.is_some() {
            return explicit;
        }
        if class != "Class" && self.is_known_type("Class") {
            Some("Class".to_string())
        } else {
            None
        }
    }

    /// Whether `class` is `ancestor` itself or derives from it (walking the
    /// known inheritance chain); used for up-cast diagnostics.
    fn is_subclass_of(&self, class: &str, ancestor: &str) -> bool {
        let mut current = Some(class.to_string());
        let mut guard = 0;
        while let Some(c) = current {
            if c == ancestor {
                return true;
            }
            current = self.parent_of(&c);
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        false
    }

    /// Record methods/functions whose body returns exactly one string literal
    /// (e.g. `string GetLayoutFile() { return "mod/GUI/x.layout"; }`).
    fn collect_string_callable_returns(&mut self, program: &Program) {
        fn collect_returns(stmt: &Statement, out: &mut Vec<String>) {
            match stmt {
                Statement::Return { value: Some(expr), .. } => {
                    if let Expression::StringLiteral(value, _) = expr {
                        out.push(value.clone());
                    }
                }
                Statement::Block { statements, .. } => {
                    for s in statements {
                        collect_returns(s, out);
                    }
                }
                Statement::If {
                    then_branch,
                    else_branch,
                    ..
                } => {
                    collect_returns(then_branch, out);
                    if let Some(else_stmt) = else_branch {
                        collect_returns(else_stmt, out);
                    }
                }
                Statement::Switch {
                    pre_case_statements,
                    cases,
                    ..
                } => {
                    for s in pre_case_statements {
                        collect_returns(s, out);
                    }
                    for (_, statements) in cases {
                        for s in statements {
                            collect_returns(s, out);
                        }
                    }
                }
                Statement::For {
                    initializer, body, ..
                } => {
                    if let Some(init) = initializer {
                        collect_returns(init, out);
                    }
                    collect_returns(body, out);
                }
                Statement::Foreach { body, .. } | Statement::While { body, .. } => {
                    collect_returns(body, out);
                }
                _ => {}
            }
        }
        fn single_return(body: &Option<Statement>) -> Option<String> {
            let body = body.as_ref()?;
            let mut values = Vec::new();
            collect_returns(body, &mut values);
            values.sort();
            values.dedup();
            if values.len() == 1 {
                values.pop()
            } else {
                None
            }
        }
        for decl in &program.declarations {
            match decl {
                Declaration::Function(method) => {
                    if let Some(value) = single_return(&method.body) {
                        self.string_callable_returns
                            .insert(method.name.clone(), value);
                    }
                }
                Declaration::Class(class) => {
                    for method in &class.methods {
                        if let Some(value) = single_return(&method.body) {
                            self.string_callable_returns.insert(
                                format!("{}::{}", class.name, method.name),
                                value,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Resolve an expression to a compile-time string literal (literal,
    /// string constant field/local, or a known string-returning helper).
    fn resolve_string_expr(&self, expr: &Expression) -> Option<String> {
        match expr {
            Expression::StringLiteral(value, _) => Some(value.clone()),
            Expression::Identifier(name, _) => {
                let symbol = self.symbol_table.lookup(name)?;
                if !matches!(
                    symbol.kind,
                    SymbolKind::Field | SymbolKind::Variable | SymbolKind::Parameter
                ) {
                    return None;
                }
                let is_string = symbol
                    .type_ref
                    .as_ref()
                    .is_some_and(|t| type_ref_base_name(t) == "string");
                if !is_string {
                    return None;
                }
                symbol.value.clone()
            }
            Expression::Call { callee, .. } => match callee.as_ref() {
                Expression::Identifier(name, _) => self
                    .symbol_table
                    .current_class
                    .as_deref()
                    .and_then(|class| {
                        self.string_callable_returns
                            .get(&format!("{}::{}", class, name))
                    })
                    .or_else(|| self.string_callable_returns.get(name))
                    .cloned(),
                Expression::MemberAccess { member, .. } => self
                    .symbol_table
                    .current_class
                    .as_deref()
                    .and_then(|class| {
                        self.string_callable_returns
                            .get(&format!("{}::{}", class, member))
                    })
                    .cloned(),
                _ => None,
            },
            _ => None,
        }
    }

    /// Canonical layout key bound to a widget expression (if known).
    fn expr_layout(&self, expr: &Expression) -> Option<String> {
        match expr {
            Expression::Identifier(name, _) => self.lookup_layout_binding(name),
            Expression::Cast { expression, .. } => self.expr_layout(expression),
            Expression::Call { callee, arguments, .. } => match callee.as_ref() {
                Expression::MemberAccess { object, member, .. } => match member.as_str() {
                    "CreateWidgets" => {
                        let layout_ref = self.resolve_string_expr(arguments.first()?)?;
                        let index = self.layout_index.as_ref()?;
                        index.resolve_key(&layout_ref)
                    }
                    "FindAnyWidget" => self.expr_layout(object),
                    "Cast" => arguments.first().and_then(|a| self.expr_layout(a)),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    fn lookup_layout_binding(&self, name: &str) -> Option<String> {
        if let Some(layout) = self.layout_locals.get(name) {
            return Some(layout.clone());
        }
        if let Some(class) = self.symbol_table.current_class.as_deref()
            && let Some(layout) = self
                .layout_fields
                .get(&(class.to_string(), name.to_string()))
        {
            return Some(layout.clone());
        }
        self.layout_fields
            .get(&(String::new(), name.to_string()))
            .cloned()
    }

    fn set_layout_binding_for_name(&mut self, name: &str, layout: Option<String>) {
        let kind = self.symbol_table.lookup(name).map(|s| s.kind.clone());
        let is_field = matches!(kind, Some(SymbolKind::Field));
        if is_field {
            let class = self.symbol_table.current_class.clone().unwrap_or_default();
            let key = (class, name.to_string());
            match layout {
                Some(layout) => {
                    self.layout_fields.insert(key, layout);
                }
                None => {
                    self.layout_fields.remove(&key);
                }
            }
        } else {
            match layout {
                Some(layout) => {
                    self.layout_locals.insert(name.to_string(), layout);
                }
                None => {
                    self.layout_locals.remove(name);
                }
            }
        }
    }

    /// Validate `CreateWidgets` / `FindAnyWidget` calls against the layout
    /// index and propagate widget→layout bindings through `Class.CastTo`.
    fn check_layout_call(
        &mut self,
        callee: &Expression,
        arguments: &[Expression],
        line: usize,
    ) {
        let Some(index) = self.layout_index.clone() else {
            return;
        };
        let Expression::MemberAccess { object, member, .. } = callee else {
            return;
        };
        if member == "CastTo" && arguments.len() >= 2 {
            if let Expression::Identifier(name, _) = &arguments[0] {
                let layout = self.expr_layout(&arguments[1]);
                self.set_layout_binding_for_name(name, layout);
            }
            return;
        }
        if member == "CreateWidgets" {
            if let Some(arg) = arguments.first()
                && let Some(path) = self.resolve_string_expr(arg)
            {
                if let Expression::StringLiteral(_, span) = arg {
                    self.widget_refs.push(WidgetReference {
                        kind: WidgetRefKind::LayoutPath,
                        value: path.clone(),
                        layout: None,
                        span: span.clone(),
                    });
                }
                if index.has_file(&path) {
                    // A path template may reference an indexed layout.
                    if let Some(resolved) = index.resolve_key(&path) {
                        let _ = resolved;
                    }
                } else if !index.is_empty() {
                    self.warnings.push(format!(
                        "Layout file '{}' not found at line {}",
                        path, line
                    ));
                }
            }
        } else if member == "FindAnyWidget" {
            if let Some(arg) = arguments.first()
                && let Some(widget) = self.resolve_string_expr(arg)
            {
                let layout = self.expr_layout(object);
                if let Expression::StringLiteral(_, span) = arg {
                    self.widget_refs.push(WidgetReference {
                        kind: WidgetRefKind::WidgetName,
                        value: widget.clone(),
                        layout: layout.clone(),
                        span: span.clone(),
                    });
                }
                if let Some(layout) = layout
                    && !index.is_empty()
                    && index.widget_state(&layout, &widget) == Some(false)
                {
                    let name = std::path::Path::new(&layout)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&layout);
                    self.warnings.push(format!(
                        "Widget '{}' not found in layout '{}' at line {}",
                        widget, name, line
                    ));
                }
            }
        }
    }

    fn check_callable_types(&mut self, method: &Method) {
        let line = method.span.start.line;
        self.check_type_ref(&method.return_type, line);
        for param in &method.parameters {
            self.check_type_ref(&param.type_ref, param.span.start.line);
        }
    }

    fn is_builtin_type_name(name: &str) -> bool {
        matches!(
            name,
            "int"
                | "float"
                | "bool"
                | "string"
                | "vector"
                | "void"
                | "auto"
                | "typename"
                | "func"
                | "null"
                | "Class"
                | "Managed"
                | "array"
                | "map"
                | "set"
                | "Param1"
                | "Param2"
                | "Param3"
                | "Param4"
        )
    }

    fn is_template_param(&self, name: &str) -> bool {
        self.symbol_table
            .current_class
            .as_deref()
            .and_then(|class| self.template_params.get(class))
            .is_some_and(|params| params.iter().any(|p| p == name))
    }

    fn is_known_type_name(&self, name: &str) -> bool {
        name.is_empty()
            || name.contains('.')
            || name.contains('<')
            || Self::is_builtin_type_name(name)
            || self.is_template_param(name)
            || self.is_known_type(name)
    }

    fn check_type_ref(&mut self, ty: &TypeRef, line: usize) {
        match ty {
            TypeRef::Primitive(_) | TypeRef::Auto => {}
            TypeRef::Class(name) => self.check_type_name(name, line),
            TypeRef::Template(name, args) => {
                self.check_type_name(name, line);
                for arg in args {
                    self.check_type_ref(arg, line);
                }
            }
            TypeRef::Array(inner, _) => self.check_type_ref(inner, line),
        }
    }

    fn check_type_name(&mut self, name: &str, line: usize) {
        if self.is_known_type_name(name)
            || self.suppress_undefined
            || !self.check_unknown_types
            || self.unknown_type_severity == UnknownTypeSeverity::Off
        {
            return;
        }
        if !self.reported_unknown_types.insert((line, name.to_string())) {
            return;
        }
        let suggestion = self
            .suggest_known_type(name)
            .map(|s| format!(" (did you mean '{}'?)", s))
            .unwrap_or_default();
        let message = format!("Unknown type '{}' at line {}{}", name, line, suggestion);
        match self.unknown_type_severity {
            UnknownTypeSeverity::Warning => self.warnings.push(message),
            UnknownTypeSeverity::Error => self.errors.push(message),
            UnknownTypeSeverity::Off => {}
        }
    }

    fn suggest_known_type(&self, name: &str) -> Option<String> {
        let lower = name.to_lowercase();
        let mut candidates: BTreeSet<String> = BTreeSet::new();
        self.global_env.collect_type_candidates(&mut candidates);
        for symbol in self.symbol_table.get_all_symbols() {
            if matches!(symbol.kind, SymbolKind::Class | SymbolKind::Enum) {
                candidates.insert(symbol.name.clone());
            }
        }
        if let Some(class) = self.symbol_table.current_class.as_deref()
            && let Some(params) = self.template_params.get(class)
        {
            candidates.extend(params.iter().cloned());
        }
        // Prefer an exact case-insensitive match (e.g. OSD_Questobjective ->
        // OSD_QuestObjective), then a close edit-distance match.
        if let Some(exact) = candidates.iter().find(|c| c.to_lowercase() == lower) {
            return Some(exact.clone());
        }
        let mut best: Option<(usize, String)> = None;
        for candidate in candidates {
            let distance = edit_distance(name, &candidate);
            if distance <= 2 && distance > 0 {
                let replace = match &best {
                    Some((d, best_name)) => {
                        distance < *d || (distance == *d && candidate < *best_name)
                    }
                    None => true,
                };
                if replace {
                    best = Some((distance, candidate));
                }
            }
        }
        best.map(|(_, s)| s)
    }

    /// Whether `name` is a known class/enum/typedef type.
    fn is_known_type(&self, name: &str) -> bool {
        self.class_hierarchy.contains_key(name)
            || self.global_env.is_known_env_type(name)
            || self
                .symbol_table
                .get_all_symbols()
                .iter()
                .any(|s| s.name == name && matches!(s.kind, SymbolKind::Class | SymbolKind::Enum))
    }

    /// Whether the full inheritance chain of `class` is known (no unknown
    /// parents). Used to gate missing-member diagnostics.
    fn hierarchy_complete(&self, class: &str) -> bool {
        let mut current = Some(class.to_string());
        let mut guard = 0;
        while let Some(c) = current {
            if !self.is_known_type(&c) {
                return false;
            }
            current = self.parent_of(&c);
            guard += 1;
            if guard > 100 {
                return false;
            }
        }
        true
    }

    /// Whether `member` exists on `class` or its ancestors (current document or
    /// cross-file environment).
    fn member_exists(&self, class: &str, member: &str) -> bool {
        if is_engine_dynamic_member(class, member) {
            return true;
        }
        let mut current = Some(class.to_string());
        let mut guard = 0;
        while let Some(c) = current {
            if self.symbol_table.lookup_in_class(&c, member).is_some() {
                return true;
            }
            // Enum variants are stored under the dotted `Enum.Variant` name.
            if self
                .symbol_table
                .lookup_in_class(&c, &format!("{}.{}", c, member))
                .is_some()
            {
                return true;
            }
            if self.global_env.class_has_member(&c, member) {
                return true;
            }
            current = self.parent_of(&c);
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        false
    }

    /// If `member` is missing on `class`, find the nearest derived class that
    /// has it (e.g. `Object.IsSetForDeletion()` → `EntityAI`). Used to append
    /// an actionable cast hint to the `Undefined member` diagnostic.
    fn find_derived_member_owner(&self, class: &str, member: &str) -> Option<String> {
        let mut names = BTreeSet::new();
        names.extend(self.class_hierarchy.keys().cloned());
        self.global_env.collect_type_candidates(&mut names);

        let mut best: Option<(usize, String)> = None;
        for name in names {
            if name == class || !self.member_exists(&name, member) {
                continue;
            }
            let Some(depth) = self.distance_to_ancestor(&name, class) else {
                continue;
            };
            let replace = match &best {
                Some((best_depth, best_name)) => {
                    depth < *best_depth || (depth == *best_depth && name < *best_name)
                }
                None => true,
            };
            if replace {
                best = Some((depth, name));
            }
        }
        best.map(|(_, name)| name)
    }

    /// Number of inheritance steps from `class` up to `ancestor`, if `ancestor`
    /// is one of its ancestors (not counting `class` itself).
    fn distance_to_ancestor(&self, class: &str, ancestor: &str) -> Option<usize> {
        let mut current = self.parent_of(class);
        let mut depth = 1;
        while let Some(c) = current {
            if c == ancestor {
                return Some(depth);
            }
            current = self.parent_of(&c);
            depth += 1;
            if depth > 100 {
                break;
            }
        }
        None
    }

    /// Type of a member on `class` or its ancestors (full `TypeRef`).
    fn member_type_ref_in_hierarchy(&self, class: &str, member: &str) -> Option<TypeRef> {
        let mut current = Some(class.to_string());
        let mut guard = 0;
        while let Some(c) = current {
            if let Some(symbol) = self
                .symbol_table
                .lookup_in_class(&c, member)
                .or_else(|| {
                    self.symbol_table
                        .lookup_in_class(&c, &format!("{}.{}", c, member))
                })
                && let Some(t) = &symbol.type_ref
            {
                return Some(t.clone());
            }
            if let Some(t) = self.global_env.member_type(&c, member) {
                return Some(t.clone());
            }
            current = self.parent_of(&c);
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        None
    }

    /// Type of a member on `class` or its ancestors (base type name).
    fn member_type_in_hierarchy(&self, class: &str, member: &str) -> Option<String> {
        self.member_type_ref_in_hierarchy(class, member)
            .map(|t| type_ref_base_name(&t))
    }

    /// Callable information (return type + parameters) for a class method.
    fn member_callable_info(&self, class: &str, name: &str) -> Option<CallableInfo> {
        let mut current = Some(class.to_string());
        let mut guard = 0;
        while let Some(c) = current {
            if let Some(symbol) = self
                .symbol_table
                .lookup_in_class(&c, name)
                .or_else(|| {
                    self.symbol_table
                        .lookup_in_class(&c, &format!("{}.{}", c, name))
                })
                && matches!(symbol.kind, SymbolKind::Method | SymbolKind::Function)
            {
                if self.is_local_overloaded(name, Some(c.as_str())) {
                    return None;
                }
                return Some(CallableInfo {
                    return_type: symbol.type_ref.clone(),
                    parameters: symbol.parameters.clone(),
                });
            }
            if let Some(parameters) = self.global_env.member_params(&c, name) {
                let return_type = self.global_env.member_type(&c, name).cloned();
                return Some(CallableInfo {
                    return_type,
                    parameters: parameters.to_vec(),
                });
            }
            if self.global_env.member_is_ambiguous(&c, name) {
                return None;
            }
            current = self.parent_of(&c);
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        None
    }

    fn is_local_overloaded(&self, name: &str, parent: Option<&str>) -> bool {
        let mut count = 0;
        for symbol in self.symbol_table.get_all_symbols() {
            if symbol.name == name
                && symbol.parent.as_deref() == parent
                && matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)
            {
                count += 1;
                if count > 1 {
                    return true;
                }
            }
        }
        false
    }

    /// Resolve the callable behind a call target (or a known method/function).
    fn callable_info(&self, callee: &Expression) -> Option<CallableInfo> {
        match callee {
            Expression::Identifier(name, _) => {
                if let Some(symbol) = self.symbol_table.lookup(name)
                    && matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)
                {
                    if self.is_local_overloaded(name, symbol.parent.as_deref()) {
                        return None;
                    }
                    return Some(CallableInfo {
                        return_type: symbol.type_ref.clone(),
                        parameters: symbol.parameters.clone(),
                    });
                }
                if let Some(class) = self.symbol_table.current_class.as_deref()
                    && let Some(info) = self.member_callable_info(class, name)
                {
                    return Some(info);
                }
                if self.global_env.is_ambiguous_global_function(name) {
                    return None;
                }
                if let Some(parameters) = self.global_env.global_params(name) {
                    return Some(CallableInfo {
                        return_type: self.global_env.global_return_type(name).cloned(),
                        parameters: parameters.to_vec(),
                    });
                }
                if let Some(return_type) = self.global_env.global_return_type(name) {
                    return Some(CallableInfo {
                        return_type: Some(return_type.clone()),
                        parameters: Vec::new(),
                    });
                }
                None
            }
            Expression::MemberAccess { object, member, .. } => {
                let object_type = self.expr_object_type_ref(object)?;
                let base = type_ref_base_name(&object_type);
                let mut info = self.member_callable_info(&base, member)?;
                if let Some(map) = self.template_substitution_map(&object_type) {
                    info.return_type = info
                        .return_type
                        .map(|t| substitute_type_params(t, &map));
                    info.parameters = info
                        .parameters
                        .into_iter()
                        .map(|mut p| {
                            p.type_ref = substitute_type_params(p.type_ref, &map);
                            p
                        })
                        .collect();
                }
                Some(info)
            }
            _ => None,
        }
    }

    /// Static type of an expression (full `TypeRef`), or `None` when unknown.
    /// Type of the receiver of a member access / `TargetClass.Cast` call:
    /// a class/enum identifier is a type qualifier here (`MyEnum.VALUE`,
    /// `Widget.Cast(x)`), not a `typename` value.
    fn expr_object_type_ref(&self, expr: &Expression) -> Option<TypeRef> {
        if let Expression::Identifier(name, _) = expr {
            let is_type_symbol = self.symbol_table.lookup(name).is_some_and(|s| {
                matches!(s.kind, SymbolKind::Class | SymbolKind::Enum)
            }) || (self.symbol_table.lookup(name).is_none() && self.is_known_type(name));
            if is_type_symbol {
                return Some(TypeRef::Class(name.clone()));
            }
        }
        self.expr_type_ref(expr)
    }

    /// Build the template-parameter → argument mapping for a receiver type
    /// (`array<T>`, `map<K,V>`, or a user-defined generic class `Foo<T>`).
    fn template_substitution_map(&self, receiver: &TypeRef) -> Option<HashMap<String, TypeRef>> {
        let TypeRef::Template(name, args) = receiver else {
            return None;
        };
        if args.is_empty() {
            return None;
        }
        let params: Vec<String> = match name.as_str() {
            "array" | "set" => vec!["T".to_string()],
            "map" => vec!["TKey".to_string(), "TValue".to_string()],
            _ => self
                .template_params
                .get(name)
                .or_else(|| self.global_env.template_params_of(name))?
                .clone(),
        };
        if params.is_empty() {
            return None;
        }
        let mut map = HashMap::new();
        for (idx, param) in params.into_iter().enumerate() {
            if let Some(arg) = args.get(idx) {
                map.insert(param, arg.clone());
            }
        }
        if map.is_empty() { None } else { Some(map) }
    }

    /// Substitute template parameters in a type, recursively (including nested
    /// containers such as `array<ref T>`).
    fn substitute_template_param(&self, container: &TypeRef, ty: TypeRef) -> TypeRef {
        let Some(map) = self.template_substitution_map(container) else {
            return ty;
        };
        substitute_type_params(ty, &map)
    }

    /// Return type of a call, with container template substitution for
    /// `array<T>.Get` / `map<K,V>.Get` etc.
    fn callable_return_type_ref(&self, callee: &Expression) -> Option<TypeRef> {
        let info = self.callable_info(callee)?;
        let return_type = info.return_type?;
        if let Expression::MemberAccess { object, .. } = callee
            && let Some(object_type) = self.expr_object_type_ref(object)
        {
            return Some(self.substitute_template_param(&object_type, return_type));
        }
        Some(return_type)
    }

    fn expr_type_ref(&self, expr: &Expression) -> Option<TypeRef> {
        match expr {
            Expression::IntLiteral(_, _) => Some(TypeRef::Primitive("int".to_string())),
            Expression::FloatLiteral(_, _) => Some(TypeRef::Primitive("float".to_string())),
            Expression::StringLiteral(_, _) => Some(TypeRef::Primitive("string".to_string())),
            Expression::BoolLiteral(_, _) => Some(TypeRef::Primitive("bool".to_string())),
            Expression::NullLiteral(_) => Some(TypeRef::Primitive("null".to_string())),
            Expression::VectorLiteral(_, _) => Some(TypeRef::Primitive("vector".to_string())),
            Expression::Identifier(name, _) => {
                if let Some(symbol) = self.symbol_table.lookup(name) {
                    return match symbol.kind {
                        SymbolKind::Variable | SymbolKind::Field | SymbolKind::Parameter => {
                            symbol.type_ref.clone()
                        }
                        // A class/enum identifier used as a value is a `typename`
                        // (e.g. `IsInherited(ZombieBase)`, `typename t = MyEnum`).
                        // For static member access / casts see `expr_object_type_ref`.
                        SymbolKind::Class | SymbolKind::Enum => {
                            Some(TypeRef::Primitive("typename".to_string()))
                        }
                        _ => None,
                    };
                }
                if self.is_known_type(name) {
                    Some(TypeRef::Primitive("typename".to_string()))
                } else {
                    None
                }
            }
            Expression::This(_) => self
                .symbol_table
                .current_class
                .as_ref()
                .map(|c| TypeRef::Class(c.clone())),
            Expression::Super(_) => {
                let current = self.symbol_table.current_class.as_deref()?;
                if self.current_class_super_target_is_self {
                    Some(TypeRef::Class(current.to_string()))
                } else {
                    self.parent_of(current).map(TypeRef::Class)
                }
            }
            Expression::MemberAccess { object, member, .. } => {
                let object_type = self.expr_object_type_ref(object)?;
                let base = type_ref_base_name(&object_type);
                let member_type = self.member_type_ref_in_hierarchy(&base, member)?;
                Some(self.substitute_template_param(&object_type, member_type))
            }
            Expression::Call { callee, .. } => match callee.as_ref() {
                // `TargetClass.Cast(x)` returns the target class, not `Class`.
                Expression::MemberAccess { object, member, .. } if member == "Cast" => {
                    self.expr_object_type_ref(object)
                }
                _ => self.callable_return_type_ref(callee),
            },
            Expression::Cast { type_ref, .. } | Expression::New { type_ref, .. } => {
                Some(type_ref.clone())
            }
            Expression::TypeRef(t, _) => Some(t.clone()),
            Expression::Index { object, .. } => {
                let object_type = self.expr_type_ref(object)?;
                let object_type = self.resolve_type_alias(&object_type);
                if matches!(&object_type, TypeRef::Primitive(name) if name == "vector") {
                    return Some(TypeRef::Primitive("float".to_string()));
                }
                match object_type {
                    TypeRef::Template(name, args) if name == "array" || name == "set" => {
                        args.first().cloned()
                    }
                    TypeRef::Template(name, args) if name == "map" => {
                        args.get(1).cloned().or_else(|| args.first().cloned())
                    }
                    TypeRef::Array(inner, _) => Some(*inner),
                    _ => None,
                }
            }
            Expression::Unary { operator, operand, .. } => {
                if operator == "!" {
                    Some(TypeRef::Primitive("bool".to_string()))
                } else if operator == "~" {
                    let operand_type = self.expr_type_ref(operand)?;
                    let base = self.rule_type_name(&operand_type);
                    if is_operator_primitive_type(&base) {
                        Some(TypeRef::Primitive("int".to_string()))
                    } else {
                        Some(operand_type)
                    }
                } else {
                    self.expr_type_ref(operand)
                }
            }
            Expression::Binary {
                left,
                operator,
                right,
                ..
            } => {
                let left_type = self.expr_type_ref(left);
                let right_type = self.expr_type_ref(right);
                match operator.as_str() {
                    "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||" => {
                        Some(TypeRef::Primitive("bool".to_string()))
                    }
                    "+" => {
                        let l = left_type.as_ref().map(|t| self.rule_type_name(t));
                        let r = right_type.as_ref().map(|t| self.rule_type_name(t));
                        if l.as_deref() == Some("string") || r.as_deref() == Some("string") {
                            Some(TypeRef::Primitive("string".to_string()))
                        } else if l.as_deref() == Some("vector") || r.as_deref() == Some("vector") {
                            // `vector + vector`, `vector + float`, ... stay vectors.
                            Some(TypeRef::Primitive("vector".to_string()))
                        } else if is_numeric_type(l.as_deref()) && is_numeric_type(r.as_deref()) {
                            if l.as_deref() == Some("float") || r.as_deref() == Some("float") {
                                Some(TypeRef::Primitive("float".to_string()))
                            } else {
                                Some(TypeRef::Primitive("int".to_string()))
                            }
                        } else {
                            None
                        }
                    }
                    "-" | "*" | "/" | "%" => {
                        let l = left_type.as_ref().map(|t| self.rule_type_name(t));
                        let r = right_type.as_ref().map(|t| self.rule_type_name(t));
                        if operator != "%"
                            && (l.as_deref() == Some("vector") || r.as_deref() == Some("vector"))
                        {
                            // `vector * float`, `float * vector`, `vector - vector`,
                            // `vector / float` etc. produce a vector — never a float.
                            Some(TypeRef::Primitive("vector".to_string()))
                        } else if is_numeric_type(l.as_deref()) && is_numeric_type(r.as_deref()) {
                            if l.as_deref() == Some("float") || r.as_deref() == Some("float") {
                                Some(TypeRef::Primitive("float".to_string()))
                            } else {
                                Some(TypeRef::Primitive("int".to_string()))
                            }
                        } else {
                            None
                        }
                    }
                    "&" | "|" | "^" | "<<" | ">>" => left_type.or(right_type),
                    "=" | "+=" | "-=" | "*=" | "/=" | "|=" | "&=" | "^="
                    | "<<=" | ">>=" => left_type,
                    _ => None,
                }
            }
            Expression::Ternary { then_expr, else_expr, .. } => {
                self.expr_type_ref(then_expr).or_else(|| self.expr_type_ref(else_expr))
            }
            Expression::ArrayLiteral { .. } => None,
        }
    }

    /// Resolve a typedef alias to its underlying type (recursively, with a
    /// depth cap to guard against cycles).
    fn resolve_type_alias(&self, ty: &TypeRef) -> TypeRef {
        let mut current = ty.clone();
        for _ in 0..10 {
            let base = type_ref_base_name(&current);
            let alias = self
                .type_aliases
                .get(&base)
                .or_else(|| self.global_env.type_alias_of(&base))
                .cloned();
            match alias {
                Some(alias_ty) => {
                    if type_ref_display(&alias_ty) == type_ref_display(&current) {
                        break;
                    }
                    current = alias_ty;
                }
                None => break,
            }
        }
        current
    }

    /// Conservative type compatibility check (avoids false positives on
    /// unknown/unindexed/generic types).
    fn types_compatible(&self, expected: &TypeRef, actual: &TypeRef) -> bool {
        let expected = self.resolve_type_alias(expected);
        let actual = self.resolve_type_alias(actual);
        let expected = &expected;
        let actual = &actual;
        let exp = type_ref_base_name(expected);
        let act = type_ref_base_name(actual);
        // `void` parameters in native APIs (`Serializer.Read(void value_in)`)
        // act as a generic "any value" placeholder. Likewise a `typename`
        // parameter accepts any class/type identifier (`IsInherited(ZombieBase)`).
        if exp == "auto"
            || exp == "void"
            || exp == "typename"
            || act == "auto"
            || act == "null"
        {
            return true;
        }
        if exp == act {
            if let (TypeRef::Template(_, ea), TypeRef::Template(_, aa)) = (expected, actual)
                && ea.len() == aa.len()
                && !ea.is_empty()
            {
                return ea
                    .iter()
                    .zip(aa.iter())
                    .all(|(e, a)| self.types_compatible(e, a));
            }
            return true;
        }
        // Enforce treats bool as an int-like value: vanilla code passes ints
        // to bool parameters, returns bool from int-returning paths and
        // assigns int/bool interchangeably.
        if is_numeric_type(Some(exp.as_str())) && is_numeric_type(Some(act.as_str())) {
            return true;
        }
        if is_primitive_type_name(&exp) && is_primitive_type_name(&act) {
            return false;
        }
        if is_primitive_type_name(&exp) || is_primitive_type_name(&act) {
            // Unknown class/enum vs primitive: stay conservative.
            return true;
        }
        if !self.is_known_type(&exp) || !self.is_known_type(&act) {
            return true;
        }
        if exp == "Class" {
            return true;
        }
        let mut current = Some(act);
        let mut guard = 0;
        while let Some(c) = current {
            if c == exp {
                return true;
            }
            current = self.parent_of(&c);
            guard += 1;
            if guard > 100 {
                break;
            }
        }
        false
    }

    /// Base type name for operator rules. Unlike `type_ref_base_name`, a C
    /// array type (`TypeRef::Array`) stays "array" instead of collapsing to its
    /// element type (`vector arr[4]` is an array, not a scalar vector).
    fn rule_type_name(&self, ty: &TypeRef) -> String {
        let resolved = self.resolve_type_alias(ty);
        match &resolved {
            TypeRef::Array(_, _) => "array".to_string(),
            _ => type_ref_base_name(&resolved),
        }
    }

    fn expression_base_type_name(&self, expr: &Expression) -> Option<String> {
        self.expr_type_ref(expr)
            .map(|ty| self.rule_type_name(&ty))
    }

    fn is_vector_expr(&self, expr: &Expression) -> bool {
        let Some(ty) = self.expr_type_ref(expr) else {
            return false;
        };
        let ty = self.resolve_type_alias(&ty);
        matches!(&ty, TypeRef::Primitive(name) if name == "vector")
    }

    /// Validate a compound assignment (`+= -= *= /= &= |= ^= <<= >>=`) against
    /// the DayZ 1.30 operator matrix. Called only for simple scalar lvalues
    /// (Identifier/MemberAccess); Index and other lvalues are not calibrated
    /// and stay silent. Unknown/non-primitive types stay silent.
    fn compound_assignment_error(
        &self,
        left: &Expression,
        operator: &str,
        right: &Expression,
        line: usize,
    ) -> Option<String> {
        let lhs = self.expression_base_type_name(left)?;
        let rhs = self.expression_base_type_name(right)?;
        if !is_operator_primitive_type(&lhs) || !is_operator_primitive_type(&rhs) {
            return None;
        }
        let numeric_rhs = is_numeric_type(Some(rhs.as_str()));
        let is_ice = match lhs.as_str() {
            "int" | "bool" => {
                if numeric_rhs {
                    return None;
                }
                false
            }
            "float" => {
                if numeric_rhs {
                    if is_bitwise_compound_assignment_operator(operator) {
                        true
                    } else {
                        return None;
                    }
                } else {
                    false
                }
            }
            "vector" => {
                if rhs == "vector" {
                    if operator == "+=" || operator == "-=" {
                        return None;
                    }
                    true
                } else {
                    false
                }
            }
            "string" => {
                if rhs == "string" {
                    if operator == "+=" {
                        return None;
                    }
                    true
                } else {
                    false
                }
            }
            _ => return None,
        };
        if is_ice {
            Some(compound_ice_msg(operator, &lhs, line))
        } else {
            Some(compound_incompatible_msg(operator, &lhs, &rhs, line))
        }
    }

    /// Classify binary operator operands once for both operand validation and
    /// context rules. `%` follows the W1 int/bool rule (a known invalid
    /// primitive is flagged regardless of the other operand); other binary
    /// operators stay silent for unknown/non-primitive/array operand types.
    fn binary_operand_info(&self, expr: &Expression) -> BinaryOperandInfo {
        let Expression::Binary {
            left,
            operator,
            right,
            ..
        } = expr
        else {
            return BinaryOperandInfo {
                left: None,
                right: None,
                error: None,
            };
        };

        if operator == "%" {
            let left_type = self.expression_base_type_name(left);
            let right_type = self.expression_base_type_name(right);
            let mut has_float = false;
            let mut has_non_int_bool = false;
            for ty in [&left_type, &right_type] {
                if let Some(name) = ty
                    && is_operator_primitive_type(name)
                    && !is_int_bool_type(name)
                {
                    has_non_int_bool = true;
                    if name == "float" {
                        has_float = true;
                    }
                }
            }
            let error = if has_float {
                Some(BinaryOperandErrorKind::PercentFloatOperand)
            } else if has_non_int_bool {
                Some(BinaryOperandErrorKind::PercentNonIntBool)
            } else {
                None
            };
            return BinaryOperandInfo {
                left: left_type,
                right: right_type,
                error,
            };
        }

        if matches!(operator.as_str(), "&&" | "||") {
            return BinaryOperandInfo {
                left: None,
                right: None,
                error: None,
            };
        }

        let validated_op = matches!(
            operator.as_str(),
            "&" | "|" | "^" | "<<" | ">>" | "==" | "!=" | "<" | "<=" | ">" | ">="
                | "+" | "-" | "*" | "/"
        );
        if !validated_op {
            return BinaryOperandInfo {
                left: None,
                right: None,
                error: None,
            };
        }

        let left_type = self.expression_base_type_name(left);
        let right_type = self.expression_base_type_name(right);
        let error = if left_type.is_none() || right_type.is_none() {
            None
        } else {
            let l = left_type.as_deref().unwrap_or("");
            let r = right_type.as_deref().unwrap_or("");
            if !is_operator_primitive_type(l) || !is_operator_primitive_type(r) {
                None
            } else {
                match operator.as_str() {
            "&" | "|" | "^" | "<<" | ">>" => {
                if is_int_bool_type(l) && is_int_bool_type(r) {
                    None
                } else {
                    Some(BinaryOperandErrorKind::BitwiseNonIntBool)
                }
            }
            "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                let numeric = is_numeric_type(Some(l)) && is_numeric_type(Some(r));
                let same_vec = l == "vector" && r == "vector";
                let same_str = l == "string" && r == "string";
                if numeric || same_vec || same_str {
                    None
                } else {
                    Some(BinaryOperandErrorKind::Comparison)
                }
            }
            "+" => {
                let numeric = is_numeric_type(Some(l)) && is_numeric_type(Some(r));
                let vec_vec = l == "vector" && r == "vector";
                let string_plus = l == "string" && is_operator_primitive_type(r);
                if numeric || vec_vec || string_plus {
                    None
                } else {
                    Some(BinaryOperandErrorKind::Operands)
                }
            }
            "-" => {
                let numeric = is_numeric_type(Some(l)) && is_numeric_type(Some(r));
                let vec_vec = l == "vector" && r == "vector";
                if numeric || vec_vec {
                    None
                } else {
                    Some(BinaryOperandErrorKind::Operands)
                }
            }
            "*" => {
                let numeric = is_numeric_type(Some(l)) && is_numeric_type(Some(r));
                let vec_vec = l == "vector" && r == "vector";
                let vec_float = (l == "vector" && r == "float")
                    || (l == "float" && r == "vector");
                let vec_lit_int = (l == "vector"
                    && r == "int"
                    && constant_int_value(right).is_some())
                    || (l == "int"
                        && constant_int_value(left).is_some()
                        && r == "vector");
                if numeric || vec_vec || vec_float || vec_lit_int {
                    None
                } else {
                    Some(BinaryOperandErrorKind::Operands)
                }
            }
            "/" => {
                let numeric = is_numeric_type(Some(l)) && is_numeric_type(Some(r));
                if numeric {
                    None
                } else {
                    Some(BinaryOperandErrorKind::Operands)
                }
            }
                    _ => None,
                }
            }
        };
        BinaryOperandInfo {
            left: left_type,
            right: right_type,
            error,
        }
    }

    /// Format an operand-level binary error, if any. String formatting happens
    /// only when the caller actually emits the diagnostic.
    fn binary_operator_operand_error(&self, expr: &Expression) -> Option<String> {
        let Expression::Binary {
            operator, span, ..
        } = expr
        else {
            return None;
        };
        let info = self.binary_operand_info(expr);
        binary_operand_error_message(operator, span.start.line, &info)
    }

    /// Engine-specific context rules for an expression placed into a context
    /// with expected type `expected` (assignment/init/return/argument).
    fn expression_context_outcome(
        &self,
        expr: &Expression,
        expected: &TypeRef,
        line: usize,
    ) -> ContextOutcome {
        // Fast path: only Binary/Unary/Index can produce context rules.
        if !matches!(
            expr,
            Expression::Binary { .. } | Expression::Unary { .. } | Expression::Index { .. }
        ) {
            return ContextOutcome::Generic;
        }

        // Operand-level errors already reported in analyze_expression must not
        // be duplicated by a context diagnostic. Classify operands once and
        // reuse the result below without formatting an error string.
        let binary_info = if matches!(expr, Expression::Binary { .. }) {
            Some(self.binary_operand_info(expr))
        } else {
            None
        };
        if let Some(info) = &binary_info {
            if info.error.is_some() {
                return ContextOutcome::Ok;
            }
        }

        if let Expression::Unary { operator, operand, .. } = expr {
            if operator == "-"
                && self.expression_base_type_name(operand.as_ref()).as_deref()
                    == Some("string")
            {
                return ContextOutcome::Ok;
            }
        }
        if let Expression::Index { object, index, .. } = expr {
            if self.is_vector_expr(object.as_ref())
                && let Some(value) = constant_int_value(index)
                && (value < 0 || value >= 3)
            {
                return ContextOutcome::Ok;
            }
        }

        let expected_base = self.rule_type_name(expected);
        if !is_operator_primitive_type(&expected_base) {
            return ContextOutcome::Generic;
        }

        match expr {
            Expression::Binary {
                left,
                operator,
                right,
                ..
            } => {
                let Some(info) = binary_info.as_ref() else {
                    return ContextOutcome::Generic;
                };
                match operator.as_str() {
                    "%" => {
                        let valid_operands = info
                            .left
                            .as_deref()
                            .is_some_and(is_int_bool_type)
                            && info
                                .right
                                .as_deref()
                                .is_some_and(is_int_bool_type);
                        if !valid_operands {
                            return ContextOutcome::Generic;
                        }
                        match expected_base.as_str() {
                            "int" | "bool" | "vector" => ContextOutcome::Ok,
                            "float" => {
                                ContextOutcome::Error(percent_float_context_msg(line))
                            }
                            _ => ContextOutcome::Generic,
                        }
                    }
                    "&" | "|" | "^" | "<<" | ">>" => {
                        let both_int_bool = info
                            .left
                            .as_deref()
                            .is_some_and(is_int_bool_type)
                            && info
                                .right
                                .as_deref()
                                .is_some_and(is_int_bool_type);
                        if !both_int_bool {
                            return ContextOutcome::Generic;
                        }
                        match expected_base.as_str() {
                            "int" | "bool" | "vector" => ContextOutcome::Ok,
                            "float" => ContextOutcome::Error(bitwise_float_context_msg(
                                operator, line,
                            )),
                            _ => ContextOutcome::Generic,
                        }
                    }
                    "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||" => {
                        boolean_context_outcome(&expected_base, line)
                    }
                    "+" | "-" | "*" | "/" => {
                        let (Some(l), Some(r)) =
                            (info.left.as_deref(), info.right.as_deref())
                        else {
                            return ContextOutcome::Generic;
                        };
                        if !is_operator_primitive_type(l)
                            || !is_operator_primitive_type(r)
                        {
                            return ContextOutcome::Generic;
                        }
                        if is_numeric_type(Some(l)) && is_numeric_type(Some(r)) {
                            return match expected_base.as_str() {
                                "int" | "float" | "bool" | "vector" => {
                                    ContextOutcome::Ok
                                }
                                _ => ContextOutcome::Generic,
                            };
                        }
                        match operator.as_str() {
                            "+" if l == "string" => match expected_base.as_str() {
                                "string" | "vector" => ContextOutcome::Ok,
                                _ => ContextOutcome::Generic,
                            },
                            "+" | "-" if l == "vector" && r == "vector" => {
                                let has_literal = matches!(
                                    left.as_ref(),
                                    Expression::VectorLiteral(_, _)
                                ) || matches!(
                                    right.as_ref(),
                                    Expression::VectorLiteral(_, _)
                                );
                                if has_literal {
                                    if expected_base == "vector" {
                                        ContextOutcome::Ok
                                    } else {
                                        ContextOutcome::Generic
                                    }
                                } else {
                                    match expected_base.as_str() {
                                        "int" | "bool" | "vector" => ContextOutcome::Ok,
                                        _ => ContextOutcome::Generic,
                                    }
                                }
                            }
                            "*" if l == "vector" && r == "vector" => {
                                match expected_base.as_str() {
                                    "int" | "float" | "bool" | "vector" => {
                                        ContextOutcome::Ok
                                    }
                                    _ => ContextOutcome::Generic,
                                }
                            }
                            "*" if (l == "vector" && r == "float")
                                || (l == "float" && r == "vector") =>
                            {
                                match expected_base.as_str() {
                                    "int" | "bool" | "vector" => ContextOutcome::Ok,
                                    _ => ContextOutcome::Generic,
                                }
                            }
                            "*" if (l == "vector" && r == "int")
                                || (l == "int" && r == "vector") =>
                            {
                                match expected_base.as_str() {
                                    "int" | "bool" | "vector" => ContextOutcome::Ok,
                                    _ => ContextOutcome::Generic,
                                }
                            }
                            _ => ContextOutcome::Generic,
                        }
                    }
                    _ => ContextOutcome::Generic,
                }
            }
            Expression::Unary { operator, operand, .. } => match operator.as_str() {
                "!" => boolean_context_outcome(&expected_base, line),
                "~" => {
                    // Only a direct `~` expression is checked; casts
                    // (`(float)~fa`) and nested arithmetic (`~fa + 1.0`) are
                    // not calibrated and stay conservative.
                    let Some(operand_type) =
                        self.expression_base_type_name(operand.as_ref())
                    else {
                        return ContextOutcome::Generic;
                    };
                    if !is_operator_primitive_type(&operand_type) {
                        return ContextOutcome::Generic;
                    }
                    match expected_base.as_str() {
                        "int" | "bool" => ContextOutcome::Ok,
                        "float" | "vector" | "string" => ContextOutcome::Error(format!(
                            "'~' : illegal on operands of type '{}' at line {}",
                            expected_base, line
                        )),
                        _ => ContextOutcome::Generic,
                    }
                }
                _ => ContextOutcome::Generic,
            },
            Expression::Index { object, .. } => {
                if !self.is_vector_expr(object.as_ref()) {
                    return ContextOutcome::Generic;
                }
                match expected_base.as_str() {
                    "float" => ContextOutcome::Ok,
                    "int" | "bool" | "vector" | "string" => {
                        ContextOutcome::Error(vector_component_context_msg(line))
                    }
                    _ => ContextOutcome::Generic,
                }
            }
            _ => ContextOutcome::Generic,
        }
    }

    /// Apply `expression_context_outcome` and return whether the generic
    /// `types_compatible` check should still run.
    fn context_allows_generic(
        &mut self,
        expr: &Expression,
        expected: &TypeRef,
        line: usize,
    ) -> bool {
        if self.suppress_undefined {
            return false;
        }
        match self.expression_context_outcome(expr, expected, line) {
            ContextOutcome::Generic => true,
            ContextOutcome::Ok => false,
            ContextOutcome::Error(message) => {
                self.errors.push(message);
                false
            }
        }
    }

    fn check_call_arguments(&mut self, callee: &Expression, arguments: &[Expression]) {
        let Some(info) = self.callable_info(callee) else {
            return;
        };
        for (idx, argument) in arguments.iter().enumerate() {
            let Some(param) = info.parameters.get(idx) else {
                break;
            };
            let run_generic = self.context_allows_generic(
                argument,
                &param.type_ref,
                argument.span().start.line,
            );
            if let Some(modifier) = param
                .modifiers
                .iter()
                .find(|m| matches!(m.as_str(), "out" | "inout"))
                && !is_assignable_lvalue(argument)
            {
                self.errors.push(format!(
                    "Parameter '{}' is '{}' and requires a variable, field or index at line {}",
                    param.name,
                    modifier,
                    argument.span().start.line
                ));
            }
            let is_out_modifier = param.modifiers.iter().any(|m| m == "out");
            let is_inout_modifier = param.modifiers.iter().any(|m| m == "inout");
            // `out`/`inout` into an `auto` variable gives the variable the
            // parameter's declared (and template-substituted) type.
            if (is_out_modifier || is_inout_modifier)
                && is_assignable_lvalue(argument)
                && let Expression::Identifier(name, _) = argument
            {
                let inferred = self.symbol_table.lookup(name).and_then(|symbol| {
                    let is_auto = symbol
                        .type_ref
                        .as_ref()
                        .is_some_and(|t| matches!(t, TypeRef::Auto));
                    is_auto.then(|| symbol.span.clone())
                });
                if let Some(span) = inferred {
                    self.symbol_table
                        .set_symbol_type(&span, &param.type_ref);
                }
            }
            let Some(actual) = self.expr_type_ref(argument) else {
                continue;
            };
            // Same direction for `out`/`inout` as for regular arguments:
            // Enforce treats the declared parameter type as the accepting type
            // (`out Class to` accepts any class-derived variable, as used by
            // the `Class.CastTo(var, obj)` idiom).
            if run_generic && !self.types_compatible(&param.type_ref, &actual) {
                self.errors.push(format!(
                    "Incompatible parameter '{}' (expected '{}', got '{}') at line {}",
                    param.name,
                    type_ref_display(&param.type_ref),
                    type_ref_display(&actual),
                    argument.span().start.line
                ));
            }
        }
    }

    /// Return type of a callable name visible from the analyzer's current
    /// class/file.
    fn callable_return_type(&self, name: &str) -> Option<String> {
        if let Some(enclosing) = self.symbol_table.current_class.as_deref()
            && let Some(t) = self.member_type_in_hierarchy(enclosing, name)
        {
            return Some(t);
        }
        if let Some(symbol) = self.symbol_table.lookup(name)
            && matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)
        {
            return symbol.type_ref.as_ref().map(type_ref_base_name);
        }
        self.global_env
            .global_return_type(name)
            .map(type_ref_base_name)
    }

    /// Resolve the static type name of an expression (used to validate member
    /// accesses). Returns `None` when the type cannot be determined.
    fn resolve_expr_type_semantic(&self, expr: &Expression) -> Option<String> {
        match expr {
            Expression::Identifier(name, _) => {
                if let Some(symbol) = self.symbol_table.lookup(name) {
                    return match symbol.kind {
                        SymbolKind::Variable | SymbolKind::Field | SymbolKind::Parameter => {
                            symbol.type_ref.as_ref().map(type_ref_base_name)
                        }
                        SymbolKind::Class | SymbolKind::Enum => Some(name.clone()),
                        _ => None,
                    };
                }
                if self.is_known_type(name) {
                    return Some(name.clone());
                }
                None
            }
            Expression::This(_) => self.symbol_table.current_class.clone(),
            Expression::Super(_) => {
                let current = self.symbol_table.current_class.as_deref()?;
                if self.current_class_super_target_is_self {
                    // `modded class X` without explicit `extends`: `super`
                    // refers to the origin `X` (merged declaration), not to
                    // X's parent.
                    Some(current.to_string())
                } else {
                    self.parent_of(current)
                }
            }
            Expression::MemberAccess { object, member, .. } => {
                let object_type = self.expr_object_type_ref(object)?;
                let base = type_ref_base_name(&object_type);
                let member_type = self.member_type_ref_in_hierarchy(&base, member)?;
                Some(type_ref_base_name(&self.substitute_template_param(
                    &object_type,
                    member_type,
                )))
            }
            Expression::Call { callee, .. } => match callee.as_ref() {
                // `TargetClass.Cast(x)` returns the target class, not the
                // declared `Class` return type of the generic `Cast`.
                Expression::MemberAccess { object, member, .. } if member == "Cast" => {
                    self.resolve_expr_type_semantic(object)
                }
                Expression::Identifier(name, _) => self
                    .callable_return_type(name)
                    .or_else(|| self.is_known_type(name).then(|| name.clone())),
                _ => self
                    .callable_return_type_ref(callee)
                    .map(|t| type_ref_base_name(&t))
                    .or_else(|| self.resolve_expr_type_semantic(callee)),
            },
            Expression::Cast { type_ref, .. } | Expression::New { type_ref, .. } => {
                Some(type_ref_base_name(type_ref))
            }
            Expression::TypeRef(t, _) => Some(type_ref_base_name(t)),
            Expression::Index { .. } => self
                .expr_type_ref(expr)
                .map(|t| type_ref_base_name(&t)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn analyze_errors(code: &str) -> Vec<String> {
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        assert!(
            parser.get_errors().is_empty(),
            "parse errors: {:?}",
            parser.get_errors()
        );
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        analyzer.get_errors().to_vec()
    }

    #[test]
    fn test_global_environment_has_member() {
        let mut env = GlobalEnvironment::default();
        env.class_parents
            .insert("Child".to_string(), Some("Parent".to_string()));
        env.class_parents
            .insert("Parent".to_string(), Some("Grand".to_string()));
        env.class_members
            .entry("Grand".to_string())
            .or_default()
            .insert("m_legacy".to_string());
        env.class_members
            .entry("Parent".to_string())
            .or_default()
            .insert("m_base".to_string());

        assert!(env.has_member("Child", "m_base"));
        assert!(env.has_member("Child", "m_legacy")); // through two levels
        assert!(!env.has_member("Child", "nope"));
    }

    #[test]
    fn test_cross_file_inherited_and_global_resolution() {
        // References a global enum and an inherited field, both "defined" in the
        // environment — must not warn.
        let code = r#"
class Child : Parent
{
    void Child()
    {
        m_field = MyEnum.VALUE;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        env.class_parents
            .insert("Child".to_string(), Some("Parent".to_string()));
        env.class_members
            .entry("Parent".to_string())
            .or_default()
            .insert("m_field".to_string());
        env.globals.insert("MyEnum".to_string());

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);

        assert!(!analyzer
            .warnings
            .iter()
            .any(|w| w.contains("m_field") || w.contains("MyEnum")));
    }

    #[test]
    fn test_known_engine_constants_not_flagged() {
        // Bare C++ engine constants (available without a script-side
        // declaration) must not be reported as "undefined".
        let code = r#"
void Test()
{
    int a = DT_CUSTOM;
    int b = UAChat;
    int c = FLT_MAX;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        let warnings = analyzer.get_warnings();
        for name in ["DT_CUSTOM", "UAChat", "FLT_MAX"] {
            assert!(
                !warnings
                    .iter()
                    .any(|w| w.contains(&format!("Undefined identifier '{}'", name))),
                "{} should be a known engine constant, got: {:?}",
                name,
                warnings
            );
        }
    }

    #[test]
    fn test_semantic_analysis() {
        let code = r#"
class MyClass
{
    int m_value;
    
    void SetValue(int value)
    {
        m_value = value;
    }
    
    int GetValue()
    {
        return m_value;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());

        let table = analyzer.get_symbol_table();
        assert!(table.get_class("MyClass").is_some());
    }

    #[test]
    fn test_undefined_variable() {
        let code = r#"
void Test()
{
    int x = y;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        assert!(!analyzer.get_warnings().is_empty());
    }

    #[test]
    fn test_multi_declarator_registers_all() {
        // `int i = 0, nr = 5;` declares BOTH `i` and `nr` — the second name must
        // also be registered (not dropped), so it is not reported "undefined".
        let code = r#"
void Test()
{
    int i = 0, nr = 5;
    string bulletTypeName, ammoTypeName;
    Print(i + nr + bulletTypeName + ammoTypeName);
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        let warnings = analyzer.get_warnings();
        for name in ["nr", "ammoTypeName"] {
            assert!(
                !warnings.iter().any(|w| w.contains(&format!("Undefined identifier '{}'", name))),
                "{} should be registered, got: {:?}",
                name,
                warnings
            );
        }
    }

    #[test]
    fn test_for_loop_variable_is_method_scoped() {
        // Enforce has no block scope: `i` declared in the first `for` initializer
        // stays visible in a later block (e.g. a different `for` that only
        // reassigns it), so it must not be flagged "undefined".
        let code = r#"
void Test()
{
    for (int i = 0; i < 4; i++)
    {
        Print(i);
    }
    if (true)
    {
        for (i = 0; i < 4; i++)
        {
            Print(i);
        }
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        assert!(
            !analyzer
                .get_warnings()
                .iter()
                .any(|w| w.contains("Undefined identifier 'i'")),
            "i should be method-scoped, but got: {:?}",
            analyzer.get_warnings()
        );
    }

    #[test]
    fn test_undefined_member() {
        // A module-level function called as a class member should be flagged.
        let code = r#"
class A
{
    void Bar()
    {
        A.Foo();
    }
}

void Foo()
{
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        let errors = analyzer.get_errors();
        assert!(
            errors.iter().any(|e| e.contains("Undefined member 'Foo'")),
            "expected undefined member error, got: {:?}",
            errors
        );
    }

    #[test]
    fn test_duplicate_foreach_variables_are_reported_at_second_declaration() {
        let code = r#"class T {
    void F() {
        foreach (string pid, int pd : m_A) {}
        foreach (string pid, int pd : m_A) {}
        int x = 1;
        int x = 2;
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(errors.iter().any(|e| e.contains("'pid'") && e.contains("duplicate at line 4")), "{:?}", errors);
        assert!(errors.iter().any(|e| e.contains("'pd'") && e.contains("duplicate at line 4")), "{:?}", errors);
        assert!(errors.iter().any(|e| e.contains("'x'") && e.contains("duplicate at line 6")), "{:?}", errors);
        assert_eq!(
            errors.iter().filter(|e| e.contains("declared") || e.contains("already defined")).count(),
            3,
            "expected exactly 3 duplicate errors, got: {:?}",
            errors
        );
    }

    #[test]
    fn test_undefined_field_on_known_class_is_reported() {
        let code = r#"class Obj { int X; }
class T {
    void F(Obj o) {
        int y = o.Missing;
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(
            errors.iter().any(|e| e.contains("Undefined member 'Missing' on type 'Obj'")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_array_contains_rejected_but_find_allowed() {
        let code = r#"class T {
    void F(array<string> a) {
        if (a.Contains("x")) {}
        int i = a.Find("x");
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        env.types.insert("array".to_string());
        env.class_parents.insert("array".to_string(), None);
        env.class_members
            .entry("array".to_string())
            .or_default()
            .extend(["Find".to_string(), "Insert".to_string()]);

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(errors.iter().any(|e| e.contains("Undefined member 'Contains' on type 'array'")), "{:?}", errors);
        assert!(!errors.iter().any(|e| e.contains("Undefined member 'Find'")), "{:?}", errors);
    }

    #[test]
    fn test_inherited_member_and_unknown_type_are_not_flagged() {
        let code = r#"class Child : Base {
    void F(Base b, UnknownType u) {
        int a = b.X;
        int c = u.Anything;
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        env.types.insert("Base".to_string());
        env.class_parents.insert("Base".to_string(), None);
        env.class_members
            .entry("Base".to_string())
            .or_default()
            .insert("X".to_string());

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        assert!(!analyzer.get_errors().iter().any(|e| e.contains("Undefined member")), "{:?}", analyzer.get_errors());
    }

    #[test]
    fn test_modded_class_added_member_is_not_flagged() {
        let code = r#"modded class X {
    int NewField;
    void F() {
        int a = NewField;
        int b = this.Old;
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        env.types.insert("X".to_string());
        env.class_parents.insert("X".to_string(), None);
        env.class_members
            .entry("X".to_string())
            .or_default()
            .insert("Old".to_string());

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        assert!(!analyzer.get_errors().iter().any(|e| e.contains("Undefined member")), "{:?}", analyzer.get_errors());
    }

    #[test]
    fn test_cast_chain_resolves_target_type() {
        let code = r#"class Obj {
    void Do() {}
}
class Other {
    void F(Object o) {
        Obj.Cast(o).Do();
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        env.types.extend(["Class".to_string(), "Object".to_string(), "Managed".to_string()]);
        env.class_parents.insert("Class".to_string(), None);
        env.class_parents.insert("Managed".to_string(), Some("Class".to_string()));
        env.class_parents.insert("Object".to_string(), Some("Managed".to_string()));
        env.class_members
            .entry("Class".to_string())
            .or_default()
            .insert("Cast".to_string());

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_errors().iter().any(|e| e.contains("Undefined member")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_object_missing_member_and_widget_hide_are_reported() {
        let code = r#"class T {
    void F(Object obj, ButtonWidget button) {
        if (obj.IsSetForDeletion()) {}
        button.Hide();
        button.Show(false);
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        for (name, parent) in [
            ("Object", Some("IEntity")),
            ("IEntity", None),
            ("ButtonWidget", Some("UIWidget")),
            ("UIWidget", Some("Widget")),
            ("Widget", Some("Managed")),
            ("Managed", None),
        ] {
            env.types.insert(name.to_string());
            env.class_parents.insert(
                name.to_string(),
                parent.map(|p| p.to_string()),
            );
        }
        env.class_members
            .entry("Widget".to_string())
            .or_default()
            .insert("Show".to_string());

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(errors.iter().any(|e| e.contains("Undefined member 'IsSetForDeletion' on type 'Object'")), "{:?}", errors);
        assert!(errors.iter().any(|e| e.contains("Undefined member 'Hide' on type 'ButtonWidget'")), "{:?}", errors);
        assert!(!errors.iter().any(|e| e.contains("Undefined member 'Show'")), "{:?}", errors);
    }

    #[test]
    fn test_undefined_member_hints_derived_class() {
        // `Object.IsSetForDeletion()` is missing on `Object` but exists on the
        // derived `EntityAI` — the diagnostic should suggest casting.
        let code = r#"class T {
    void F(Object obj) {
        if (obj.IsSetForDeletion()) {}
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        for (name, parent) in [
            ("Object", Some("Class")),
            ("EntityAI", Some("Object")),
            ("Class", None),
        ] {
            env.types.insert(name.to_string());
            env.class_parents.insert(
                name.to_string(),
                parent.map(|p| p.to_string()),
            );
        }
        env.class_members
            .entry("EntityAI".to_string())
            .or_default()
            .insert("IsSetForDeletion".to_string());

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(
            errors.iter().any(|e| {
                e.contains("Undefined member 'IsSetForDeletion' on type 'Object'")
                    && e.contains("exists on derived class 'EntityAI'")
            }),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_method_call_on_string_literal_is_reported() {
        let code = r#"class string {
    proto typename ToType();
}
class T {
    void F() {
        typename a = "ItemBase".ToType();
        string s = "ItemBase";
        typename b = s.ToType();
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        env.types.insert("string".to_string());
        env.class_parents.insert("string".to_string(), None);
        env.class_members
            .entry("string".to_string())
            .or_default()
            .insert("ToType".to_string());

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(
            errors.iter().any(|e| {
                e.contains("Cannot call method 'ToType' on string literal")
                    && e.contains("ItemBase.ToType")
            }),
            "{:?}",
            errors
        );
        assert_eq!(
            errors.iter().filter(|e| e.contains("string literal")).count(),
            1,
            "only the literal call should be flagged: {:?}",
            errors
        );
    }

    #[test]
    fn test_tolower_int_return_type_mismatch_is_reported() {
        let code = r#"class string {
    proto int ToLower();
}
class T {
    void NeedString(string s) {}
    void F(string s) {
        string a = s.ToLower();
        string b = s;
        NeedString(s.ToLower());
        NeedString(s);
        s.ToLower();
        int n = s.ToLower();
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(
            errors.iter().any(|e| e.contains("cannot initialize 'string' with 'int'")),
            "{:?}",
            errors
        );
        assert!(
            errors.iter().any(|e| e.contains("Incompatible parameter 's'") && e.contains("'int'")),
            "{:?}",
            errors
        );
        assert_eq!(
            errors
                .iter()
                .filter(|e| e.contains("Incompatible parameter 's'"))
                .count(),
            1,
            "only needString(s.ToLower()) should be flagged, got: {:?}",
            errors
        );
    }

    #[test]
    fn test_string_concat_with_float_method_stays_string() {
        let code = r#"class ScrollWidget {
    proto float GetVScrollPos01();
}
class T {
    ScrollWidget m_ObjectivesScroll;
    void F() {
        string dbgScroll = "HUD: scroll vpos01=" + m_ObjectivesScroll.GetVScrollPos01();
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_errors().iter().any(|e| e.contains("Incompatible")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_vector_scalar_arithmetic_is_not_flagged() {
        let code = r#"class T {
    static vector Pos(vector pos, vector dir) {
        pos = pos + dir * 1.5;
        vector scaled = dir * 2.0;
        vector sum = pos + dir;
        return pos;
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_errors().iter().any(|e| e.contains("Incompatible")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_assignment_and_return_type_mismatch() {
        let code = r#"class T {
    string Get() {
        string s = "a";
        s = 1;
        return 1;
    }
    int GetInt() { return 1; }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(
            errors.iter().any(|e| e.contains("Incompatible type in assignment")),
            "{:?}",
            errors
        );
        assert!(
            errors.iter().any(|e| e.contains("Incompatible return type")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_typename_parameter_accepts_class_names() {
        let code = r#"class ZombieBase {}
class Car {}
class Item {}
class T {
    void F(Item item) {
        if (item.IsInherited(ZombieBase) || item.IsInherited(Car)) {}
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        env.types.extend([
            "Item".to_string(),
            "ZombieBase".to_string(),
            "Car".to_string(),
            "typename".to_string(),
        ]);
        env.class_parents.insert("Item".to_string(), None);
        env.class_parents.insert("ZombieBase".to_string(), None);
        env.class_parents.insert("Car".to_string(), None);
        env.class_parents.insert("typename".to_string(), None);
        env.class_members
            .entry("Item".to_string())
            .or_default()
            .insert("IsInherited".to_string());
        env.class_member_params
            .entry("Item".to_string())
            .or_default()
            .insert(
                "IsInherited".to_string(),
                vec![crate::parser::Parameter {
                    modifiers: Vec::new(),
                    type_ref: crate::parser::TypeRef::Primitive("typename".to_string()),
                    name: "type".to_string(),
                    name_span: Span::new(Position::new(1, 0, 0), Position::new(1, 1, 1)),
                    type_span: Span::new(Position::new(1, 0, 0), Position::new(1, 1, 1)),
                    default_value: None,
                    span: Span::new(Position::new(1, 0, 0), Position::new(1, 1, 1)),
                }],
            );
        env.class_member_types
            .entry("Item".to_string())
            .or_default()
            .insert(
                "IsInherited".to_string(),
                crate::parser::TypeRef::Primitive("bool".to_string()),
            );
        env.globals.insert("Item".to_string());

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer
                .get_errors()
                .iter()
                .any(|e| e.contains("Incompatible parameter")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_void_native_parameter_accepts_any_value() {
        let code = r#"class Serializer {
    proto bool Read(void value_in);
    proto bool Write(void value_out);
}
class T {
    void F(Serializer s, int n) {
        s.Read(n);
        s.Write(n);
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_errors().iter().any(|e| e.contains("Incompatible parameter")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_generic_static_access_does_not_false_positive() {
        let code = r#"class Cfg<Class T> {
    static bool Load(out T value) { return true; }
}
class Data {}
class Use {
    void F() {
        Data d;
        Cfg<Data>.Load(d);
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_errors().iter().any(|e| e.contains("Undefined") || e.contains("Incompatible")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_defined_member_not_flagged() {
        // A member that exists on the class should not be flagged.
        let code = r#"
class A
{
    void Foo() {}
    void Bar()
    {
        A.Foo();
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        let warnings = analyzer.get_warnings();
        assert!(
            !warnings.iter().any(|w| w.contains("Undefined member")),
            "unexpected undefined member warning: {:?}",
            warnings
        );
    }

    #[test]
    fn test_lenient_member_scope() {
        // A bare `Foo` that is a member of an unrelated class is undefined in
        // strict mode, but "known" when `lenient_member_scope` is enabled.
        let code = r#"
class A
{
    void Bar()
    {
        Foo();
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut env = GlobalEnvironment::default();
        env.all_members.insert("Foo".to_string());

        // Strict (default): `Foo` is undefined.
        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env.clone());
        let _ = analyzer.analyze(&program);
        assert!(
            analyzer.get_warnings().iter().any(|w| w.contains("Undefined identifier 'Foo'")),
            "expected undefined 'Foo' in strict mode, got: {:?}",
            analyzer.get_warnings()
        );

        // Lenient: `Foo` is considered known (member of some class).
        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env.clone());
        analyzer.set_lenient_member_scope(true);
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_warnings().iter().any(|w| w.contains("Undefined identifier 'Foo'")),
            "unexpected undefined 'Foo' in lenient mode: {:?}",
            analyzer.get_warnings()
        );
    }

    #[test]
    fn test_duplicate_function() {
        let code = r#"
void Test()
{
}

void Test()
{
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        // May or may not detect duplicate - implementation dependent
        // Just verify it doesn't crash
        assert!(program.declarations.len() == 2);
    }

    #[test]
    fn test_class_inheritance() {
        let code = r#"
class Animal
{
    void MakeSound()
    {
    }
}

class Dog extends Animal
{
    override void MakeSound()
    {
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        // Check that both classes are registered
        assert!(analyzer.symbol_table.lookup("Animal").is_some());
        assert!(analyzer.symbol_table.lookup("Dog").is_some());
    }

    #[test]
    fn test_enum_registration() {
        let code = r#"
enum MyEnum
{
    Value1,
    Value2 = 5,
    Value3
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
        assert!(analyzer.symbol_table.lookup("MyEnum").is_some());
    }

    #[test]
    fn test_variable_scope() {
        let code = r#"
void Test()
{
    int x = 5;
    {
        int y = 10;
        int z = x + y;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_function_parameters() {
        let code = r#"
void Process(int a, float b, string c)
{
    int result = a + 10;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_class_members() {
        let code = r#"
class MyClass
{
    int m_field;
    
    void Method()
    {
        m_field = 10;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_forward_reference() {
        let code = r#"
void CallOther()
{
    OtherFunction();
}

void OtherFunction()
{
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        // Two-pass analysis should handle this
        assert!(result.is_ok());
    }

    #[test]
    fn test_const_values() {
        let code = r#"
void Test()
{
    const int MAX_SIZE = 100;
    int x = MAX_SIZE;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        // Verify the function is registered and no errors
        assert!(analyzer.symbol_table.lookup("Test").is_some());
    }

    #[test]
    fn test_modded_class_analysis() {
        let code = r#"
modded class MyClass
{
    void NewMethod()
    {
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
        assert!(analyzer.symbol_table.lookup("MyClass").is_some());
    }

    #[test]
    fn test_static_members() {
        let code = r#"
class MyClass
{
    static int s_counter;
    
    static void IncrementCounter()
    {
        s_counter++;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_template_class_analysis() {
        let code = r#"
class Container<class T>
{
    T m_value;
    
    T GetValue()
    {
        return m_value;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_multiple_classes() {
        let code = r#"
class ClassA
{
    void MethodA() {}
}

class ClassB
{
    void MethodB() {}
}

class ClassC extends ClassA
{
    override void MethodA() {}
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        // Verify all classes are registered
        assert!(analyzer.symbol_table.lookup("ClassA").is_some());
        assert!(analyzer.symbol_table.lookup("ClassB").is_some());
        assert!(analyzer.symbol_table.lookup("ClassC").is_some());
    }

    #[test]
    fn test_nested_scopes() {
        let code = r#"
void Test()
{
    int outer = 1;
    {
        int inner = 2;
        {
            int innermost = 3;
            int sum = outer + inner + innermost;
        }
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_loop_variables() {
        let code = r#"
void Test()
{
    for (int i = 0; i < 10; i++)
    {
        int j = i * 2;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_constructor_analysis() {
        let code = r#"
class MyClass
{
    int m_value;
    
    void MyClass(int value)
    {
        int x = value;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        // Verify class is registered
        assert!(analyzer.symbol_table.lookup("MyClass").is_some());
    }

    #[test]
    fn test_static_instance_overload_not_duplicate() {
        // Static and instance methods may share a name in Enforce (different
        // namespaces) — must not be reported as "already defined".
        let code = r#"
class MyClass
{
    bool Load()
    {
        return true;
    }
    static bool Load()
    {
        return false;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        assert!(!analyzer.errors.iter().any(|e| e.contains("already defined")));
    }

    #[test]
    fn test_method_access_modifiers() {
        let code = r#"
class MyClass
{
    private void PrivateMethod() {}
    protected void ProtectedMethod() {}
    void PublicMethod() {}
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_auto_type_inference() {
        let code = r#"
void Test()
{
    auto x = 10;
    auto y = 3.14;
    auto z = "hello";
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_array_types() {
        let code = r#"
void Test()
{
    int arr[10];
    autoptr array<int> dynArr = new array<int>;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_typedef_analysis() {
        let code = r#"
typedef array<string> TStringArray;

void Test()
{
    TStringArray names;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_ref_autoptr_analysis() {
        let code = r#"
class Parent
{
    ref Child m_child;
}

class Child
{
    Parent m_parent;
}

void Test()
{
    autoptr Parent p = new Parent;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let result = analyzer.analyze(&program);

        assert!(result.is_ok());
    }

    #[test]
    fn test_class_member_lookup() {
        let code = r#"
class MyClass
{
    int m_value;
    string m_name;
    
    void Method()
    {
        int x = m_value;
        string s = m_name;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.analyze(&program).unwrap();

        let table = analyzer.get_symbol_table();

        // Test lookup_in_class method
        let member = table.lookup_in_class("MyClass", "m_value");
        assert!(member.is_some());
        assert_eq!(member.unwrap().name, "m_value");

        let method = table.lookup_in_class("MyClass", "Method");
        assert!(method.is_some());
        assert_eq!(method.unwrap().name, "Method");

        // Test non-existent member
        let non_existent = table.lookup_in_class("MyClass", "nonexistent");
        assert!(non_existent.is_none());
    }

    #[test]
    fn test_get_symbols_by_kind() {
        let code = r#"
class ClassA 
{
}

class ClassB 
{
}

void FunctionA() 
{
}

void FunctionB() 
{
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.analyze(&program).unwrap();

        let table = analyzer.get_symbol_table();

        // Test getting all classes
        let classes = table.get_symbols_by_kind(SymbolKind::Class);
        assert_eq!(classes.len(), 2);

        // Test getting all functions
        let functions = table.get_symbols_by_kind(SymbolKind::Function);
        assert_eq!(functions.len(), 2);
    }

    #[test]
    fn test_inheritance_chain() {
        let code = r#"
class GrandParent {}
class Parent : GrandParent {}
class Child : Parent {}

void Test()
{
    Child c;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.analyze(&program).unwrap();

        // Test is_subclass method
        assert!(analyzer.is_subclass("Child", "Parent"));
        assert!(analyzer.is_subclass("Child", "GrandParent"));
        assert!(analyzer.is_subclass("Parent", "GrandParent"));
        assert!(!analyzer.is_subclass("Parent", "Child"));
        assert!(!analyzer.is_subclass("GrandParent", "Child"));
    }

    #[test]
    fn test_get_errors() {
        let code = r#"
void Test()
{
    int x = y;
    NonExistentClass obj;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);

        let errors = analyzer.get_errors();
        let warnings = analyzer.get_warnings();
        // Should have errors or warnings for undefined symbols
        assert!(!errors.is_empty() || !warnings.is_empty());
    }

    #[test]
    fn test_symbol_scope_and_modifiers() {
        let code = r#"
class MyClass
{
    private int m_private;
    protected string m_protected;
    public float m_public;
    
    void Method()
    {
        int local = 5;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.analyze(&program).unwrap();

        let table = analyzer.get_symbol_table();

        // Check that symbols have proper modifiers set
        let private_member = table.lookup_in_class("MyClass", "m_private");
        assert!(private_member.is_some());
        let symbol = private_member.unwrap();
        assert!(symbol.modifiers.contains(&"private".to_string()));

        let protected_member = table.lookup_in_class("MyClass", "m_protected");
        assert!(protected_member.is_some());
        let symbol = protected_member.unwrap();
        assert!(symbol.modifiers.contains(&"protected".to_string()));
    }

    #[test]
    fn test_symbol_parent_linkage() {
        let code = r#"
class ParentClass
{
    int m_member;
    
    void Method()
    {
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.analyze(&program).unwrap();

        let table = analyzer.get_symbol_table();

        // Check that members have parent set
        let member = table.lookup_in_class("ParentClass", "m_member");
        assert!(member.is_some());
        let symbol = member.unwrap();
        assert_eq!(symbol.parent, Some("ParentClass".to_string()));

        let method = table.lookup_in_class("ParentClass", "Method");
        assert!(method.is_some());
        let symbol = method.unwrap();
        assert_eq!(symbol.parent, Some("ParentClass".to_string()));
    }

    #[test]
    fn test_enum_with_extends() {
        let code = r#"
enum BaseEnum
{
    VALUE1,
    VALUE2
}

enum DerivedEnum : BaseEnum
{
    VALUE3,
    VALUE4
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();

        let mut analyzer = SemanticAnalyzer::new();
        analyzer.analyze(&program).unwrap();

        // Verify both enums are registered
        let table = analyzer.get_symbol_table();
        assert!(table.lookup("BaseEnum").is_some());
        assert!(table.lookup("DerivedEnum").is_some());
    }

    #[test]
    fn test_bool_int_are_compatible() {
        // Enforce treats bool as an int-like value; vanilla code mixes them.
        let code = r#"class T {
    bool Flag;
    void Set(bool state) {}
    bool Get(int n) { return n; }
    void F(int n, bool b) {
        Set(n);
        bool x = n;
        int y = b;
        Flag = n;
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_errors().iter().any(|e| e.contains("Incompatible")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_string_int_still_incompatible() {
        let code = r#"class T {
    void Set(string s) {}
    void F(int n) {
        Set(n);
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        assert!(
            analyzer.get_errors().iter().any(|e| e.contains("Incompatible parameter 's'")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_enum_variants_inherited_from_base_enum() {
        let code = r#"enum Base {
    WATER = 0,
    ENERGY = 1
}
enum Current : Base {
    SPECIALTY = 2
}
class T {
    void F() {
        int a = Current.WATER;
        int b = Current.ENERGY;
        int c = Current.SPECIALTY;
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut env = GlobalEnvironment::default();
        env.types.extend(["Base".to_string(), "Current".to_string()]);
        env.class_parents.insert("Base".to_string(), None);
        env.class_parents.insert("Current".to_string(), Some("Base".to_string()));
        env.class_members.entry("Base".to_string()).or_default().extend([
            "WATER".to_string(),
            "ENERGY".to_string(),
        ]);
        env.class_members
            .entry("Current".to_string())
            .or_default()
            .insert("SPECIALTY".to_string());
        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_errors().iter().any(|e| e.contains("Undefined member")),
            "{:?}",
            analyzer.get_errors()
        );
        // Same-file semantic hierarchy also resolves the base variants.
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_errors().iter().any(|e| e.contains("Undefined member")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_out_and_inout_require_assignable_lvalue() {
        let code = r#"class T {
    void Out(out int value) {}
    void Inout(inout string text) {}
    void OutObj(out T value) {}
    void F(int n, string s, array<int> arr) {
        Out(n);
        Out(arr[0]);
        Out(1);
        Out(n + 1);
        Inout(s);
        Inout("literal");
        OutObj(this);
        OutObj(null);
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        let out_errors: Vec<_> = errors
            .iter()
            .filter(|e| e.contains("requires a variable, field or index"))
            .collect();
        assert_eq!(out_errors.len(), 3, "{:?}", errors);
        assert!(out_errors.iter().any(|e| e.contains("'out'") && e.contains("line 8")), "{:?}", errors);
        assert!(out_errors.iter().any(|e| e.contains("line 9")), "{:?}", errors);
        assert!(out_errors.iter().any(|e| e.contains("'inout'") && e.contains("line 11")), "{:?}", errors);
        assert!(!out_errors.iter().any(|e| e.contains("line 6") || e.contains("line 7") || e.contains("line 10") || e.contains("line 12") || e.contains("line 13")), "{:?}", errors);
    }

    #[test]
    fn test_unknown_type_reported_with_suggestion() {
        let code = r#"class OSD_QuestObjective {}
class OSD_QuestHUD {
    ref array<ref OSD_QuestObjective> m_ShownObjectives;
    void F() {
        m_ShownObjectives = new array<ref OSD_Questobjective>();
        OSD_Questobjective obj;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let warnings: Vec<&String> = analyzer
            .get_warnings()
            .iter()
            .filter(|w| w.contains("Unknown type"))
            .collect();
        assert_eq!(warnings.len(), 2, "{:?}", warnings);
        assert!(
            warnings.iter().all(|w| w.contains("OSD_Questobjective")
                && w.contains("did you mean 'OSD_QuestObjective'")),
            "{:?}",
            warnings
        );
    }

    #[test]
    fn test_unknown_type_handles_templates_and_builtins() {
        let code = r#"class Item {}
class Box<Class T> {
    T m_Value;
    array<T> m_Items;
}
class Use {
    void F(array<Item> items, map<string, Item> lookup, Box<Item> box) {}
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_warnings().iter().any(|w| w.contains("Unknown type")),
            "{:?}",
            analyzer.get_warnings()
        );
    }

    #[test]
    fn test_unknown_type_severity_error_and_off() {
        let code = "class T { void F() { UnknownType x; } }";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_unknown_type_severity(UnknownTypeSeverity::Error);
        let _ = analyzer.analyze(&program);
        assert!(
            analyzer.get_errors().iter().any(|e| e.contains("Unknown type 'UnknownType'")),
            "{:?}",
            analyzer.get_errors()
        );
        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_unknown_type_severity(UnknownTypeSeverity::Off);
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer.get_warnings().iter().any(|w| w.contains("Unknown type")),
            "{:?}",
            analyzer.get_warnings()
        );
    }

    #[test]
    fn test_unnecessary_upcast_cast_warning() {
        let code = r#"class Base {}
class Child extends Base {}
class Other {}
class T {
    void F(Child child, Base base) {
        Base b = Base.Cast(child);
        Child c = Child.Cast(child);
        Child d = Child.Cast(base);
        Other o = Other.Cast(child);
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let warnings: Vec<&String> = analyzer
            .get_warnings()
            .iter()
            .filter(|w| w.contains("No need to use 'Cast' for up-casting"))
            .collect();
        assert_eq!(warnings.len(), 2, "{:?}", warnings);
        assert!(warnings.iter().any(|w| w.contains("'Child'") && w.contains("subclass of 'Base'") && w.contains("line 6")), "{:?}", warnings);
        assert!(warnings.iter().any(|w| w.contains("'Child'") && w.contains("same as 'Child'") && w.contains("line 7")), "{:?}", warnings);
        assert!(!warnings.iter().any(|w| w.contains("line 8") || w.contains("line 9")), "{:?}", warnings);
    }

    #[test]
    fn test_generic_container_get_returns_substituted_type() {
        let code = r#"class Item {
    void Ping() {}
}
class T {
    void F(array<Item> items, map<string, Item> lookup) {
        items.Get(0).Ping();
        lookup.Get("k").Ping();
        items.Get(0).Missing();
        lookup.Get("k").Missing();
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut env = GlobalEnvironment::default();
        env.types.extend([
            "Item".to_string(),
            "array".to_string(),
            "map".to_string(),
            "string".to_string(),
        ]);
        env.class_parents.insert("Item".to_string(), None);
        env.class_parents.insert("array".to_string(), None);
        env.class_parents.insert("map".to_string(), None);
        env.class_members
            .entry("Item".to_string())
            .or_default()
            .insert("Ping".to_string());
        env.class_members
            .entry("array".to_string())
            .or_default()
            .extend(["Get".to_string(), "Count".to_string()]);
        env.class_members
            .entry("map".to_string())
            .or_default()
            .extend(["Get".to_string(), "Count".to_string()]);
        env.class_member_params
            .entry("array".to_string())
            .or_default()
            .insert(
                "Get".to_string(),
                vec![crate::parser::Parameter {
                    modifiers: Vec::new(),
                    type_ref: TypeRef::Primitive("int".to_string()),
                    name: "n".to_string(),
                    name_span: Span::new(Position::new(1, 0, 0), Position::new(1, 1, 1)),
                    type_span: Span::new(Position::new(1, 0, 0), Position::new(1, 1, 1)),
                    default_value: None,
                    span: Span::new(Position::new(1, 0, 0), Position::new(1, 1, 1)),
                }],
            );
        env.class_member_params
            .entry("map".to_string())
            .or_default()
            .insert(
                "Get".to_string(),
                vec![crate::parser::Parameter {
                    modifiers: Vec::new(),
                    type_ref: TypeRef::Primitive("string".to_string()),
                    name: "key".to_string(),
                    name_span: Span::new(Position::new(1, 0, 0), Position::new(1, 1, 1)),
                    type_span: Span::new(Position::new(1, 0, 0), Position::new(1, 1, 1)),
                    default_value: None,
                    span: Span::new(Position::new(1, 0, 0), Position::new(1, 1, 1)),
                }],
            );
        env.class_member_types
            .entry("array".to_string())
            .or_default()
            .insert("Get".to_string(), TypeRef::Class("T".to_string()));
        env.class_member_types
            .entry("map".to_string())
            .or_default()
            .insert("Get".to_string(), TypeRef::Class("TValue".to_string()));
        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_global_environment(env);
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        let missing_count = errors
            .iter()
            .filter(|e| e.contains("Undefined member 'Missing' on type 'Item'"))
            .count();
        assert_eq!(missing_count, 2, "{:?}", errors);
        assert!(!errors.iter().any(|e| e.contains("Undefined member 'Ping'")), "{:?}", errors);
    }

    #[test]
    fn test_generic_index_element_types_are_inferred() {
        let code = r#"class Item {
    void Ping() {}
}
class T {
    void F(array<Item> items, map<string, Item> lookup, set<Item> unique) {
        items[0].Ping();
        lookup["k"].Ping();
        unique[0].Ping();
        items[0].Missing();
        lookup["k"].Missing();
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        let missing_count = errors
            .iter()
            .filter(|e| e.contains("Undefined member 'Missing' on type 'Item'"))
            .count();
        assert_eq!(missing_count, 2, "{:?}", errors);
        assert!(!errors.iter().any(|e| e.contains("Undefined member 'Ping'")), "{:?}", errors);
    }

    #[test]
    fn test_inventory_slots_engine_constants_are_allowed() {
        let code = r#"class InventorySlots {
    static const int INVALID;
}
class T {
    void F() {
        int a = InventorySlots.GLOVES;
        int b = InventorySlots.HEADGEAR;
        int c = InventorySlots.badLower;
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(
            !errors.iter().any(|e| e.contains("'GLOVES'")),
            "{:?}",
            errors
        );
        assert!(
            !errors.iter().any(|e| e.contains("'HEADGEAR'")),
            "{:?}",
            errors
        );
        assert!(
            errors.iter().any(|e| e.contains("Undefined member 'badLower'")),
            "lowercase member must still be flagged: {:?}",
            errors
        );
    }

    #[test]
    fn test_user_generic_class_template_substitution() {
        let code = r#"class Player {
    void Hit() {}
}
class Other {}
class Box<Class T> {
    T Value;
    T Get() { return Value; }
    array<ref T> Items;
    static bool Load(out T data) { return true; }
}
class Test {
    void F() {
        Box<Player> b;
        Player p = b.Get();
        b.Value.Hit();
        b.Items[0].Hit();
        p = b.Value;
        Box<Player>.Load(p);
        Other o;
        Box<Player>.Load(o);
        b.Value.Missing();
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(
            !errors.iter().any(|e| e.contains("Undefined member 'Hit'")),
            "generic member/field substitution failed: {:?}",
            errors
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Undefined member 'Missing' on type 'Player'")),
            "substituted field type must be validated: {:?}",
            errors
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Incompatible parameter 'data'")
                    && e.contains("expected 'Player'")
                    && e.contains("got 'Other'")),
            "static generic out parameter must substitute T: {:?}",
            errors
        );
        assert!(
            !errors
                .iter()
                .any(|e| e.contains("Incompatible parameter 'data'") && e.contains("got 'Player'")),
            "valid generic out call must not error: {:?}",
            errors
        );
    }

    #[test]
    fn test_auto_inference_from_initializer_and_out_parameter() {
        let code = r#"class Data {
    void Ping() {}
}
class Test {
    void Find(out Data d) {}
    void F() {
        auto fromInit = new Data;
        fromInit.Missing1();
        auto target;
        Find(target);
        target.Ping();
        target.Missing2();
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(
            errors.iter().any(|e| e.contains("Undefined member 'Missing1' on type 'Data'")),
            "auto initializer type must be inferred: {:?}",
            errors
        );
        assert!(
            errors.iter().any(|e| e.contains("Undefined member 'Missing2' on type 'Data'")),
            "auto type must be inferred from out parameter: {:?}",
            errors
        );
        assert!(!errors.iter().any(|e| e.contains("'Ping'")), "{:?}", errors);
    }

    #[test]
    fn test_layout_calls_validate_template_path_and_widget_names() {
        let widgets = HashMap::from([
            (
                "Root".to_string(),
                crate::layout::LayoutWidgetInfo {
                    name: "Root".to_string(),
                    line: 0,
                    start_col: 0,
                    end_col: 4,
                },
            ),
            (
                "Title".to_string(),
                crate::layout::LayoutWidgetInfo {
                    name: "Title".to_string(),
                    line: 1,
                    start_col: 0,
                    end_col: 5,
                },
            ),
        ]);
        let index = std::sync::Arc::new(crate::layout::LayoutIndex {
            files: vec![crate::layout::LayoutFileEntry {
                path: std::path::PathBuf::from("/ws/Mod/GUI/Menu.layout"),
                key: "/ws/mod/gui/menu.layout".to_string(),
                widgets,
                templates: Vec::new(),
            }],
            ..Default::default()
        });
        let code = r#"class Ui {
    Widget m_Root;
    string GetLayoutFile() {
        return "Mod/GUI/Menu.layout";
    }
    void Init() {
        m_Root = GetGame().GetWorkspace().CreateWidgets(GetLayoutFile());
        Widget ok = m_Root.FindAnyWidget("Title");
        Widget missing = m_Root.FindAnyWidget("Missing");
        GetGame().GetWorkspace().CreateWidgets("Mod/GUI/Absent.layout");
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_layout_index(index);
        let _ = analyzer.analyze(&program);
        let warnings = analyzer.get_warnings();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("Widget 'Missing' not found in layout 'menu.layout'")),
            "{:?}",
            warnings
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("Layout file 'Mod/GUI/Absent.layout' not found")),
            "{:?}",
            warnings
        );
        assert!(
            !warnings.iter().any(|w| w.contains("Widget 'Title'")),
            "{:?}",
            warnings
        );
        let refs = analyzer.get_widget_refs();
        assert!(
            refs.iter().any(|r| r.kind == WidgetRefKind::LayoutPath
                && r.value == "Mod/GUI/Absent.layout"),
            "{:?}",
            refs
        );
        assert!(
            refs.iter().any(|r| r.kind == WidgetRefKind::WidgetName
                && r.value == "Title"
                && r.layout.as_deref() == Some("/ws/mod/gui/menu.layout")),
            "{:?}",
            refs
        );
        assert!(
            refs.iter().any(|r| r.kind == WidgetRefKind::WidgetName
                && r.value == "Missing"),
            "{:?}",
            refs
        );
    }

    #[test]
    fn test_class_castto_out_param_accepts_subtype_and_invalid_out_rejected() {
        let code = r#"class Class {
    static bool CastTo(out Class to, Class from) { return true; }
}
class eAIBase {}
class ItemBase {}
class Player {}
class Test {
    void OutInt(out int v) {}
    void OutPlayer(out Player p) {}
    void F(eAIBase ai, ItemBase item, int n, string s) {
        Class.CastTo(ai, item);
        OutInt(s);
        OutPlayer(ai);
    }
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        let _ = analyzer.analyze(&program);
        let errors = analyzer.get_errors();
        assert!(
            !errors.iter().any(|e| e.contains("Incompatible parameter") && e.contains("'to'")),
            "Class.CastTo(out Class, Class) must accept class-derived variables: {:?}",
            errors
        );
        assert!(
            errors.iter().any(|e| e.contains("Incompatible parameter") && e.contains("'v'")),
            "out int with a string variable must still be rejected: {:?}",
            errors
        );
        assert!(
            errors.iter().any(|e| e.contains("Incompatible parameter") && e.contains("'p'")),
            "out Player with an unrelated class must still be rejected: {:?}",
            errors
        );
    }

    #[test]
    fn test_percent_int_operands_valid() {
        let errors = analyze_errors("void Test() { int ia = 5; int ib = 2; int r = ia % ib; }");
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_percent_bool_operands_valid() {
        let errors = analyze_errors(
            "void Test() { int ib = 2; bool ba = true; bool bb = false; bool r1 = ba % ib; bool r2 = ba % bb; }",
        );
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_percent_valid_operand_in_float_assignment_repro() {
        let errors = analyze_errors(
            "void Test() {\n    int ia = 5;\n    int ib = 2;\n    float phase = 0.0;\n    phase = ia % ib;\n}",
        );
        let percent_errors: Vec<_> = errors
            .iter()
            .filter(|e| e.contains("Unknown operator '%'"))
            .collect();
        assert_eq!(percent_errors.len(), 1, "{:?}", errors);
        assert!(
            percent_errors[0].contains("Math.ModFloat(x, y)"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_percent_valid_operand_in_float_initializer_flagged() {
        let errors =
            analyze_errors("void Test() { int ia = 5; int ib = 2; float r = ia % ib; }");
        let percent_errors: Vec<_> = errors
            .iter()
            .filter(|e| e.contains("Unknown operator '%'"))
            .collect();
        assert_eq!(percent_errors.len(), 1, "{:?}", errors);
        assert!(
            percent_errors[0].contains("Math.ModFloat(x, y)"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_percent_valid_operand_in_float_field_initializer_flagged() {
        let errors = analyze_errors("class T { float f = 7 % 3; }");
        let percent_errors: Vec<_> = errors
            .iter()
            .filter(|e| e.contains("Unknown operator '%'"))
            .collect();
        assert_eq!(percent_errors.len(), 1, "{:?}", errors);
        assert!(
            percent_errors[0].contains("Math.ModFloat(x, y)"),
            "{:?}",
            errors
        );

        let errors = analyze_errors("class T { int f = 7 % 3; }");
        assert!(
            !errors.iter().any(|e| e.contains("Unknown operator '%'")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_percent_valid_operand_in_float_return_flagged() {
        let errors = analyze_errors("float F(int ia, int ib) { return ia % ib; }");
        let percent_errors: Vec<_> = errors
            .iter()
            .filter(|e| e.contains("Unknown operator '%'"))
            .collect();
        assert_eq!(percent_errors.len(), 1, "{:?}", errors);
        assert!(
            percent_errors[0].contains("Math.ModFloat(x, y)"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_percent_valid_operand_in_float_argument_flagged() {
        let errors = analyze_errors(
            "void G(float v) {}\nvoid F(int ia, int ib) { G(ia % ib); }",
        );
        let percent_errors: Vec<_> = errors
            .iter()
            .filter(|e| e.contains("Unknown operator '%'"))
            .collect();
        assert_eq!(percent_errors.len(), 1, "{:?}", errors);
        assert!(
            percent_errors[0].contains("Math.ModFloat(x, y)"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_percent_float_operands_flagged_once() {
        let cases = [
            "int r = ia % fb;",
            "float r = fa % ib;",
            "float r = fa % fb;",
        ];
        for stmt in cases {
            let code = format!(
                "void Test(int ia, int ib, float fa, float fb) {{ {} }}",
                stmt
            );
            let errors = analyze_errors(&code);
            let percent_errors: Vec<_> = errors
                .iter()
                .filter(|e| e.contains("Unknown operator '%'"))
                .collect();
            assert_eq!(
                percent_errors.len(),
                1,
                "stmt: {}\nerrors: {:?}",
                stmt,
                errors
            );
            assert!(
                percent_errors[0].contains("Math.ModFloat(x, y)"),
                "stmt: {}\nerrors: {:?}",
                stmt,
                errors
            );
            assert!(
                percent_errors[0].contains("does not support float operands")
                    && !percent_errors[0].contains("float context"),
                "stmt: {}\nerrors: {:?}",
                stmt,
                errors
            );
        }
    }

    #[test]
    fn test_percent_string_vector_operands_flagged() {
        let cases = ["int r = ia % sb;", "int r = ia % vb;"];
        for stmt in cases {
            let code = format!(
                "void Test(int ia, string sb, vector vb) {{ {} }}",
                stmt
            );
            let errors = analyze_errors(&code);
            let percent_errors: Vec<_> = errors
                .iter()
                .filter(|e| e.contains("Unknown operator '%'"))
                .collect();
            assert_eq!(
                percent_errors.len(),
                1,
                "stmt: {}\nerrors: {:?}",
                stmt,
                errors
            );
            assert!(
                percent_errors[0].contains("only supported for int/bool operands"),
                "stmt: {}\nerrors: {:?}",
                stmt,
                errors
            );
        }
    }

    #[test]
    fn test_percent_unknown_operand_not_flagged() {
        let cases = [
            "void Test(int ia) { int r = ia % unknownVar; }",
            "void Test(int ia) { int r = unknownVar % ia; }",
        ];
        for code in cases {
            let errors = analyze_errors(code);
            assert!(
                !errors.iter().any(|e| e.contains("Unknown operator '%'")),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_percent_cast_in_float_context_not_flagged() {
        let errors =
            analyze_errors("void Test(int ia, int ib) { float r = (float)(ia % ib); }");
        assert!(
            !errors.iter().any(|e| e.contains("Unknown operator '%'")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_percent_bool_operand_in_float_context_flagged() {
        let errors = analyze_errors("void Test(int ib, bool ba) { float r = ba % ib; }");
        let percent_errors: Vec<_> = errors
            .iter()
            .filter(|e| e.contains("Unknown operator '%'"))
            .collect();
        assert_eq!(percent_errors.len(), 1, "{:?}", errors);
        assert!(
            percent_errors[0].contains("Math.ModFloat(x, y)"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_percent_errors_respect_suppress_undefined() {
        let code =
            "void Test(int ia, int ib) { float r = ia % ib; float f = ia % ib; }";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let mut analyzer = SemanticAnalyzer::new();
        analyzer.set_suppress_undefined(true);
        let _ = analyzer.analyze(&program);
        assert!(
            !analyzer
                .get_errors()
                .iter()
                .any(|e| e.contains("Unknown operator '%'")),
            "{:?}",
            analyzer.get_errors()
        );
    }

    #[test]
    fn test_percent_assign_is_parse_error() {
        let code = "void Test() { int ia = 1; int ib = 2; ia %= ib; }";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let _ = parser.parse();
        assert!(
            !parser.get_errors().is_empty(),
            "expected parse error for '%='"
        );
    }

    #[test]
    fn test_vector_component_compound_assignment_flagged() {
        let ops = ["+=", "-=", "*=", "/=", "&=", "|=", "^=", "<<=", ">>="];
        for op in ops {
            let code = format!("void Test(vector v) {{ v[0] {} 1; }}", op);
            let errors = analyze_errors(&code);
            let expected = format!(
                "Operator '{}' not supported with array accessor [] (TODO)",
                op
            );
            assert_eq!(errors.len(), 1, "op: {}\nerrors: {:?}", op, errors);
            assert!(errors[0].contains(&expected), "op: {}\nerrors: {:?}", op, errors);
        }
    }

    #[test]
    fn test_vector_component_increment_decrement_flagged() {
        let cases = [
            ("v[0]++;", "Operator '++' is not supported on temporary values (TODO)"),
            ("v[0]--;", "Operator '--' is not supported on temporary values (TODO)"),
            ("++v[0];", "Operator '++' is not supported on temporary values (TODO)"),
            ("--v[0];", "Operator '--' is not supported on temporary values (TODO)"),
        ];
        for (stmt, expected) in cases {
            let code = format!("void Test(vector v) {{ {} }}", stmt);
            let errors = analyze_errors(&code);
            assert_eq!(errors.len(), 1, "stmt: {}\nerrors: {:?}", stmt, errors);
            assert!(
                errors[0].contains(expected),
                "stmt: {}\nerrors: {:?}",
                stmt,
                errors
            );
        }
    }

    #[test]
    fn test_vector_subscript_out_of_range_flagged() {
        let cases = [
            "float x = v[3];",
            "float x = v[-1];",
            "float x = v[100];",
        ];
        for stmt in cases {
            let code = format!("void Test(vector v) {{ {} }}", stmt);
            let errors = analyze_errors(&code);
            assert_eq!(errors.len(), 1, "stmt: {}\nerrors: {:?}", stmt, errors);
            assert!(
                errors[0].contains("Subscript out of range on variable v"),
                "stmt: {}\nerrors: {:?}",
                stmt,
                errors
            );
        }

        let errors = analyze_errors(
            "class TT { vector m_V; void F() { float x = this.m_V[3]; } }",
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Subscript out of range on vector index")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_vector_dynamic_index_not_flagged() {
        let errors = analyze_errors("void Test(vector v) { int i = 3; float f = v[i]; }");
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_vector_component_assignment_types() {
        let errors = analyze_errors("void Test(vector v) { v[0] = \"1 2 3\"; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Incompatible type in assignment")),
            "{:?}",
            errors
        );

        for stmt in ["v[0] = 5;", "v[0] = 5.5;", "v[0] = true;"] {
            let code = format!("void Test(vector v) {{ {} }}", stmt);
            let errors = analyze_errors(&code);
            assert!(errors.is_empty(), "stmt: {}\nerrors: {:?}", stmt, errors);
        }
    }

    #[test]
    fn test_vector_component_binary_ops_and_percent() {
        for stmt in [
            "float r = v[0] + v[1];",
            "bool r = v[0] < v[1];",
            "bool r = v[0] == v[1];",
        ] {
            let code = format!("void Test(vector v) {{ {} }}", stmt);
            let errors = analyze_errors(&code);
            assert!(errors.is_empty(), "stmt: {}\nerrors: {:?}", stmt, errors);
        }

        let errors = analyze_errors("void Test(vector v) { int r = v[0] % v[1]; }");
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains("Unknown operator '%'"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_array_index_compound_not_vector_flagged() {
        let errors = analyze_errors("void Test() { array<int> a; a[0] += 1; }");
        assert!(
            !errors
                .iter()
                .any(|e| e.contains("not supported with array accessor")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_vector_component_float_roundtrip_not_flagged() {
        let errors =
            analyze_errors("void Test(vector v) { float x; x = v[0]; x += 1; v[0] = x; }");
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_vector_component_typed_as_float() {
        let errors = analyze_errors("void Test(vector v) { float r = v[0] + 1.5; }");
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors("void Test(vector v) { float y = v[0]; }");
        assert!(errors.is_empty(), "{:?}", errors);

        // W5/K3 calibration: `v[0]` is valid only in a `float` context, not int.
        let errors = analyze_errors("void Test(vector v) { int r = v[2]; }");
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(errors[0].contains("vector component"), "{:?}", errors);
    }

    #[test]
    fn test_vector_typedef_alias_component_checks() {
        let errors = analyze_errors(
            "typedef vector VecAlias; void Test(VecAlias v) { float x = v[0]; v[0] += 1; }",
        );
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains("not supported with array accessor []"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_compound_assignment_int_lhs_valid() {
        let stmts = [
            "x += 2;",
            "x -= 1.5;",
            "x *= true;",
            "x /= 2;",
            "x &= 2.5;",
            "x |= 1;",
            "x ^= 1;",
            "x <<= 1;",
            "x >>= 1;",
        ];
        for stmt in stmts {
            let code = format!("void Test() {{ int x = 1; {} }}", stmt);
            let errors = analyze_errors(&code);
            assert!(errors.is_empty(), "stmt: {}\nerrors: {:?}", stmt, errors);
        }
    }

    #[test]
    fn test_compound_assignment_bool_lhs_valid() {
        let stmts = [
            "b += 1;",
            "b *= 2.5;",
            "b &= 1;",
            "b |= 1.5;",
            "b ^= 1;",
            "b <<= 1;",
            "b >>= 1;",
        ];
        for stmt in stmts {
            let code = format!("void Test() {{ bool b = true; {} }}", stmt);
            let errors = analyze_errors(&code);
            assert!(errors.is_empty(), "stmt: {}\nerrors: {:?}", stmt, errors);
        }
    }

    #[test]
    fn test_compound_assignment_float_lhs_valid() {
        let stmts = ["f += 1;", "f -= true;", "f *= 2.5;", "f /= 2;"];
        for stmt in stmts {
            let code = format!("void Test() {{ float f = 1.0; {} }}", stmt);
            let errors = analyze_errors(&code);
            assert!(errors.is_empty(), "stmt: {}\nerrors: {:?}", stmt, errors);
        }
    }

    #[test]
    fn test_compound_assignment_vector_string_valid() {
        let errors = analyze_errors(
            "void Test() { vector v = \"1 2 3\"; vector w = \"4 5 6\"; v += w; v -= w; }",
        );
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors("void Test() { string s = \"a\"; s += \"b\"; }");
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_compound_assignment_incompatible_types_flagged() {
        let cases = [
            "vector v; v += 1;",
            "vector v; v += \"s\";",
            "vector v; v *= 2;",
            "string s; s += 1;",
            "string s; s *= 2;",
            "int x; vector v; x += v;",
            "float f; vector v; f += v;",
            "bool b; b += \"s\";",
        ];
        for body in cases {
            let code = format!("void Test() {{ {} }}", body);
            let errors = analyze_errors(&code);
            assert_eq!(errors.len(), 1, "body: {}\nerrors: {:?}", body, errors);
            assert!(
                errors[0].contains("Incompatible")
                    && errors[0].contains("compound assignment"),
                "body: {}\nerrors: {:?}",
                body,
                errors
            );
        }
    }

    #[test]
    fn test_compound_assignment_ice_cases_flagged() {
        for op in ["&=", "|=", "^=", "<<=", ">>="] {
            let code = format!("void Test() {{ float f = 1.0; f {} 1; }}", op);
            let errors = analyze_errors(&code);
            assert_eq!(errors.len(), 1, "op: {}\nerrors: {:?}", op, errors);
            assert!(
                errors[0].contains("Internal compiler error"),
                "op: {}\nerrors: {:?}",
                op,
                errors
            );
        }

        for body in ["vector v; v *= v;", "string s; s *= s;"] {
            let code = format!("void Test() {{ {} }}", body);
            let errors = analyze_errors(&code);
            assert_eq!(errors.len(), 1, "body: {}\nerrors: {:?}", body, errors);
            assert!(
                errors[0].contains("Internal compiler error"),
                "body: {}\nerrors: {:?}",
                body,
                errors
            );
        }

        let errors = analyze_errors("void Test() { float f; vector v; f &= v; }");
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains("Incompatible")
                && !errors[0].contains("Internal compiler error"),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test() { vector v; v *= 1; }");
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains("Incompatible")
                && !errors[0].contains("Internal compiler error"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_compound_assignment_vector_accessor_w2_priority_no_duplicate() {
        for stmt in ["v[0] += 1;", "v[0] &= 1;"] {
            let code = format!("void Test(vector v) {{ {} }}", stmt);
            let errors = analyze_errors(&code);
            assert_eq!(errors.len(), 1, "stmt: {}\nerrors: {:?}", stmt, errors);
            assert!(
                errors[0].contains("not supported with array accessor []")
                    && !errors[0].contains("Internal compiler error"),
                "stmt: {}\nerrors: {:?}",
                stmt,
                errors
            );
        }
    }

    #[test]
    fn test_compound_assignment_array_index_valid() {
        let errors = analyze_errors("void Test() { array<int> a; a[0] += 1; }");
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_compound_assignment_unknown_types_not_flagged() {
        let cases = [
            "void F() { unknownVar += 1; }",
            "void F() { int x; x += unknownVar; }",
        ];
        for code in cases {
            let errors = analyze_errors(code);
            assert!(
                !errors
                    .iter()
                    .any(|e| e.contains("Incompatible")
                        || e.contains("Internal compiler error")),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_unary_minus_string_flagged() {
        let errors = analyze_errors("void Test(string sa) { string r = -sa; }");
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(errors[0].contains("Bad type"), "{:?}", errors);

        let cases = [
            "void Test(bool b) { bool r = -b; }",
            "void Test(int i) { int r = -i; }",
            "void Test(float f) { float r = -f; }",
            "void Test(vector v) { vector r = -v; }",
        ];
        for code in cases {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }

        let errors = analyze_errors("void Test() { int r = -unknownVar; }");
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_tilde_context_errors() {
        let cases = [
            (
                "void Test(float fa) { float r = ~fa; }",
                "'~' : illegal on operands of type 'float'",
            ),
            (
                "void Test(int ia) { float r = ~ia; }",
                "'~' : illegal on operands of type 'float'",
            ),
            (
                "void Test(vector va) { vector r = ~va; }",
                "'~' : illegal on operands of type 'vector'",
            ),
            (
                "void Test(string sa) { string r = ~sa; }",
                "'~' : illegal on operands of type 'string'",
            ),
            (
                "void Test(float fa) { float f; f = ~fa; }",
                "'~' : illegal on operands of type 'float'",
            ),
            (
                "float F(float fa) { return ~fa; }",
                "'~' : illegal on operands of type 'float'",
            ),
            (
                "void G(float v) {} void Test(float fa) { G(~fa); }",
                "'~' : illegal on operands of type 'float'",
            ),
            (
                "class T { float f = ~1.5; }",
                "'~' : illegal on operands of type 'float'",
            ),
            (
                "void Test(float fa) { float r = (~fa); }",
                "'~' : illegal on operands of type 'float'",
            ),
        ];
        for (code, expected) in cases {
            let errors = analyze_errors(code);
            assert_eq!(errors.len(), 1, "code: {}\nerrors: {:?}", code, errors);
            assert!(
                errors[0].contains(expected),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_tilde_context_not_flagged() {
        let cases = [
            "void Test(float fa) { int r = ~fa; }",
            "void Test(vector va) { bool r = ~va; }",
            "void Test(int ia) { bool r = ~ia; }",
            "void Test(float fa) { float r = (float)~fa; }",
            "void Test(float fa) { float r = ~fa + 1.0; }",
            "void Test() { float r = ~unknownVar; }",
        ];
        for code in cases {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
    }

    #[test]
    fn test_unary_plus_is_parse_error() {
        let code = "void F() { int ia = 5; int r = +ia; }";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let _ = parser.parse();
        assert!(
            !parser.get_errors().is_empty(),
            "expected parse error for unary '+'"
        );
    }

    #[test]
    fn test_increment_decrement_string_vector_contexts() {
        let valid = [
            "string sa = \"a\"; string r = sa++;",
            "string sa = \"a\"; string r = ++sa;",
            "vector va = \"1 2 3\"; vector r = va--;",
            "vector va = \"1 2 3\"; vector r = ++va;",
        ];
        for body in valid {
            let code = format!("void Test() {{ {} }}", body);
            let errors = analyze_errors(&code);
            assert!(
                errors.is_empty(),
                "body: {}\nerrors: {:?}",
                body,
                errors
            );
        }

        let invalid = [
            "string sa = \"a\"; int r = sa++;",
            "string sa = \"a\"; float r = sa--;",
            "string sa = \"a\"; vector r = sa++;",
            "vector va = \"1 2 3\"; int r = va++;",
        ];
        for body in invalid {
            let code = format!("void Test() {{ {} }}", body);
            let errors = analyze_errors(&code);
            assert!(
                errors
                    .iter()
                    .any(|e| e.contains("Incompatible type: cannot initialize")),
                "body: {}\nerrors: {:?}",
                body,
                errors
            );
        }
    }

    #[test]
    fn test_w5_bool_arithmetic_and_string_context() {
        let ok = [
            "void Test() { int x = true + 1; }",
            "void Test() { float f = true + 1.5; }",
            "void Test() { bool b = true + true; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
        let errors = analyze_errors("void Test() { string s = true + 1; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Incompatible type: cannot initialize 'string' with 'int'")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_w5_logical_operators_context() {
        let ok = [
            "void Test(vector va, vector vb) { int r = va && vb; }",
            "void Test(int ia, string sa) { bool r = sa || ia; }",
            "void Test(int ia, string sa) { int r = sa || ia; }",
            "void Test(vector va) { bool r = !va; }",
            "void Test(string sa) { float r = !sa; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
        let bad = [
            "void Test(int ia, int ib) { vector r = ia && ib; }",
            "void Test(int ia, int ib) { string r = ia == ib; }",
            "void Test(string sa) { string s = !sa; }",
            "void Test(vector va) { vector r = !va; }",
        ];
        for code in bad {
            let errors = analyze_errors(code);
            assert_eq!(errors.len(), 1, "code: {}\nerrors: {:?}", code, errors);
            assert!(
                errors[0].contains("Can't condition to non numeric type"),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_w5_comparisons() {
        let ok = [
            "void Test(vector va, vector vb) { bool r = va < vb; }",
            "void Test(int ia, bool ba) { int r = ia == ba; }",
            "void Test(bool ba, float fb) { bool r = ba < fb; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
        let bad = [
            "void Test(vector va, int ia) { bool r = va == ia; }",
            "void Test(string sa, int ia) { bool r = sa == ia; }",
            "void Test(vector va, bool ba) { bool r = va < ba; }",
            "void Test(string sa, int ia) { bool r = sa < ia; }",
        ];
        for code in bad {
            let errors = analyze_errors(code);
            assert_eq!(errors.len(), 1, "code: {}\nerrors: {:?}", code, errors);
            assert!(
                errors[0].contains("Incompatible comparison"),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_w5_bitwise() {
        let ok = [
            "void Test(int ia, bool ba) { int r = ia & ba; }",
            "void Test(bool ba, int ib) { bool r = ba << ib; }",
            "void Test(int ia, int ib) { vector r = ia & ib; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
        let errors = analyze_errors("void Test(int ia, float fa) { int r = ia & fa; }");
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains(
                "Unknown operator '&': only int/bool operands are supported"
            ),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test(float fa, int ia) { int r = fa | ia; }");
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains(
                "Unknown operator '|': only int/bool operands are supported"
            ),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test(int ia, int ib) { float r = ia & ib; }");
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains(
                "Unknown operator '&': engine compiler rejects '&' in float context"
            ),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test(int ia, int ib) { string r = ia & ib; }");
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains("Incompatible type: cannot initialize 'string' with 'int'"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_w5_arithmetic_operands_and_context() {
        let ok = [
            "void Test(int ia, int ib) { vector r = ia + ib; }",
            "void Test(int ia, float fb) { float r = ia * fb; }",
            "void Test(bool ba, int ib) { vector r = ba + ib; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }

        let errors = analyze_errors("void Test(int ia, int ib) { string r = ia + ib; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Incompatible type: cannot initialize 'string' with 'int'")),
            "{:?}",
            errors
        );

        let bad_ops = [
            (
                "void Test(vector va, int ib) { vector r = va + ib; }",
                "Incompatible operands for '+'",
            ),
            (
                "void Test(vector va, bool bb) { vector r = va * bb; }",
                "Incompatible operands for '*'",
            ),
            (
                "void Test(vector va, vector vb) { vector r = va / vb; }",
                "Incompatible operands for '/'",
            ),
            (
                "void Test(string sa) { string r = sa - \"x\"; }",
                "Incompatible operands for '-'",
            ),
            (
                "void Test(int ia, string sa) { int r = ia + sa; }",
                "Incompatible operands for '+'",
            ),
        ];
        for (code, expected) in bad_ops {
            let errors = analyze_errors(code);
            assert_eq!(errors.len(), 1, "code: {}\nerrors: {:?}", code, errors);
            assert!(
                errors[0].contains(expected),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_w5_string_plus_contexts() {
        let ok = [
            "void Test(string sa, int ib) { string r = sa + ib; }",
            "void Test(string sa, float fb) { string r = sa + fb; }",
            "void Test(string sa, bool bb) { string r = sa + bb; }",
            "void Test(string sa, vector vb) { string r = sa + vb; }",
            "void Test(string sa, vector vb) { vector r = sa + vb; }",
            "void Test(string sa, string sb) { vector r = sa + sb; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
        let bad = [
            (
                "void Test(string sa, int ib) { int r = sa + ib; }",
                "Incompatible type: cannot initialize 'int' with 'string'",
            ),
            (
                "void Test(string sa, int ib) { float r = sa + ib; }",
                "Incompatible type: cannot initialize 'float' with 'string'",
            ),
            (
                "void Test(string sa, int ib) { bool r = sa + ib; }",
                "Incompatible type: cannot initialize 'bool' with 'string'",
            ),
        ];
        for (code, expected) in bad {
            let errors = analyze_errors(code);
            assert!(
                errors.iter().any(|e| e.contains(expected)),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_w5_vector_arithmetic_contexts() {
        let ok = [
            "void Test(vector va, vector vb) { int r = va + vb; }",
            "void Test(vector va, vector vb) { bool r = va - vb; }",
            "void Test(vector va, vector vb) { vector r = va + vb; }",
            "void Test() { vector va = \"1 2 3\"; vector r = va + \"7 8 9\"; }",
            "void Test() { vector va = \"1 2 3\"; vector r = va - \"7 8 9\"; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
        let bad = [
            (
                "void Test(vector va, vector vb) { float r = va + vb; }",
                "Incompatible type: cannot initialize 'float' with 'vector'",
            ),
            (
                "void Test(vector va, vector vb) { string r = va - vb; }",
                "Incompatible type: cannot initialize 'string' with 'vector'",
            ),
            (
                "void Test() { vector va = \"1 2 3\"; int r = va + \"7 8 9\"; }",
                "Incompatible type: cannot initialize 'int' with 'vector'",
            ),
        ];
        for (code, expected) in bad {
            let errors = analyze_errors(code);
            assert!(
                errors.iter().any(|e| e.contains(expected)),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_w5_vector_mul_rules() {
        let ok = [
            "void Test(vector va, vector vb) { float r = va * vb; }",
            "void Test(vector va, vector vb) { int r = va * vb; }",
            "void Test(vector va, vector vb) { bool r = va * vb; }",
            "void Test(vector va, vector vb) { vector r = va * vb; }",
            "void Test(vector va, float fb) { int r = va * fb; }",
            "void Test(vector va, float fb) { bool r = va * fb; }",
            "void Test(vector va, float fb) { vector r = va * fb; }",
            "void Test(float fa, vector vb) { int r = fa * vb; }",
            "void Test(vector va) { vector r = va * 7; }",
            "void Test(vector va) { int r = 7 * va; }",
            "void Test(vector va) { bool r = va * 7; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
        let bad_ctx = [
            (
                "void Test(vector va, vector vb) { string r = va * vb; }",
                "Incompatible type: cannot initialize 'string' with 'vector'",
            ),
            (
                "void Test(vector va, float fb) { float r = va * fb; }",
                "Incompatible type: cannot initialize 'float' with 'vector'",
            ),
            (
                "void Test(float fa, vector vb) { float r = fa * vb; }",
                "Incompatible type: cannot initialize 'float' with 'vector'",
            ),
            (
                "void Test(vector va) { float r = va * 7; }",
                "Incompatible type: cannot initialize 'float' with 'vector'",
            ),
            (
                "void Test(vector va) { string r = 7 * va; }",
                "Incompatible type: cannot initialize 'string' with 'vector'",
            ),
        ];
        for (code, expected) in bad_ctx {
            let errors = analyze_errors(code);
            assert!(
                errors.iter().any(|e| e.contains(expected)),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
        for code in [
            "void Test(vector va, int ib) { vector r = va * ib; }",
            "void Test(vector va, int ib) { vector r = ib * va; }",
        ] {
            let errors = analyze_errors(code);
            assert_eq!(errors.len(), 1, "code: {}\nerrors: {:?}", code, errors);
            assert!(
                errors[0].contains("Incompatible operands for '*'"),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_w5_percent_vector_and_string_contexts() {
        let errors = analyze_errors("void Test(int ia, int ib) { vector r = ia % ib; }");
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors("void Test(int ia, int ib) { string r = ia % ib; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Incompatible type: cannot initialize 'string' with 'int'")),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test(int ia, int ib) { float r = ia % ib; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Unknown operator '%'")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_w5_tilde_all_primitive_contexts() {
        let ok = [
            "void Test(int ia) { int r = ~ia; }",
            "void Test(int ia) { bool r = ~ia; }",
            "void Test(float fa) { int r = ~fa; }",
            "void Test(bool ba) { bool r = ~ba; }",
            "void Test() { float r = ~unknownVar; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
        let bad = [
            ("void Test(int ia) { float r = ~ia; }", "float"),
            ("void Test(int ia) { vector r = ~ia; }", "vector"),
            ("void Test(int ia) { string r = ~ia; }", "string"),
            ("void Test(vector va) { vector r = ~va; }", "vector"),
            ("void Test(float fa) { string r = ~fa; }", "string"),
        ];
        for (code, ctx) in bad {
            let errors = analyze_errors(code);
            assert_eq!(errors.len(), 1, "code: {}\nerrors: {:?}", code, errors);
            let expected =
                format!("'~' : illegal on operands of type '{}'", ctx);
            assert!(
                errors[0].contains(&expected),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_w5_vector_component_contexts() {
        let errors = analyze_errors("void Test(vector v) { float r = v[0]; }");
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors("void Test(vector v) { float r = v[0] + v[1]; }");
        assert!(errors.is_empty(), "{:?}", errors);
        let errors = analyze_errors("void Test(vector v) { int r = v[0] + v[1]; }");
        assert!(errors.is_empty(), "{:?}", errors);

        for ctx in ["int", "bool", "vector", "string"] {
            let code = format!("void Test(vector v) {{ {} r = v[0]; }}", ctx);
            let errors = analyze_errors(&code);
            assert_eq!(errors.len(), 1, "ctx: {}\nerrors: {:?}", ctx, errors);
            assert!(
                errors[0].contains(
                    "Incompatible parameter: vector component can only be used in a 'float' context"
                ),
                "ctx: {}\nerrors: {:?}",
                ctx,
                errors
            );
        }
    }

    #[test]
    fn test_w5_context_points_all() {
        let errors = analyze_errors("class T { vector f = 1 + 2; }");
        assert!(errors.is_empty(), "{:?}", errors);
        let errors = analyze_errors("class T { string f = 1 + 2; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Incompatible type: cannot initialize 'string' with 'int'")),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test() { vector r = 1 + 2; }");
        assert!(errors.is_empty(), "{:?}", errors);
        let errors = analyze_errors("void Test() { string r = 1 + 2; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Incompatible type: cannot initialize 'string' with 'int'")),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test() { vector r; r = 1 + 2; }");
        assert!(errors.is_empty(), "{:?}", errors);
        let errors = analyze_errors("void Test() { string r; r = 1 + 2; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Incompatible type in assignment")),
            "{:?}",
            errors
        );

        let errors = analyze_errors("vector F() { return 1 + 2; }");
        assert!(errors.is_empty(), "{:?}", errors);
        let errors = analyze_errors(
            "vector F(int ia, int ib) { return ia == ib; }",
        );
        assert!(
            errors.iter().any(|e| e.contains("Can't condition to non numeric type")),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void G(vector v) {} void Test() { G(1 + 2); }");
        assert!(errors.is_empty(), "{:?}", errors);
        let errors = analyze_errors(
            "void G(vector v) {} void Test(int ia, int ib) { G(ia == ib); }",
        );
        assert!(
            errors.iter().any(|e| e.contains("Can't condition to non numeric type")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_w5_simple_assign_k2_matrix() {
        let cases = [
            ("int", "7", true),
            ("int", "7.5", true),
            ("int", "true", true),
            ("int", "va", false),
            ("int", "sb", false),
            ("float", "7", true),
            ("float", "true", true),
            ("float", "va", false),
            ("bool", "2.5", true),
            ("bool", "va", false),
            ("vector", "va", true),
            ("vector", "7", false),
            ("vector", "true", false),
            ("vector", "sb", false),
            ("string", "sb", true),
            ("string", "7", false),
            ("string", "va", false),
        ];
        for (lhs, rhs, ok) in cases {
            let init_val = match lhs {
                "int" => "1",
                "float" => "1.0",
                "bool" => "true",
                "vector" => "va",
                "string" => "sb",
                _ => unreachable!(),
            };
            let codes = [
                format!(
                    "void Test(vector va, string sb) {{ {} res = {}; }}",
                    lhs, rhs
                ),
                format!(
                    "void Test(vector va, string sb) {{ {} res; res = {}; }}",
                    lhs, rhs
                ),
                format!(
                    "void Test(vector va, string sb) {{ {} res = {}; res = {}; }}",
                    lhs, init_val, rhs
                ),
            ];
            for code in codes {
                let errors = analyze_errors(&code);
                if ok {
                    assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
                } else {
                    assert!(
                        errors.iter().any(|e| {
                            e.contains("Incompatible type: cannot initialize")
                                || e.contains("Incompatible type in assignment")
                        }),
                        "code: {}\nerrors: {:?}",
                        code,
                        errors
                    );
                }
            }
        }
    }

    #[test]
    fn test_w5_unary_minus_and_incdec_contexts() {
        let ok = [
            "void Test(int ia) { int r = -ia; }",
            "void Test(int ia) { bool r = -ia; }",
            "void Test(int ia) { float r = -ia; }",
            "void Test(bool ba) { bool r = -ba; }",
            "void Test(float fa) { int r = -fa; }",
            "void Test(vector va) { vector r = -va; }",
            "void Test(int ia) { int r = ia++; }",
            "void Test(int ia) { float r = ++ia; }",
            "void Test(int ia) { bool r = ia--; }",
            "void Test(float fa) { int r = fa++; }",
            "void Test(bool ba) { bool r = ++ba; }",
            "void Test(vector va) { vector r = va++; }",
            "void Test(string sa) { string r = sa++; }",
        ];
        for code in ok {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
        let bad = [
            "void Test(int ia) { vector r = -ia; }",
            "void Test(vector va) { int r = -va; }",
            "void Test(vector va) { float r = -va; }",
            "void Test(int ia) { vector r = ia++; }",
            "void Test(vector va) { int r = va--; }",
        ];
        for code in bad {
            let errors = analyze_errors(code);
            assert!(
                errors
                    .iter()
                    .any(|e| e.contains("Incompatible type: cannot initialize")),
                "code: {}\nerrors: {:?}",
                code,
                errors
            );
        }
    }

    #[test]
    fn test_c_array_of_vectors_is_not_scalar_vector() {
        let errors = analyze_errors(
            "void Test(vector pos) { vector transform[4]; transform[3] = pos; }",
        );
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors(
            "class vector { static float Dot(vector v1, vector v2) { return 0.0; } }\nvoid Test() { vector mat[3]; vector d; float x = vector.Dot(mat[0], d); }",
        );
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors(
            "void Test() { vector transform[4]; vector a = transform[0]; vector b = transform[0] + transform[1]; }",
        );
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_array_template_and_float_array_indexing() {
        let errors = analyze_errors("void Test() { array<vector> vv; vector x = vv[0]; }");
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors("void Test() { float arr[4]; arr[0] = 1.0; }");
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_scalar_vector_component_rules_still_apply() {
        let errors = analyze_errors("void Test(vector v) { float x = v[3]; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Subscript out of range")),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test(vector v) { int r = v[0]; }");
        assert!(
            errors.iter().any(|e| e.contains("vector component")),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test(vector v) { v[0] += 1; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("not supported with array accessor")),
            "{:?}",
            errors
        );

        let errors = analyze_errors("void Test(vector v) { v[0] = \"1 2 3\"; }");
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Incompatible type in assignment")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_compound_assignment_non_plain_lvalue_skipped() {
        let cases = [
            "void Test() { array<float> a; a[0] &= 1; }",
            "void Test(vector b) { array<vector> a; a[0] *= b; }",
            "void Test() { map<string, float> m; m[\"k\"] &= 1; }",
        ];
        for code in cases {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
    }

    #[test]
    fn test_operator_rules_resolve_typedef_aliases() {
        let errors = analyze_errors(
            "typedef float F; void Test(int ia, int ib) { F r = ia % ib; }",
        );
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains("Unknown operator '%'")
                && errors[0].contains("float context"),
            "{:?}",
            errors
        );

        let errors = analyze_errors(
            "typedef int TInt; void Test(TInt ia, TInt ib) { int r = ia % ib; TInt x = ia & ib; }",
        );
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors(
            "typedef float F; void Test(F fa, int ia) { int r = fa + ia; }",
        );
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors(
            "typedef float F; void Test(F fa) { float r = ~fa; }",
        );
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains("'~' : illegal on operands of type 'float'"),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_operator_rules_ignore_non_primitives() {
        let cases = [
            "class Obj {} void Test(Obj obj) { int r = obj % 2; }",
            "class Obj {} void Test(Obj obj) { bool r = obj == null; }",
            "void Test() { int r = null + 1; }",
        ];
        for code in cases {
            let errors = analyze_errors(code);
            assert!(errors.is_empty(), "code: {}\nerrors: {:?}", code, errors);
        }
    }

    #[test]
    fn test_vector_component_context_points() {
        let cases = [
            (
                "field",
                "class T { vector v; int r = v[0]; }",
            ),
            (
                "assignment",
                "void Test(vector v) { int r; r = v[0]; }",
            ),
            ("return", "int F(vector v) { return v[0]; }"),
            (
                "argument",
                "void G(int x) {} void Test(vector v) { G(v[0]); }",
            ),
        ];
        for (name, code) in cases {
            let errors = analyze_errors(code);
            assert_eq!(
                errors.len(),
                1,
                "{}: {}\nerrors: {:?}",
                name,
                code,
                errors
            );
            assert!(
                errors[0].contains("vector component"),
                "{}: {}\nerrors: {:?}",
                name,
                code,
                errors
            );
        }
    }

    #[test]
    fn test_modded_super_with_constructor_uses_origin_class() {
        // Repro: constructor named like the class shadows the class symbol in
        // `symbol_table.lookup(current)`; `super` must still resolve to the
        // origin class (modded without explicit extends), not to its parent.
        let code = r#"
modded class PlayerBase
{
    void PlayerBase() {}
    void OnUnconsciousStop(int id) {}
    override void F(int id)
    {
        super.OnUnconsciousStop(id);
    }
}
"#;
        let errors = analyze_errors(code);
        assert!(
            errors.iter().all(|e| !e.contains("Undefined member")),
            "unexpected member error: {:?}",
            errors
        );
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_modded_super_without_constructor_no_regression() {
        let code = r#"
modded class PlayerBase
{
    void OnUnconsciousStop(int id) {}
    void F(int id)
    {
        super.OnUnconsciousStop(id);
    }
}
"#;
        let errors = analyze_errors(code);
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors(
            "modded class X { void M() {} void F() { super.M(); } }",
        );
        assert!(errors.is_empty(), "{:?}", errors);
    }

    #[test]
    fn test_modded_super_missing_member_reported_on_parent() {
        let errors = analyze_errors(
            "class Base { void B() {} } class Y extends Base { void F() { super.M(); } }",
        );
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Undefined member 'M'") && e.contains("type 'Base'")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_normal_super_uses_parent_and_missing_reported() {
        let code = r#"
class Base { void B() {} }
class Child extends Base { void C() { super.B(); } }
"#;
        let errors = analyze_errors(code);
        assert!(errors.is_empty(), "{:?}", errors);

        let errors = analyze_errors(
            "class Base { void B() {} } class Child extends Base { void C() { super.Missing(); } }",
        );
        assert!(
            errors.iter().any(|e| e.contains("Undefined member 'Missing'")),
            "{:?}",
            errors
        );
    }

    #[test]
    fn test_modded_super_with_explicit_extends_targets_parent() {
        // `modded class X extends Y` (with constructor shadowing X) targets Y.
        let code = r#"
class Y { void P() {} }
modded class X extends Y
{
    void X() {}
    void F()
    {
        super.P();
    }
}
"#;
        let errors = analyze_errors(code);
        assert!(errors.is_empty(), "{:?}", errors);

        // P exists only on origin X, not on explicit parent Y: consistent with
        // index semantics (`super` in `modded class X extends Y` -> Y), error.
        let code = r#"
class Y {}
modded class X extends Y
{
    void X() {}
    void P() {}
    void F()
    {
        super.P();
    }
}
"#;
        let errors = analyze_errors(code);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("Undefined member 'P'") && e.contains("type 'Y'")),
            "{:?}",
            errors
        );
    }
}
