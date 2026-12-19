//! DayZ `.layout` GUI file parser and validator.
//!
//! `.layout` is a brace-delimited text format (not XML): one root widget,
//! attributes one per line, children in `{ ... }` blocks, optional
//! `ScriptParamsClass { ... }` blocks.
//!
//! This module is deliberately standalone (it does not use the Enforce
//! lexer/parser) and returns structured diagnostics with accurate 0-based
//! line/column positions for the LSP.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutSeverity {
    Error,
    Warning,
    #[allow(dead_code)]
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutDiagnostic {
    pub line: u32,
    pub start_col: u32,
    pub end_col: u32,
    pub severity: LayoutSeverity,
    pub message: String,
}

impl LayoutDiagnostic {
    fn new(
        line: usize,
        start_col: usize,
        end_col: usize,
        severity: LayoutSeverity,
        message: impl Into<String>,
    ) -> Self {
        LayoutDiagnostic {
            line: line as u32,
            start_col: start_col as u32,
            end_col: end_col.max(start_col + 1) as u32,
            severity,
            message: message.into(),
        }
    }
}

pub struct LayoutContext<'a> {
    /// Known style names collected from `.styles` files. When `None` (or empty),
    /// style references are not validated.
    pub style_names: Option<&'a HashSet<String>>,
    /// Lookup for `scriptclass "X"` → class exists in the symbol index.
    /// `None` disables the check (e.g. standalone layout validation).
    pub class_exists: Option<&'a dyn Fn(&str) -> bool>,
    /// `scriptclass` class name → names of fields with the `reference` modifier.
    /// `None` disables `ScriptParamsClass` parameter validation.
    pub reference_fields: Option<&'a dyn Fn(&str) -> HashSet<String>>,
}

pub fn validate_layout(text: &str, ctx: &LayoutContext<'_>) -> Vec<LayoutDiagnostic> {
    let mut diags = Vec::new();
    let tokens = tokenize(text, &mut diags);
    let parser = Parser {
        tokens,
        pos: 0,
        diags,
        style_names: ctx.style_names,
        class_exists: ctx.class_exists,
        reference_fields: ctx.reference_fields,
        total_lines: text.lines().count().max(1),
    };
    parser.parse_file()
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Word,
    Quoted,
    LBrace,
    RBrace,
}

#[derive(Debug, Clone)]
struct Tok {
    kind: TokKind,
    /// Decoded text for Quoted tokens; raw text for Word/braces.
    text: String,
    line: usize,
    start_col: usize,
    end_col: usize,
}

fn tokenize(text: &str, diags: &mut Vec<LayoutDiagnostic>) -> Vec<Tok> {
    let mut tokens = Vec::new();
    let mut in_block_comment = false;

    for (line_idx, line) in text.lines().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if in_block_comment {
                if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                    in_block_comment = false;
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }

            let c = chars[i];
            if c.is_whitespace() {
                i += 1;
                continue;
            }
            // Line comment.
            if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
                break;
            }
            // Block comment.
            if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
                in_block_comment = true;
                i += 2;
                continue;
            }
            if c == '{' || c == '}' {
                tokens.push(Tok {
                    kind: if c == '{' {
                        TokKind::LBrace
                    } else {
                        TokKind::RBrace
                    },
                    text: c.to_string(),
                    line: line_idx,
                    start_col: i,
                    end_col: i + 1,
                });
                i += 1;
                continue;
            }
            if c == '"' {
                let start = i;
                i += 1;
                let mut value = String::new();
                let mut closed = false;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch == '\\' && i + 1 < chars.len() {
                        value.push(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    if ch == '"' {
                        closed = true;
                        i += 1;
                        break;
                    }
                    value.push(ch);
                    i += 1;
                }
                if !closed {
                    diags.push(LayoutDiagnostic::new(
                        line_idx,
                        start,
                        chars.len(),
                        LayoutSeverity::Error,
                        "Unterminated string literal",
                    ));
                }
                tokens.push(Tok {
                    kind: TokKind::Quoted,
                    text: value,
                    line: line_idx,
                    start_col: start,
                    end_col: i,
                });
                continue;
            }

            // Bare word.
            let start = i;
            while i < chars.len() {
                let ch = chars[i];
                if ch.is_whitespace() || matches!(ch, '{' | '}' | '"') {
                    break;
                }
                if ch == '/' && i + 1 < chars.len() && matches!(chars[i + 1], '/' | '*') {
                    break;
                }
                i += 1;
            }
            if i == start {
                // Defensive: avoid an infinite loop on an unexpected char.
                i += 1;
                continue;
            }
            tokens.push(Tok {
                kind: TokKind::Word,
                text: chars[start..i].iter().collect(),
                line: line_idx,
                start_col: start,
                end_col: i,
            });
        }
    }

    if in_block_comment {
        diags.push(LayoutDiagnostic::new(
            text.lines().count().saturating_sub(1),
            0,
            1,
            LayoutSeverity::Error,
            "Unterminated block comment",
        ));
    }
    tokens
}

// ---------------------------------------------------------------------------
// AST + parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Attr {
    key: String,
    key_quoted: bool,
    key_line: usize,
    key_start: usize,
    key_end: usize,
    values: Vec<Tok>,
}

#[derive(Debug, Clone)]
struct Widget {
    class_name: String,
    class_quoted: bool,
    class_line: usize,
    class_start: usize,
    class_end: usize,
    header_name: Option<String>,
    attrs: Vec<Attr>,
    params_blocks: Vec<Vec<Attr>>,
    children: Vec<Widget>,
}

struct Parser<'a> {
    tokens: Vec<Tok>,
    pos: usize,
    diags: Vec<LayoutDiagnostic>,
    style_names: Option<&'a HashSet<String>>,
    class_exists: Option<&'a dyn Fn(&str) -> bool>,
    reference_fields: Option<&'a dyn Fn(&str) -> HashSet<String>>,
    total_lines: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let tok = self.tokens.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn error(&mut self, line: usize, start: usize, end: usize, msg: impl Into<String>) {
        self.diags
            .push(LayoutDiagnostic::new(line, start, end, LayoutSeverity::Error, msg));
    }

    fn parse_file(mut self) -> Vec<LayoutDiagnostic> {
        if self.tokens.is_empty() {
            self.error(0, 0, 1, "Layout must contain exactly one root widget (file is empty)");
            return self.diags;
        }

        // Skip/flag stray braces before the root widget.
        while let Some(tok) = self.peek() {
            if tok.kind == TokKind::RBrace {
                let tok = self.next().unwrap();
                self.error(tok.line, tok.start_col, tok.end_col, "Unexpected '}'");
            } else if tok.kind == TokKind::LBrace {
                let tok = self.next().unwrap();
                self.error(
                    tok.line,
                    tok.start_col,
                    tok.end_col,
                    "Unexpected '{' before the root widget",
                );
            } else {
                break;
            }
        }

        let mut roots = Vec::new();
        if let Some(tok) = self.peek() {
            let first_line = tok.line;
            if let Some(widget) = self.parse_widget() {
                roots.push(widget);
            }
            if let Some(tok) = self.peek() {
                if tok.kind == TokKind::RBrace {
                    let tok = self.next().unwrap();
                    self.error(tok.line, tok.start_col, tok.end_col, "Unexpected '}'");
                } else {
                    self.error(
                        tok.line,
                        tok.start_col,
                        tok.end_col,
                        format!(
                            "Multiple root widgets: second root at line {} (first root at line {})",
                            tok.line + 1,
                            first_line + 1
                        ),
                    );
                }
                // Skip trailing junk to avoid cascading errors.
                self.pos = self.tokens.len();
            }
        }

        let mut validator = Validator {
            diags: &mut self.diags,
            style_names: self.style_names,
            class_exists: self.class_exists,
            reference_fields: self.reference_fields,
            seen_names: HashMap::new(),
        };
        for root in &roots {
            validator.validate_widget(root);
        }
        self.diags
    }

    fn parse_widget(&mut self) -> Option<Widget> {
        let first = self.next()?;
        if matches!(first.kind, TokKind::LBrace | TokKind::RBrace) {
            self.error(
                first.line,
                first.start_col,
                first.end_col,
                format!("Unexpected '{}' where a widget is expected", first.text),
            );
            return None;
        }
        let class_name = first.text.clone();
        let class_quoted = first.kind == TokKind::Quoted;
        let mut header_name = None;

        if let Some(next) = self.peek() {
            if next.line == first.line
                && !matches!(next.kind, TokKind::LBrace | TokKind::RBrace)
            {
                let name_tok = self.next().unwrap();
                header_name = Some(name_tok.text);
                // Reject extra tokens in the header line before `{`.
                while let Some(tok) = self.peek() {
                    if tok.line == first.line
                        && !matches!(tok.kind, TokKind::LBrace | TokKind::RBrace)
                    {
                        let tok = self.next().unwrap();
                        self.error(
                            tok.line,
                            tok.start_col,
                            tok.end_col,
                            format!("Unexpected token '{}' in widget header", tok.text),
                        );
                    } else {
                        break;
                    }
                }
            }
        }

        let mut widget = Widget {
            class_name,
            class_quoted,
            class_line: first.line,
            class_start: first.start_col,
            class_end: first.end_col,
            header_name,
            attrs: Vec::new(),
            params_blocks: Vec::new(),
            children: Vec::new(),
        };

        // A standalone children block `{` may be on the same line as the header
        // or on the following line. `Name "..."` on the next line is an
        // attribute, not the widget name.
        let open_line = match self.peek() {
            Some(tok) if tok.kind == TokKind::LBrace => {
                let tok = self.next().unwrap();
                Some(tok.line)
            }
            Some(tok) if tok.kind == TokKind::RBrace => {
                let tok = self.next().unwrap();
                self.error(
                    tok.line,
                    tok.start_col,
                    tok.end_col,
                    format!("Expected '{{' after widget '{}'", widget.class_name),
                );
                None
            }
            Some(tok) => {
                let (line, start, end) = (tok.line, tok.start_col, tok.end_col);
                self.error(
                    line,
                    start,
                    end,
                    format!("Expected '{{' after widget '{}'", widget.class_name),
                );
                None
            }
            None => {
                self.error(
                    first.line,
                    first.start_col,
                    first.end_col,
                    format!("Expected '{{' after widget '{}'", widget.class_name),
                );
                None
            }
        };

        if let Some(open_line) = open_line {
            self.parse_widget_body(&mut widget, open_line);
        }
        Some(widget)
    }

    fn parse_widget_body(&mut self, widget: &mut Widget, open_line: usize) {
        loop {
            let Some(tok) = self.peek().cloned() else {
                let line = self.total_lines.saturating_sub(1);
                self.error(
                    line,
                    0,
                    1,
                    format!(
                        "Unclosed block: missing '}}' for widget '{}' opened at line {}",
                        widget.class_name,
                        open_line + 1
                    ),
                );
                return;
            };
            match tok.kind {
                TokKind::RBrace => {
                    self.pos += 1;
                    return;
                }
                TokKind::LBrace => {
                    self.pos += 1;
                    self.parse_block(widget, tok.line);
                }
                TokKind::Word if tok.text == "ScriptParamsClass" => {
                    self.pos += 1;
                    if let Some(next) = self.peek().cloned() {
                        if next.kind == TokKind::LBrace {
                            self.pos += 1;
                            let attrs = self.parse_params_body(next.line);
                            widget.params_blocks.push(attrs);
                        } else {
                            self.error(
                                next.line,
                                next.start_col,
                                next.end_col,
                                "Expected '{' after ScriptParamsClass",
                            );
                        }
                    } else {
                        self.error(
                            tok.line,
                            tok.start_col,
                            tok.end_col,
                            "Expected '{' after ScriptParamsClass",
                        );
                    }
                }
                TokKind::Word | TokKind::Quoted => {
                    let attr = self.parse_attr();
                    widget.attrs.push(attr);
                }
            }
        }
    }

    fn parse_block(&mut self, widget: &mut Widget, open_line: usize) {
        let mut had_children = false;
        let mut had_params = false;
        loop {
            let Some(tok) = self.peek().cloned() else {
                let line = self.total_lines.saturating_sub(1);
                self.error(
                    line,
                    0,
                    1,
                    format!("Unclosed block: missing '}}' opened at line {}", open_line + 1),
                );
                return;
            };
            match tok.kind {
                TokKind::RBrace => {
                    self.pos += 1;
                    break;
                }
                TokKind::LBrace => {
                    self.error(
                        tok.line,
                        tok.start_col,
                        tok.end_col,
                        "Unexpected '{' inside children block",
                    );
                    self.pos += 1;
                    self.parse_block(widget, tok.line);
                }
                TokKind::Word if tok.text == "ScriptParamsClass" => {
                    self.pos += 1;
                    if let Some(next) = self.peek().cloned() {
                        if next.kind == TokKind::LBrace {
                            self.pos += 1;
                            let attrs = self.parse_params_body(next.line);
                            widget.params_blocks.push(attrs);
                            had_params = true;
                        } else {
                            self.error(
                                next.line,
                                next.start_col,
                                next.end_col,
                                "Expected '{' after ScriptParamsClass",
                            );
                        }
                    } else {
                        self.error(
                            tok.line,
                            tok.start_col,
                            tok.end_col,
                            "Expected '{' after ScriptParamsClass",
                        );
                    }
                }
                TokKind::Word | TokKind::Quoted => {
                    let before = self.pos;
                    if let Some(child) = self.parse_widget() {
                        widget.children.push(child);
                        had_children = true;
                    } else if self.pos == before {
                        self.pos += 1;
                    }
                }
            }
        }
        if had_children && had_params {
            self.error(
                open_line,
                0,
                1,
                "ScriptParamsClass must be in its own block, not mixed with child widgets",
            );
        }
    }

    fn parse_params_body(&mut self, open_line: usize) -> Vec<Attr> {
        let mut attrs = Vec::new();
        loop {
            let Some(tok) = self.peek() else {
                let line = self.total_lines.saturating_sub(1);
                self.error(
                    line,
                    0,
                    1,
                    format!(
                        "Unclosed block: missing '}}' for ScriptParamsClass opened at line {}",
                        open_line + 1
                    ),
                );
                return attrs;
            };
            match tok.kind {
                TokKind::RBrace => {
                    self.pos += 1;
                    return attrs;
                }
                TokKind::LBrace => {
                    let tok = self.next().unwrap();
                    self.error(
                        tok.line,
                        tok.start_col,
                        tok.end_col,
                        "Nested blocks are not supported in ScriptParamsClass",
                    );
                    self.skip_block();
                }
                TokKind::Word | TokKind::Quoted => {
                    attrs.push(self.parse_attr());
                }
            }
        }
    }

    fn skip_block(&mut self) {
        let mut depth = 1usize;
        while let Some(tok) = self.next() {
            match tok.kind {
                TokKind::LBrace => depth += 1,
                TokKind::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
    }

    fn parse_attr(&mut self) -> Attr {
        let key_tok = self.next().unwrap();
        let mut values = Vec::new();
        while let Some(tok) = self.peek() {
            if tok.line != key_tok.line || matches!(tok.kind, TokKind::LBrace | TokKind::RBrace)
            {
                break;
            }
            values.push(self.next().unwrap());
        }
        Attr {
            key: key_tok.text,
            key_quoted: key_tok.kind == TokKind::Quoted,
            key_line: key_tok.line,
            key_start: key_tok.start_col,
            key_end: key_tok.end_col,
            values,
        }
    }
}

// ---------------------------------------------------------------------------
// Validator
// ---------------------------------------------------------------------------

struct Validator<'a> {
    diags: &'a mut Vec<LayoutDiagnostic>,
    style_names: Option<&'a HashSet<String>>,
    class_exists: Option<&'a dyn Fn(&str) -> bool>,
    reference_fields: Option<&'a dyn Fn(&str) -> HashSet<String>>,
    seen_names: HashMap<String, usize>,
}

impl<'a> Validator<'a> {
    fn error(&mut self, line: usize, start: usize, end: usize, msg: impl Into<String>) {
        self.diags
            .push(LayoutDiagnostic::new(line, start, end, LayoutSeverity::Error, msg));
    }

    fn warn(&mut self, line: usize, start: usize, end: usize, msg: impl Into<String>) {
        self.diags
            .push(LayoutDiagnostic::new(line, start, end, LayoutSeverity::Warning, msg));
    }

    fn validate_widget(&mut self, widget: &Widget) {
        if widget.class_quoted {
            self.error(
                widget.class_line,
                widget.class_start,
                widget.class_end,
                "Widget type must be an identifier, not a quoted string",
            );
        } else if !widget.class_name.ends_with("Class") {
            self.error(
                widget.class_line,
                widget.class_start,
                widget.class_end,
                format!(
                    "Widget type '{}' must end with 'Class' (use '{}Class')",
                    widget.class_name, widget.class_name
                ),
            );
        } else if !is_known_layout_class(&widget.class_name) {
            let hint = nearest_match(&widget.class_name, KNOWN_LAYOUT_CLASSES)
                .map(|s| format!(" (did you mean '{}'?)", s))
                .unwrap_or_default();
            self.warn(
                widget.class_line,
                widget.class_start,
                widget.class_end,
                format!("Unknown widget class '{}'{}", widget.class_name, hint),
            );
        }

        // Effective widget name: `Name "..."` attribute overrides the header name.
        let mut name_attr_value: Option<String> = None;
        let mut name_attr_count = 0usize;
        for attr in &widget.attrs {
            if attr.key == "Name" {
                name_attr_count += 1;
                if name_attr_count == 1 {
                    if let Some(tok) = attr.values.first() {
                        if !tok.text.is_empty() {
                            name_attr_value = Some(tok.text.clone());
                        }
                    }
                }
            }
        }
        if name_attr_count > 1 {
            let attr = widget.attrs.iter().filter(|a| a.key == "Name").nth(1).unwrap();
            self.warn(
                attr.key_line,
                attr.key_start,
                attr.key_end,
                "Duplicate 'Name' attribute on widget",
            );
        }
        let effective_name = name_attr_value.or_else(|| widget.header_name.clone());
        if let Some(name) = effective_name {
            if !name.is_empty() && !is_guid_name(&name) {
                if let Some(prev_line) = self.seen_names.get(&name).copied() {
                    let line = widget.class_line;
                    self.warn(
                        line,
                        widget.class_start,
                        widget.class_end,
                        format!(
                            "Duplicate widget name '{}' (first defined at line {})",
                            name,
                            prev_line + 1
                        ),
                    );
                } else {
                    self.seen_names.insert(name, widget.class_line);
                }
            }
        }

        let mut has_exact_text_size = false;
        let mut exact_text_one = false;
        let mut has_scriptclass = false;
        let mut scriptclass_name: Option<String> = None;
        for attr in &widget.attrs {
            if attr.key == "exact text" {
                if attr.values.first().is_some_and(|v| v.text == "1") {
                    exact_text_one = true;
                }
            }
            if attr.key == "exact text size" {
                has_exact_text_size = true;
            }
            if attr.key == "scriptclass"
                && let Some(tok) = attr.values.first()
                && !tok.text.trim().is_empty()
            {
                has_scriptclass = true;
                scriptclass_name = Some(tok.text.trim().to_string());
            }
            self.validate_attr(attr);
        }
        if has_exact_text_size && !exact_text_one {
            if let Some(attr) = widget.attrs.iter().find(|a| a.key == "exact text size") {
                self.warn(
                    attr.key_line,
                    attr.key_start,
                    attr.key_end,
                    "Attribute 'exact text size' requires 'exact text' 1 on the same widget",
                );
            }
        }
        if !widget.params_blocks.is_empty() && !has_scriptclass {
            let line = widget.class_line;
            self.warn(
                line,
                widget.class_start,
                widget.class_end,
                "ScriptParamsClass is present but widget has no scriptclass; parameters will be ignored",
            );
        }

        let reference_fields_for = |this: &Validator<'_>, class: &str| -> Option<HashSet<String>> {
            let fields = this.reference_fields?;
            let exists = this.class_exists?;
            if !exists(class) {
                return None;
            }
            Some(fields(class))
        };
        let params_reference_fields = scriptclass_name
            .as_deref()
            .and_then(|class| reference_fields_for(self, class));
        for block in &widget.params_blocks {
            for attr in block {
                if attr.values.is_empty() {
                    self.warn(
                        attr.key_line,
                        attr.key_start,
                        attr.key_end,
                        format!("Parameter '{}' has no value", attr.key),
                    );
                }
                if let (Some(class), Some(fields)) =
                    (scriptclass_name.as_deref(), params_reference_fields.as_ref())
                    && !attr.key.is_empty()
                    && !fields.contains(&attr.key)
                {
                    self.warn(
                        attr.key_line,
                        attr.key_start,
                        attr.key_end,
                        format!(
                            "ScriptParamsClass parameter '{}' is not a reference field of scriptclass '{}'",
                            attr.key, class
                        ),
                    );
                }
            }
        }
        for child in &widget.children {
            self.validate_widget(child);
        }
    }

    fn validate_attr(&mut self, attr: &Attr) {
        // Unquoted multi-word attribute name, e.g. `text halign center`.
        if !attr.key_quoted && !attr.key.is_empty() {
            let mut parts: Vec<&str> = vec![attr.key.as_str()];
            for tok in &attr.values {
                if tok.kind == TokKind::Word {
                    parts.push(tok.text.as_str());
                } else {
                    break;
                }
            }
            for n in (2..=parts.len().min(5)).rev() {
                let joined = parts[..n].join(" ");
                if is_known_quoted_attr(&joined) {
                    let end = attr
                        .values
                        .get(n - 2)
                        .map(|t| t.end_col)
                        .unwrap_or(attr.key_end);
                    self.warn(
                        attr.key_line,
                        attr.key_start,
                        end,
                        format!(
                            "Attribute name with spaces must be quoted: \"{}\"",
                            joined
                        ),
                    );
                    return;
                }
            }
        }

        if !is_known_attr(&attr.key) {
            let hint = nearest_match(&attr.key, &[]);
            // Static allowlist lookup for suggestions.
            let suggestion = nearest_from_list(&attr.key, KNOWN_ATTRS)
                .or(hint)
                .map(|s| format!(" (did you mean '{}'?)", s))
                .unwrap_or_default();
            self.warn(
                attr.key_line,
                attr.key_start,
                attr.key_end,
                format!("Unknown layout attribute '{}'{}", attr.key, suggestion),
            );
            return;
        }

        if attr.values.is_empty() {
            self.warn(
                attr.key_line,
                attr.key_start,
                attr.key_end,
                format!("Attribute '{}' has no value", attr.key),
            );
            return;
        }

        let key = attr.key.as_str();
        let vals = &attr.values;
        let value_texts: Vec<&str> = vals.iter().map(|t| t.text.as_str()).collect();

        // Fixed numeric shapes.
        if matches!(key, "position" | "size" | "pivot" | "text offset" | "text_offset" | "text spacing" | "shadow offset") {
            if vals.len() != 2 || !vals.iter().all(is_number_tok) {
                self.error(
                    attr.key_line,
                    attr.key_start,
                    attribute_end(attr),
                    format!("Attribute '{}' expects 2 numbers", key),
                );
                return;
            }
            if key == "size" {
                if vals.iter().any(|t| t.text.parse::<f64>().is_ok_and(|v| v < 0.0)) {
                    self.error(
                        attr.key_line,
                        attr.key_start,
                        attribute_end(attr),
                        "Negative size values are not allowed in layout files",
                    );
                }
            }
            return;
        }
        if key == "rotation" {
            if vals.len() != 3 || !vals.iter().all(is_number_tok) {
                self.error(
                    attr.key_line,
                    attr.key_start,
                    attribute_end(attr),
                    "Attribute 'rotation' expects 3 numbers",
                );
            }
            return;
        }
        if matches!(
            key,
            "color"
                | "text color"
                | "disabled text color"
                | "Default text color"
                | "outline color"
                | "text outline color"
                | "text shadow color"
                | "shadow color"
                | "background color"
        ) {
            if vals.len() != 4 || !vals.iter().all(is_number_tok) {
                self.error(
                    attr.key_line,
                    attr.key_start,
                    attribute_end(attr),
                    format!("Attribute '{}' expects 4 numbers (r g b a)", key),
                );
            } else if vals.iter().any(|t| {
                t.text
                    .parse::<f64>()
                    .is_ok_and(|v| !(0.0..=1.0).contains(&v))
            }) {
                self.warn(
                    attr.key_line,
                    attr.key_start,
                    attribute_end(attr),
                    format!("Color components for '{}' should be in the 0..1 range", key),
                );
            }
            return;
        }

        // 0/1 flags.
        if BOOL_ATTRS.contains(&key) {
            if vals.len() != 1 || !matches!(value_texts[0], "0" | "1") {
                self.error(
                    attr.key_line,
                    attr.key_start,
                    attribute_end(attr),
                    format!(
                        "Attribute '{}' expects 0 or 1, got '{}'",
                        key,
                        value_texts.join(" ")
                    ),
                );
            }
            return;
        }

        // Enumerations.
        if let Some(allowed) = enum_values(key) {
            if vals.len() != 1 || !allowed.contains(&value_texts[0]) {
                self.warn(
                    attr.key_line,
                    attr.key_start,
                    attribute_end(attr),
                    format!(
                        "Invalid value '{}' for '{}' (expected one of: {})",
                        value_texts.join(" "),
                        key,
                        allowed.join(", ")
                    ),
                );
            }
            return;
        }

        if matches!(key, "Padding" | "Margin") {
            if vals.len() != 1 || !is_integer_tok(&vals[0]) {
                self.warn(
                    attr.key_line,
                    attr.key_start,
                    attribute_end(attr),
                    format!("Attribute '{}' expects a single integer", key),
                );
            }
            return;
        }
        if matches!(key, "Columns" | "Rows") {
            if vals.len() != 1 || !is_integer_tok(&vals[0]) {
                self.warn(
                    attr.key_line,
                    attr.key_start,
                    attribute_end(attr),
                    format!("Attribute '{}' expects a single integer", key),
                );
            }
            return;
        }

        if key == "style" {
            if vals.len() != 1 {
                self.warn(
                    attr.key_line,
                    attr.key_start,
                    attribute_end(attr),
                    "Attribute 'style' expects a single style name",
                );
                return;
            }
            if let Some(styles) = self.style_names {
                if !styles.is_empty() && !styles.contains(value_texts[0]) {
                    let hint = nearest_from_iter(value_texts[0], styles.iter().map(|s| s.as_str()))
                        .map(|s| format!(" (did you mean '{}'?)", s))
                        .unwrap_or_default();
                    self.warn(
                        attr.key_line,
                        attr.key_start,
                        attribute_end(attr),
                        format!("Unknown style '{}'{}", value_texts[0], hint),
                    );
                }
            }
            return;
        }

        // String-valued attributes should be quoted.
        if STRING_ATTRS.contains(&key)
            || key.starts_with("image")
            || key.starts_with("next ")
        {
            let first = &vals[0];
            if first.kind != TokKind::Quoted {
                self.warn(
                    first.line,
                    first.start_col,
                    first.end_col,
                    format!("Value of '{}' must be quoted", key),
                );
            }
            if key == "scriptclass"
                && first.kind == TokKind::Quoted
                && !first.text.trim().is_empty()
                && let Some(exists) = self.class_exists
                && !exists(first.text.trim())
            {
                self.warn(
                    first.line,
                    first.start_col,
                    first.end_col,
                    format!("scriptclass class '{}' not found", first.text.trim()),
                );
            }
            if key.starts_with("image") && first.kind == TokKind::Quoted {
                let v = first.text.as_str();
                if v.starts_with("set:") && !v.contains(" image:") {
                    self.warn(
                        first.line,
                        first.start_col,
                        first.end_col,
                        "Image reference must use 'set:<imageset> image:<image>' format",
                    );
                }
            }
            return;
        }
    }
}

fn attribute_end(attr: &Attr) -> usize {
    attr.values.last().map(|t| t.end_col).unwrap_or(attr.key_end)
}

fn is_number_tok(tok: &Tok) -> bool {
    tok.kind == TokKind::Word && tok.text.parse::<f64>().is_ok()
}

fn is_integer_tok(tok: &Tok) -> bool {
    tok.kind == TokKind::Word
        && tok
            .text
            .parse::<i64>()
            .is_ok()
}

fn is_guid_name(name: &str) -> bool {
    name.starts_with('{') && name.ends_with('}') && name.len() > 2
}

fn nearest_match<'a>(needle: &str, haystack: &[&'a str]) -> Option<&'a str> {
    if haystack.is_empty() {
        return None;
    }
    nearest_from_iter(needle, haystack.iter().copied())
}

fn nearest_from_list<'a>(needle: &str, haystack: &[&'a str]) -> Option<&'a str> {
    nearest_from_iter(needle, haystack.iter().copied())
}

fn nearest_from_iter<'a, I>(needle: &str, haystack: I) -> Option<&'a str>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut best: Option<(&str, usize)> = None;
    for candidate in haystack {
        let dist = levenshtein(needle, candidate);
        if dist <= 2 && best.map_or(true, |(_, d)| dist < d) {
            best = Some((candidate, dist));
        }
    }
    best.map(|(s, _)| s)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1)
                .min(cur[j] + 1)
                .min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

// ---------------------------------------------------------------------------
// Layout schema / allowlists
// ---------------------------------------------------------------------------

const KNOWN_LAYOUT_CLASSES: &[&str] = &[
    // Observed in the corpus.
    "ButtonWidgetClass",
    "CanvasWidgetClass",
    "CheckBoxWidgetClass",
    "ContentWidgetClass",
    "EditBoxWidgetClass",
    "EmbededWidgetClass",
    "FrameWidgetClass",
    "GridSpacerWidgetClass",
    "HtmlWidgetClass",
    "ImageWidgetClass",
    "ItemPreviewWidgetClass",
    "MapWidgetClass",
    "MultilineEditBoxWidgetClass",
    "MultilineTextWidgetClass",
    "PanelWidgetClass",
    "PasswordEditBoxWidgetClass",
    "PlayerPreviewWidgetClass",
    "ProgressBarWidgetClass",
    "RichTextWidgetClass",
    "ScrollWidgetClass",
    "ServerBrowserWidgetClass",
    "SliderWidgetClass",
    "SmartPanelWidgetClass",
    "SpacerWidgetClass",
    "TextListboxWidgetClass",
    "TextWidgetClass",
    "ThreeStateCheckboxWidgetClass",
    "VideoWidgetClass",
    "WindowWidgetClass",
    "WrapSpacerWidgetClass",
    "XComboBoxWidgetClass",
    // Documented / TypeID / style-table classes.
    "WidgetClass",
    "WorkspaceWidgetClass",
    "SpacerBaseWidgetClass",
    "SimpleProgressBarWidgetClass",
    "SimpleListboxWidgetClass",
    "BaseListboxWidgetClass",
    "GenericListboxWidgetClass",
    "UniversalListboxWidgetClass",
    "RenderTargetWidgetClass",
    "RTTextureWidgetClass",
    "ConsoleWidgetClass",
    "ComboBoxWidgetClass",
    "BasicGraphWidgetClass",
    "RingBufferGraphWidgetClass",
    "TimeBasedGraphWidgetClass",
    "TimeBasedGraphWidgetWithAxesWidgetClass",
];

fn is_known_layout_class(name: &str) -> bool {
    KNOWN_LAYOUT_CLASSES.contains(&name)
}

const KNOWN_ATTRS: &[&str] = &[
    "size",
    "vexactsize",
    "hexactsize",
    "vexactpos",
    "hexactpos",
    "ignorepointer",
    "position",
    "valign",
    "visible",
    "halign",
    "style",
    "color",
    "clipchildren",
    "text",
    "font",
    "text valign",
    "exact text",
    "mode",
    "src alpha",
    "priority",
    "image0",
    "image1",
    "image2",
    "image3",
    "image4",
    "image5",
    "image6",
    "image7",
    "image8",
    "image9",
    "imageTexture",
    "Mask",
    "Margin",
    "Padding",
    "text halign",
    "exact text size",
    "Rows",
    "Size To Content V",
    "Size To Content H",
    "inheritalpha",
    "Columns",
    "size to text h",
    "size to text v",
    "no focus",
    "scriptclass",
    "scaled",
    "filter",
    "draggable",
    "content_valign",
    "clamp mode",
    "content_halign",
    "Name",
    "flip v",
    "fixaspect",
    "wrap",
    "nocache",
    "stretch mode",
    "userID",
    "text offset",
    "text_offset",
    "text_proportion",
    "disabled",
    "stretch",
    "next down",
    "next up",
    "next left",
    "next right",
    "no wrap",
    "flip u",
    "keepsafezone",
    "bold text",
    "text color",
    "Transition width",
    "Progress",
    "italic text",
    "text_halign",
    "text_valign",
    "text spacing",
    "Scrollbar V",
    "Scrollbar H",
    "Scrollbar V Left",
    "condense whitespace",
    "disabled text color",
    "vertical",
    "flipped",
    "switch",
    "current",
    "shadow size",
    "fill in",
    "listen to input",
    "shadow offset",
    "Ignore invisible",
    "limit visible",
    "shadow color",
    "Use default text",
    "lines",
    "draw marker",
    "ignoregloballv",
    "strip newlines",
    "title visible",
    "rotation",
    "marker thickness",
    "pivot",
    "text sharpness",
    "colums",
    "maximum",
    "minimum",
    "items",
    "Default text color",
    "outline size",
    "checked",
    "content offset",
    "outline color",
    "force flip enable",
    "highlight row",
    "step",
    "AlignChilds",
    "speed",
    "MinHeight",
    "amount",
    "Caption",
    "shadow opacity",
    "hide text",
    "layout",
    "Gap",
    "gap",
    "start_rotation",
    "border",
    "SelectedTab",
    "text outline color",
    "text shadow color",
    "text background",
    "background color",
    // ScriptParamsClass / framework parameters (also allowed if placed directly).
    "Binding_Name",
    "Relay_Command",
    "Debug_Logging",
    "Two_Way_Binding",
    "Selected_Item",
    "Symbol_Name",
    "Symbol_Size",
    "m_ResizeHorizontal",
    "m_ResizeVertical",
    "m_ChildName",
    "m_VerticalOffset",
    "m_HorizontalOffset",
    "m_IsDebugOutput",
];

fn is_known_attr(name: &str) -> bool {
    KNOWN_ATTRS.contains(&name)
}

/// Known attribute names that contain spaces and therefore must be quoted.
fn is_known_quoted_attr(name: &str) -> bool {
    is_known_attr(name) && name.contains(' ')
}

const BOOL_ATTRS: &[&str] = &[
    "hexactpos",
    "vexactpos",
    "hexactsize",
    "vexactsize",
    "visible",
    "ignorepointer",
    "clipchildren",
    "inheritalpha",
    "keepsafezone",
    "draggable",
    "disabled",
    "no focus",
    "scaled",
    "wrap",
    "no wrap",
    "exact text",
    "bold text",
    "italic text",
    "fill in",
    "listen to input",
    "Scrollbar V",
    "Scrollbar H",
    "Scrollbar V Left",
    "Size To Content H",
    "Size To Content V",
    "src alpha",
    "stretch",
    "filter",
    "flip u",
    "flip v",
    "force flip enable",
    "condense whitespace",
    "strip newlines",
    "checked",
    "title visible",
    "limit visible",
    "Ignore invisible",
    "Use default text",
    "draw marker",
    "hide text",
    "highlight row",
    "nocache",
    "vertical",
    "flipped",
    "text background",
];

const STRING_ATTRS: &[&str] = &[
    "text",
    "font",
    "scriptclass",
    "Name",
    "layout",
    "imageTexture",
    "Mask",
];

fn enum_values(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "halign" => Some(&["left", "left_ref", "center_ref", "right_ref", "right"]),
        "valign" => Some(&["top", "top_ref", "center_ref", "bottom_ref", "bottom"]),
        "fixaspect" => Some(&["none", "fixwidth", "inside", "outside"]),
        "mode" => Some(&["blend", "additive", "opaque"]),
        "clamp mode" => Some(&["clamp", "wrap", "border", "invalid"]),
        "stretch mode" => Some(&[
            "none",
            "stretch_w_h",
            "stretch_h",
            "fit_w_center",
            "fit_h_center",
            "fit_w",
            "fit_h",
            "invalid",
        ]),
        "text halign" | "text_halign" => Some(&["left", "center", "right"]),
        "text valign" | "text_valign" => Some(&["top", "center", "bottom"]),
        "content_halign" => Some(&["left", "center", "right"]),
        "content_valign" => Some(&["top", "center", "bottom"]),
        "switch" => Some(&["normal", "once", "toggle"]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validate(text: &str) -> Vec<LayoutDiagnostic> {
        validate_layout(
            text,
            &LayoutContext {
                style_names: None,
                class_exists: None,
                reference_fields: None,
            },
        )
    }

    fn has(diags: &[LayoutDiagnostic], severity: LayoutSeverity, needle: &str) -> bool {
        diags
            .iter()
            .any(|d| d.severity == severity && d.message.contains(needle))
    }

    #[test]
    fn valid_layout_has_no_diagnostics() {
        let text = r#"
// Comment
FrameWidgetClass Root {
    position 0 0
    size 1 1
    hexactpos 0
    vexactpos 0
    hexactsize 0
    vexactsize 0
    {
        TextWidgetClass Label {
            size 1 30
            hexactsize 0
            vexactsize 1
            text "Hello"
            font "gui/fonts/Metron"
            "text halign" center
            "text valign" center
        }
        WrapSpacerWidgetClass List {
            size 1 0
            hexactsize 0
            Padding 5
            Margin 2
            "Size To Content V" 1
            scriptclass "SomeHandler"
            ScriptParamsClass {
                Debug_Logging 1
            }
        }
    }
}
"#;
        let diags = validate(text);
        assert!(diags.is_empty(), "unexpected diagnostics: {:?}", diags);
    }

    #[test]
    fn name_attr_and_quoted_guid_names_are_supported() {
        let text = r#"
PanelWidgetClass "{000000004A944DF0}" {
    Name "root"
    size 1 1
    hexactsize 0
    vexactsize 0
}
"#;
        let diags = validate(text);
        assert!(diags.is_empty(), "unexpected diagnostics: {:?}", diags);
    }

    #[test]
    fn unbalanced_braces_are_reported() {
        let text = "FrameWidgetClass Root {\n  size 1 1\n";
        let diags = validate(text);
        assert!(has(&diags, LayoutSeverity::Error, "Unclosed block"), "{:?}", diags);
    }

    #[test]
    fn unknown_widget_class_and_missing_suffix_are_reported() {
        let text = r#"
FrameWidgetClass Root {
  size 1 1
  hexactsize 0
  vexactsize 0
  {
    TextWidget Label {
      text "x"
    }
    WidgetXWidgetClass Other {
      size 1 1
    }
  }
}
"#;
        let diags = validate(text);
        assert!(has(&diags, LayoutSeverity::Error, "must end with 'Class'"), "{:?}", diags);
        assert!(has(&diags, LayoutSeverity::Warning, "Unknown widget class"), "{:?}", diags);
    }

    #[test]
    fn attribute_validation_catches_typos_and_bad_values() {
        let text = r#"
FrameWidgetClass Root {
  size 1 1
  hexactsize 0
  vexactsize 64
  Margin 2 0
  text halign center
  BogusAttr 1
  text "ok"
  "exact text size" 20
}
"#;
        let diags = validate(text);
        assert!(has(&diags, LayoutSeverity::Error, "vexactsize"), "{:?}", diags);
        assert!(has(&diags, LayoutSeverity::Warning, "Margin"), "{:?}", diags);
        assert!(has(&diags, LayoutSeverity::Warning, "must be quoted"), "{:?}", diags);
        assert!(has(&diags, LayoutSeverity::Warning, "Unknown layout attribute"), "{:?}", diags);
        assert!(has(&diags, LayoutSeverity::Warning, "exact text size"), "{:?}", diags);
    }

    #[test]
    fn negative_size_is_reported() {
        let text = r#"
FrameWidgetClass Root {
  size -0.5 1
  hexactsize 0
  vexactsize 0
}
"#;
        let diags = validate(text);
        assert!(has(&diags, LayoutSeverity::Error, "Negative size"), "{:?}", diags);
    }

    #[test]
    fn styles_are_validated_against_known_set() {
        let styles: HashSet<String> = ["KnownStyle".to_string()].into_iter().collect();
        let text = r#"
PanelWidgetClass Root {
  size 1 1
  hexactsize 0
  vexactsize 0
  style KnownStyle
  {
    PanelWidgetClass Child {
      style Expansnion_04
    }
  }
}
"#;
        let diags = validate_layout(
            text,
            &LayoutContext {
                style_names: Some(&styles),
                class_exists: None,
                reference_fields: None,
            },
        );
        assert!(has(&diags, LayoutSeverity::Warning, "Unknown style 'Expansnion_04'"), "{:?}", diags);
        assert!(!has(&diags, LayoutSeverity::Warning, "KnownStyle"), "{:?}", diags);
    }

    #[test]
    fn scriptclass_and_script_params_validated_against_index() {
        let text = r#"
FrameWidgetClass Root {
  scriptclass "KnownHandler"
  ScriptParamsClass {
    m_Label "ok"
    m_Bogus "bad"
  }
  {
    PanelWidgetClass Child {
      scriptclass "MissingHandler"
    }
  }
}
"#;
        let classes: HashSet<String> = ["KnownHandler".to_string()].into_iter().collect();
        let mut refs: HashMap<String, HashSet<String>> = HashMap::new();
        refs.insert(
            "KnownHandler".to_string(),
            ["m_Label".to_string()].into_iter().collect(),
        );
        let exists = |name: &str| classes.contains(name);
        let fields = |name: &str| refs.get(name).cloned().unwrap_or_default();
        let diags = validate_layout(
            text,
            &LayoutContext {
                style_names: None,
                class_exists: Some(&exists),
                reference_fields: Some(&fields),
            },
        );
        assert!(
            has(&diags, LayoutSeverity::Warning, "m_Bogus"),
            "{:?}",
            diags
        );
        assert!(
            has(&diags, LayoutSeverity::Warning, "not found"),
            "{:?}",
            diags
        );
        assert!(
            !has(&diags, LayoutSeverity::Warning, "m_Label"),
            "{:?}",
            diags
        );
    }

    #[test]
    fn duplicate_widget_names_are_warned() {
        let text = r#"
FrameWidgetClass Root {
  size 1 1
  hexactsize 0
  vexactsize 0
  {
    TextWidgetClass Same { text "a" }
    TextWidgetClass Same { text "b" }
  }
}
"#;
        let diags = validate(text);
        assert!(has(&diags, LayoutSeverity::Warning, "Duplicate widget name 'Same'"), "{:?}", diags);
    }

    #[test]
    fn unterminated_string_is_reported() {
        let text = "FrameWidgetClass Root {\n  text \"unterminated\n}\n";
        let diags = validate(text);
        assert!(has(&diags, LayoutSeverity::Error, "Unterminated string"), "{:?}", diags);
    }

    #[test]
    fn script_params_nested_block_is_reported() {
        let text = r#"
FrameWidgetClass Root {
  size 1 1
  scriptclass "X"
  {
    ScriptParamsClass {
      nested {
        a 1
      }
    }
  }
}
"#;
        let diags = validate(text);
        assert!(has(&diags, LayoutSeverity::Error, "Nested blocks"), "{:?}", diags);
    }
}
