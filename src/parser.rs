/// Parser for Enforce Script
/// Builds an Abstract Syntax Tree (AST) from tokens
use std::collections::HashSet;

use crate::lexer::{Token, TokenType};
use crate::non_moddable::is_non_moddable_engine_class;

#[derive(Debug, Clone, PartialEq)]
pub struct Position {
    pub line: usize,
    pub column: usize,
    pub offset: usize,
}

impl Position {
    pub fn new(line: usize, column: usize, offset: usize) -> Self {
        Position {
            line,
            column,
            offset,
        }
    }

    pub fn from_token(token: &Token) -> Self {
        Position::new(token.line, token.column, token.offset)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

impl Span {
    pub fn new(start: Position, end: Position) -> Self {
        Span { start, end }
    }

    pub fn from_token(token: &Token) -> Self {
        let start = Position::from_token(token);
        let end = Position::new(
            token.line,
            token.column + token.lexeme.len(),
            token.offset + token.lexeme.len(),
        );
        Span::new(start, end)
    }
}

/// Exact span of a token using character-width columns (Enforce identifiers are
/// ASCII, but comments/columns elsewhere may be multi-byte; positions are char columns).
fn token_span(token: &Token) -> Span {
    let start = Position::from_token(token);
    let width = token.lexeme.chars().count();
    let end = Position::new(
        token.line,
        token.column + width,
        token.offset + width,
    );
    Span::new(start, end)
}

/// Span from a recorded start position to the end of `token`.
fn span_to_token_end(start: Position, token: &Token) -> Span {
    let width = token.lexeme.chars().count();
    let end = Position::new(token.line, token.column + width, token.offset + width);
    Span::new(start, end)
}

/// Type reference in the AST - fields are part of the data model and will be used by LSP features
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum TypeRef {
    Primitive(String),                  // int, float, bool, string, vector, void
    Class(String),                      // ClassName
    Template(String, Vec<TypeRef>),     // array<int>, map<string, int>
    Array(Box<TypeRef>, Option<usize>), // int[10], string[]
    Auto,                               // auto
}

/// Base name of a type reference: `array<EffectArea>` → `array`, `int` → `int`.
pub fn type_ref_base_name(t: &TypeRef) -> String {
    match t {
        TypeRef::Primitive(n) => n.clone(),
        TypeRef::Class(n) => n.clone(),
        TypeRef::Template(n, _) => n.clone(),
        TypeRef::Array(inner, _) => type_ref_base_name(inner),
        TypeRef::Auto => "auto".to_string(),
    }
}

/// Human-readable type spelling for hover/signatures.
pub fn type_ref_display(t: &TypeRef) -> String {
    match t {
        TypeRef::Primitive(n) => n.clone(),
        TypeRef::Class(n) => n.clone(),
        TypeRef::Template(n, args) => {
            let args = args
                .iter()
                .map(type_ref_display)
                .collect::<Vec<_>>()
                .join(", ");
            format!("{}<{}>", n, args)
        }
        TypeRef::Array(inner, size) => match size {
            Some(n) => format!("{}[{}]", type_ref_display(inner), n),
            None => format!("{}[]", type_ref_display(inner)),
        },
        TypeRef::Auto => "auto".to_string(),
    }
}

/// Render a parameter list (`(out array<Man> players, int count = 0)`) for
/// hover/signature display.
pub fn format_parameters(parameters: &[Parameter]) -> String {
    let parts: Vec<String> = parameters
        .iter()
        .map(|param| {
            let mut text = String::new();
            if !param.modifiers.is_empty() {
                text.push_str(&param.modifiers.join(" "));
                text.push(' ');
            }
            text.push_str(&type_ref_display(&param.type_ref));
            text.push(' ');
            text.push_str(&param.name);
            if let Some(default) = &param.default_value
                && let Some(value) = literal_value(default)
            {
                text.push_str(" = ");
                text.push_str(&value);
            }
            text
        })
        .collect();
    format!("({})", parts.join(", "))
}

/// A human-readable value of a literal initializer (`50.0`, `5`, `"x"`, `true`).
/// `None` for complex expressions or non-literals.
pub fn literal_value(expr: &Expression) -> Option<String> {
    match expr {
        // Preserve the ".0" of an integral float literal (`50.0` → "50.0", not "50").
        Expression::FloatLiteral(f, _) if f.fract() == 0.0 => Some(format!("{:.1}", f)),
        Expression::FloatLiteral(f, _) => Some(f.to_string()),
        Expression::IntLiteral(i, _) => Some(i.to_string()),
        Expression::StringLiteral(s, _) => Some(s.clone()),
        Expression::BoolLiteral(b, _) => Some(b.to_string()),
        _ => None,
    }
}

/// Whether a token can begin an expression (a value), as opposed to an operator
/// or delimiter. Used to disambiguate `(ClassName)expr` casts from parenthesized
/// expressions like `(value) & 255`.
fn token_starts_expression(t: &TokenType) -> bool {
    matches!(
        t,
        TokenType::Identifier(_)
            | TokenType::IntLiteral(_)
            | TokenType::FloatLiteral(_)
            | TokenType::StringLiteral(_)
            | TokenType::New
            | TokenType::LeftParen
            | TokenType::LeftBrace
            | TokenType::This
            | TokenType::Super
            | TokenType::Null
            | TokenType::True
            | TokenType::False
            | TokenType::Minus
            | TokenType::Not
            | TokenType::BitwiseNot
            | TokenType::Int
            | TokenType::Float
            | TokenType::Bool
            | TokenType::String
            | TokenType::Vector
            | TokenType::Typename
    )
}

/// Function parameter - default_value will be used for completion/signature help in LSP
#[derive(Debug, Clone)]
pub struct Parameter {
    pub modifiers: Vec<String>, // out, inout, ref
    pub type_ref: TypeRef,
    pub name: String,
    /// Exact span of the parameter name token (for rename/prepareRename).
    pub name_span: Span,
    /// Exact span of the parameter type (for rename of type references).
    pub type_span: Span,
    #[allow(dead_code)] // Will be used for signature help in LSP
    pub default_value: Option<Expression>,
    pub span: Span,
}

/// Expression nodes - fields contain the actual values and are part of the AST data model
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum Expression {
    IntLiteral(i64, Span),
    FloatLiteral(f64, Span),
    StringLiteral(String, Span),
    BoolLiteral(bool, Span),
    NullLiteral(Span),
    VectorLiteral(String, Span),
    Identifier(String, Span),
    ArrayLiteral {
        elements: Vec<Expression>,
        span: Span,
    },
    Binary {
        left: Box<Expression>,
        operator: String,
        right: Box<Expression>,
        span: Span,
    },
    Unary {
        operator: String,
        operand: Box<Expression>,
        span: Span,
    },
    Call {
        callee: Box<Expression>,
        arguments: Vec<Expression>,
        span: Span,
    },
    MemberAccess {
        object: Box<Expression>,
        member: String,
        /// Exact span of the member name token after `.` (for rename/prepareRename).
        member_span: Span,
        span: Span,
    },
    Index {
        object: Box<Expression>,
        index: Box<Expression>,
        span: Span,
    },
    New {
        type_ref: TypeRef,
        type_span: Span,
        arguments: Vec<Expression>,
        span: Span,
    },
    This(Span),
    Super(Span),
    Cast {
        type_ref: TypeRef,
        type_span: Span,
        expression: Box<Expression>,
        span: Span,
    },
    /// A generic type reference used as an expression, e.g. the object of a
    /// static access `JsonFileLoader<T>.SaveFile(...)`.
    TypeRef(TypeRef, Span),
    Ternary {
        condition: Box<Expression>,
        then_expr: Box<Expression>,
        else_expr: Box<Expression>,
        span: Span,
    },
}

impl Expression {
    pub fn span(&self) -> &Span {
        match self {
            Expression::IntLiteral(_, span) => span,
            Expression::FloatLiteral(_, span) => span,
            Expression::StringLiteral(_, span) => span,
            Expression::BoolLiteral(_, span) => span,
            Expression::NullLiteral(span) => span,
            Expression::VectorLiteral(_, span) => span,
            Expression::Identifier(_, span) => span,
            Expression::ArrayLiteral { span, .. } => span,
            Expression::Binary { span, .. } => span,
            Expression::Unary { span, .. } => span,
            Expression::Call { span, .. } => span,
            Expression::MemberAccess { span, .. } => span,
            Expression::Index { span, .. } => span,
            Expression::New { span, .. } => span,
            Expression::This(span) => span,
            Expression::Super(span) => span,
            Expression::Cast { span, .. } => span,
            Expression::TypeRef(_, span) => span,
            Expression::Ternary { span, .. } => span,
        }
    }
}

/// Statement nodes - span fields are part of the data model for LSP features like folding
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum Statement {
    VariableDeclaration {
        modifiers: Vec<String>,
        type_ref: TypeRef,
        /// Exact span of the declared type token sequence.
        type_span: Span,
        declarators: Vec<(String, Option<Expression>)>,
        /// Exact spans of each declared variable name (parallel to `declarators`).
        name_spans: Vec<Span>,
        span: Span,
    },
    Expression {
        expression: Expression,
        span: Span,
    },
    Block {
        statements: Vec<Statement>,
        span: Span,
    },
    If {
        condition: Expression,
        then_branch: Box<Statement>,
        else_branch: Option<Box<Statement>>,
        span: Span,
    },
    Switch {
        expression: Expression,
        /// Statements before the first `case`/`default` label (legal in
        /// Enforce; e.g. local declarations sharing the switch scope).
        pre_case_statements: Vec<Statement>,
        cases: Vec<(Option<Expression>, Vec<Statement>)>, // None for default case
        span: Span,
    },
    For {
        initializer: Option<Box<Statement>>,
        condition: Option<Expression>,
        increment: Option<Expression>,
        body: Box<Statement>,
        span: Span,
    },
    Foreach {
        key_var: Option<(TypeRef, String, Span)>,
        value_var: (TypeRef, String, Span),
        key_name_span: Option<Span>,
        value_name_span: Span,
        iterable: Expression,
        body: Box<Statement>,
        span: Span,
    },
    While {
        condition: Expression,
        body: Box<Statement>,
        span: Span,
    },
    Return {
        value: Option<Expression>,
        span: Span,
    },
    Break(Span),
    Continue(Span),
    Delete {
        expression: Expression,
        span: Span,
    },
}

impl Statement {
    /// Get the span of this statement - will be used for LSP features like folding ranges
    #[allow(dead_code)]
    pub fn span(&self) -> &Span {
        match self {
            Statement::VariableDeclaration { span, .. } => span,
            Statement::Expression { span, .. } => span,
            Statement::Block { span, .. } => span,
            Statement::If { span, .. } => span,
            Statement::Switch { span, .. } => span,
            Statement::For { span, .. } => span,
            Statement::Foreach { span, .. } => span,
            Statement::While { span, .. } => span,
            Statement::Return { span, .. } => span,
            Statement::Break(span) => span,
            Statement::Continue(span) => span,
            Statement::Delete { span, .. } => span,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Method {
    pub modifiers: Vec<String>, // private, protected, static, override, proto, native
    pub return_type: TypeRef,
    pub name: String,
    pub name_span: Span,
    pub type_span: Span,
    pub parameters: Vec<Parameter>,
    pub body: Option<Statement>, // None for proto/native methods
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub modifiers: Vec<String>, // private, protected, static, const, ref, autoptr
    pub type_ref: TypeRef,
    pub name: String,
    pub name_span: Span,
    pub type_span: Span,
    pub initializer: Option<Expression>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Class {
    pub modifiers: Vec<String>, // modded
    pub name: String,
    pub name_span: Span,
    pub extends: Option<String>,
    pub extends_span: Option<Span>,
    #[allow(dead_code)] // Will be used for generic class support in LSP
    pub template_params: Vec<String>,
    pub methods: Vec<Method>,
    pub fields: Vec<Field>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EnumVariant {
    pub name: String,
    pub name_span: Span,
    pub value: Option<i64>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Enum {
    pub name: String,
    pub name_span: Span,
    #[allow(dead_code)] // Will be used for enum inheritance validation in LSP
    pub extends: Option<String>,
    pub extends_span: Option<Span>,
    pub variants: Vec<EnumVariant>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Typedef {
    pub name: String,
    pub name_span: Span,
    pub type_ref: TypeRef,
    pub type_span: Span,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum Declaration {
    Class(Class),
    Enum(Enum),
    Typedef(Typedef),
    Function(Box<Method>), // Global functions
    Variable(Field),       // Module-level variables (e.g. `static const string X = ...`)
}

#[derive(Debug, Clone)]
pub struct Program {
    pub declarations: Vec<Declaration>,
}

pub struct Parser {
    tokens: Vec<Token>,
    position: usize,
    errors: Vec<String>,
    warnings: Vec<String>,
    /// Extra non-moddable class names from LSP config (`nonModdableClasses`),
    /// merged with the calibrated static list via `is_non_moddable_engine_class`.
    extra_non_moddable_classes: HashSet<String>,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        let mut parser = Parser {
            tokens,
            position: 0,
            errors: Vec::new(),
            warnings: Vec::new(),
            extra_non_moddable_classes: HashSet::new(),
        };
        parser.skip_comments();
        parser
    }

    /// Provide additional non-moddable class names (from LSP settings); the
    /// calibrated `NON_MODDABLE_ENGINE_CLASSES` list is always checked too.
    pub fn set_non_moddable_classes(&mut self, classes: &HashSet<String>) {
        self.extra_non_moddable_classes = classes.clone();
    }

    pub fn parse(&mut self) -> Result<Program, String> {
        let mut declarations = Vec::new();

        while !self.is_at_end() {
            match self.parse_declaration() {
                Ok(decl) => declarations.push(decl),
                Err(e) => {
                    // Error recovery: skip to next likely declaration start
                    self.errors.push(e);
                    self.synchronize();
                }
            }
        }

        Ok(Program { declarations })
    }

    pub fn get_errors(&self) -> &[String] {
        &self.errors
    }

    pub fn get_warnings(&self) -> &[String] {
        &self.warnings
    }

    fn parse_declaration(&mut self) -> Result<Declaration, String> {
        // Skip modded registration attributes `[ClassName(...)]` before a
        // declaration (CF/Expansion framework registration syntax).
        while self.check(&TokenType::LeftBracket) {
            self.skip_bracketed_group();
            // A stray `;` after the attribute (`[attr];`).
            self.match_token(&[TokenType::Semicolon]);
        }

        let mut modifiers = Vec::new();

        // Parse modifiers
        while self.match_token(&[
            TokenType::Modded,
            TokenType::Private,
            TokenType::Protected,
            TokenType::Static,
            TokenType::Override,
            TokenType::Proto,
            TokenType::Native,
            TokenType::Const,
            TokenType::Ref,
            TokenType::Autoptr,
        ]) {
            if let Some(token) = self.previous() {
                modifiers.push(token.lexeme.clone());
            }
        }

        if self.check(&TokenType::Class) {
            self.parse_class(modifiers)
        } else if self.check(&TokenType::Enum) {
            self.parse_enum()
        } else if self.check(&TokenType::Typedef) {
            self.parse_typedef()
        } else {
            // Function or module-level variable (e.g. `static const string X = ...`).
            self.parse_function_or_global(modifiers)
        }
    }

    fn parse_class(&mut self, modifiers: Vec<String>) -> Result<Declaration, String> {
        let start = Position::from_token(self.current());
        self.consume(&TokenType::Class, "Expected 'class'")?;

        let name = self.consume_class_name()?;
        let name_span = token_span(self.previous().unwrap());

        // Non-moddable engine class: report a recoverable critical error at
        // parse time (the AST is still built; the server compiler would reject
        // `modded class <Name>`). Do not abort parsing.
        let is_modded = modifiers.iter().any(|m| m == "modded");
        let is_non_moddable = is_non_moddable_engine_class(&name)
            || self.extra_non_moddable_classes.contains(&name);
        if is_modded && is_non_moddable {
            self.errors.push(format!(
                "Engine class '{}' cannot be modded at line {}",
                name, name_span.start.line
            ));
        }

        // Parse template parameters
        let template_params = if self.match_token(&[TokenType::Less]) {
            self.parse_template_parameters()?
        } else {
            Vec::new()
        };

        // Parse extends
        let mut extends_span = None;
        let extends =
            if self.match_token(&[TokenType::Colon]) || self.match_token(&[TokenType::Extends]) {
                // The base can be a generic type: `class X : array<EffectArea>`.
                let base_start = Position::from_token(self.current());
                let base_type = self.parse_type()?;
                extends_span = Some(span_to_token_end(base_start, self.previous().unwrap()));
                Some(type_ref_base_name(&base_type))
            } else {
                None
            };

        // Check for forward declaration (class Name;)
        if self.match_token(&[TokenType::Semicolon]) {
            let end = Position::from_token(self.previous().unwrap());
            let span = Span::new(start, end);
            // Return empty class for forward declaration
            return Ok(Declaration::Class(Class {
                modifiers,
                name,
                name_span,
                extends,
                extends_span,
                template_params,
                methods: Vec::new(),
                fields: Vec::new(),
                span,
            }));
        }

        self.consume(&TokenType::LeftBrace, "Expected '{'")?;

        let mut methods = Vec::new();
        let mut fields = Vec::new();

        while !self.check(&TokenType::RightBrace) && !self.is_at_end() {
            match self.parse_class_member() {
                Ok((member_methods, member_fields)) => {
                    methods.extend(member_methods);
                    fields.extend(member_fields);
                }
                Err(e) => {
                    self.errors.push(e);
                    self.synchronize();
                }
            }
        }

        let end_line = self.current().line;
        let end_column = self.current().column;
        let end_offset = self.current().offset;
        self.consume(&TokenType::RightBrace, "Expected '}'")?;

        // Optional semicolon after class closing brace (config.cpp style)
        self.match_token(&[TokenType::Semicolon]);

        let end = Position::new(end_line, end_column, end_offset);
        let span = Span::new(start, end);

        Ok(Declaration::Class(Class {
            modifiers,
            name,
            name_span,
            extends,
            extends_span,
            template_params,
            methods,
            fields,
            span,
        }))
    }

    fn parse_template_parameters(&mut self) -> Result<Vec<String>, String> {
        let mut params = Vec::new();

        loop {
            self.consume_template_param_kind()?;
            params.push(self.consume_identifier("Expected template parameter name")?);

            if !self.match_token(&[TokenType::Comma]) {
                break;
            }
        }

        self.consume(&TokenType::Greater, "Expected '>'")?;
        Ok(params)
    }

    /// Consume a template parameter kind: `Class` (capital, tokenized as an
    /// identifier), `typename`, or the legacy lowercase `class`.
    fn consume_template_param_kind(&mut self) -> Result<(), String> {
        if self.match_token(&[TokenType::Typename, TokenType::Class]) {
            return Ok(());
        }
        let kind =
            self.consume_identifier("Expected 'Class' or 'typename' in template parameter")?;
        if kind == "Class" {
            Ok(())
        } else {
            Err(format!(
                "Expected 'Class' or 'typename' in template parameter, got '{}'",
                kind
            ))
        }
    }

    /// Consume a member name, handling destructors (`~ClassName`).
    fn consume_member_name(&mut self) -> Result<String, String> {
        if self.match_token(&[TokenType::BitwiseNot]) {
            let name = self.consume_identifier("Expected destructor name")?;
            Ok(format!("~{}", name))
        } else {
            self.consume_identifier("Expected member name")
        }
    }

    /// Consume an optional array suffix after a declared name: `[N]` or `[]`
    /// (e.g. `float arr[4];`) and wrap the declared type in `TypeRef::Array`.
    /// No-op when there is no `[`.
    fn consume_array_brackets(&mut self, type_ref: TypeRef) -> Result<TypeRef, String> {
        if !self.match_token(&[TokenType::LeftBracket]) {
            return Ok(type_ref);
        }
        let size = if !self.check(&TokenType::RightBracket) {
            if let Some(token) = self.current_opt() {
                match &token.token_type {
                    // size is an int literal `[4]` or a constant `[ZERO_PAD_SIZE]`.
                    TokenType::IntLiteral(n) => {
                        let n = *n as usize;
                        self.advance();
                        Some(n)
                    }
                    TokenType::Identifier(_) => {
                        self.advance();
                        None
                    }
                    _ => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        self.consume(&TokenType::RightBracket, "Expected ']' after '['")?;
        Ok(TypeRef::Array(Box::new(type_ref), size))
    }

    /// Consume a class name: usually an identifier, but in `1_core` the primitive
    /// value types are declared as `class bool`, `class int`, `class vector`, etc.
    fn consume_class_name(&mut self) -> Result<String, String> {
        if let Some(token) = self.current_opt() {
            let name = match &token.token_type {
                TokenType::Identifier(name) => name.clone(),
                TokenType::Bool => "bool".to_string(),
                TokenType::Int => "int".to_string(),
                TokenType::Float => "float".to_string(),
                TokenType::String => "string".to_string(),
                TokenType::Vector => "vector".to_string(),
                TokenType::Typename => "typename".to_string(),
                _ => return Err("Expected class name".to_string()),
            };
            self.advance();
            Ok(name)
        } else {
            Err("Expected class name".to_string())
        }
    }

    fn parse_class_member(&mut self) -> Result<(Vec<Method>, Vec<Field>), String> {
        // Skip `[attr]` before a member (e.g. `[NonSerialized()] private bool x;`).
        while self.check(&TokenType::LeftBracket) {
            self.skip_bracketed_group();
            // A stray `;` after the attribute (`[NonSerialized()];`).
            self.match_token(&[TokenType::Semicolon]);
        }

        let mut modifiers = Vec::new();

        // Parse modifiers, including soft modifiers tokenized as identifiers
        // (`proto external static ...`, `proto native owned external ...`).
        loop {
            if self.match_token(&[
                TokenType::Private,
                TokenType::Protected,
                TokenType::Static,
                TokenType::Override,
                TokenType::Proto,
                TokenType::Native,
                TokenType::Const,
                TokenType::Ref,
                TokenType::Autoptr,
            ]) {
                if let Some(token) = self.previous() {
                    modifiers.push(token.lexeme.clone());
                }
                continue;
            }
            let Some(token) = self.current_opt() else { break };
            let soft = match &token.token_type {
                TokenType::Identifier(name)
                    if matches!(
                        name.as_str(),
                        "volatile"
                            | "owned"
                            | "notnull"
                            | "obsolete"
                            | "reference"
                            | "event"
                            | "local"
                            | "sealed"
                            | "external"
                    ) =>
                {
                    Some(name.clone())
                }
                _ => None,
            };
            if let Some(name) = soft {
                modifiers.push(name);
                self.advance();
            } else {
                break;
            }
        }

        // Check for nested class declaration
        if self.check(&TokenType::Class) {
            let _class_decl = self.parse_class(modifiers)?;
            // For now, we ignore nested classes (config.cpp pattern)
            // They'll be stored as declarations but not as class members
            return Ok((vec![], vec![]));
        }

        // Check if this looks like a config.cpp style field (identifier followed by [ or =)
        // e.g., fieldName[]=value; or fieldName=value;
        if let Some(token) = self.current_opt()
            && let TokenType::Identifier(first_name) = &token.token_type
        {
            let first_name_clone = first_name.clone();
            let field_start = Position::from_token(token);
            let field_name_span = token_span(token);
            self.advance();

            // Check what comes after the identifier
            if self.check(&TokenType::LeftBracket) || self.check(&TokenType::Assign) {
                // This is a config-style field without explicit type
                // Treat the identifier as the field name with Auto type
                let is_array_field = self.match_token(&[TokenType::LeftBracket]);
                if is_array_field {
                    self.consume(&TokenType::RightBracket, "Expected ']' after '['")?;
                }
                let auto_type_span = Span::new(field_start.clone(), field_start.clone());
                let field = self.parse_field_rest(
                    modifiers,
                    TypeRef::Auto,
                    first_name_clone,
                    field_name_span,
                    auto_type_span,
                    field_start,
                )?;
                return Ok((vec![], vec![field]));
            }

            // Not a config-style field, so the first identifier was a type
            // We need to parse it as a type and then get the actual member name
            // Rewind one step to re-parse as type
            self.position -= 1;
        }

        // Standard Enforce Script: type name = value; or type name(...) { }
        let start = Position::from_token(self.current());
        let type_ref = self.parse_type()?;
        let type_span = span_to_token_end(start.clone(), self.previous().unwrap());
        let name = self.consume_member_name()?;
        let name_span = token_span(self.previous().unwrap());

        // Array field: `float arr[4];` or `float arr[];`
        let type_ref = self.consume_array_brackets(type_ref)?;

        // Check if it's a method (has parentheses)
        if self.check(&TokenType::LeftParen) {
            let method =
                self.parse_method_rest(modifiers, type_ref, name, name_span, type_span, start)?;
            Ok((vec![method], vec![]))
        } else {
            // It's a field
            let field =
                self.parse_field_rest(modifiers, type_ref, name, name_span, type_span, start)?;
            Ok((vec![], vec![field]))
        }
    }

    fn parse_method_rest(
        &mut self,
        modifiers: Vec<String>,
        return_type: TypeRef,
        name: String,
        name_span: Span,
        type_span: Span,
        start: Position,
    ) -> Result<Method, String> {
        self.consume(&TokenType::LeftParen, "Expected '('")?;

        let parameters = if !self.check(&TokenType::RightParen) {
            self.parse_parameters()?
        } else {
            Vec::new()
        };

        self.consume(&TokenType::RightParen, "Expected ')'")?;

        // Determine the body and the declaration's end position. Capture the end
        // from the token we actually consume (not `previous()`, which can point
        // at a following comment after `advance()` skips comments).
        let (body, end) = if self.check(&TokenType::LeftBrace) {
            let body = self.parse_block()?;
            let end = Position::from_token(self.previous().unwrap());
            // Optional trailing `;` after an empty method body (`bool Send() {};`).
            self.match_token(&[TokenType::Semicolon]);
            (Some(body), end)
        } else if self.check(&TokenType::Semicolon) {
            let end = Position::from_token(self.current());
            self.advance();
            (None, end)
        } else {
            return Err("Expected '{' or ';' after method declaration".to_string());
        };

        let span = Span::new(start, end);

        Ok(Method {
            modifiers,
            return_type,
            name,
            name_span,
            type_span,
            parameters,
            body,
            span,
        })
    }

    fn parse_field_rest(
        &mut self,
        modifiers: Vec<String>,
        type_ref: TypeRef,
        name: String,
        name_span: Span,
        type_span: Span,
        start: Position,
    ) -> Result<Field, String> {
        let initializer = if self.match_token(&[TokenType::Assign]) {
            Some(self.parse_expression()?)
        } else {
            None
        };

        // Capture the ';' position explicitly (not `previous()`, which `advance()`
        // may move past a following comment).
        let end = Position::from_token(self.current());
        self.consume_semicolon_or_asi();

        let span = Span::new(start, end);

        Ok(Field {
            modifiers,
            type_ref,
            name,
            name_span,
            type_span,
            initializer,
            span,
        })
    }

    fn parse_enum(&mut self) -> Result<Declaration, String> {
        let start = Position::from_token(self.current());
        self.consume(&TokenType::Enum, "Expected 'enum'")?;

        let name = self.consume_identifier("Expected enum name")?;
        let name_span = token_span(self.previous().unwrap());

        let mut extends_span = None;
        let extends = if self.match_token(&[TokenType::Colon]) {
            let ext_start = Position::from_token(self.current());
            let ext_name = self.consume_identifier("Expected base enum name")?;
            extends_span = Some(span_to_token_end(ext_start, self.previous().unwrap()));
            Some(ext_name)
        } else {
            None
        };

        self.consume(&TokenType::LeftBrace, "Expected '{'")?;

        let mut variants = Vec::new();
        let mut next_value = 0i64;

        while !self.check(&TokenType::RightBrace) && !self.is_at_end() {
            let variant_start = Position::from_token(self.current());
            let variant_name = self.consume_identifier("Expected enum variant name")?;
            let variant_name_span = token_span(self.previous().unwrap());

            let value = if self.match_token(&[TokenType::Assign]) {
                // The value may be a bitwise mask (`A | B | C`), a negative int,
                // or a reference to another variant — parse a full expression.
                let expr = self.parse_expression()?;
                match expr {
                    Expression::IntLiteral(val, _) => {
                        next_value = val + 1;
                        Some(val)
                    }
                    _ => None, // non-computable value (mask / reference)
                }
            } else {
                let val = next_value;
                next_value += 1;
                Some(val)
            };

            let variant_end = Position::from_token(self.previous().unwrap());
            variants.push(EnumVariant {
                name: variant_name,
                name_span: variant_name_span,
                value,
                span: Span::new(variant_start, variant_end),
            });

            // Consume the optional comma. Tolerate a missing comma between
            // variants (some vanilla enums are newline-separated, e.g.
            // `CMD_ACTIONMOD_WASHFACE` followed directly by the next variant);
            // the while-loop condition stops at `}`/EOF.
            self.match_token(&[TokenType::Comma]);
        }

        let end_line = self.current().line;
        let end_column = self.current().column;
        let end_offset = self.current().offset;
        self.consume(&TokenType::RightBrace, "Expected '}'")?;

        // Optional semicolon after enum closing brace (DayZ style `enum X { ... };`)
        self.match_token(&[TokenType::Semicolon]);

        let end = Position::new(end_line, end_column, end_offset);
        let span = Span::new(start, end);

        Ok(Declaration::Enum(Enum {
            name,
            name_span,
            extends,
            extends_span,
            variants,
            span,
        }))
    }

    fn parse_typedef(&mut self) -> Result<Declaration, String> {
        let start = Position::from_token(self.current());
        self.consume(&TokenType::Typedef, "Expected 'typedef'")?;

        let type_start = Position::from_token(self.current());
        let type_ref = self.parse_type()?;
        let type_span = span_to_token_end(type_start, self.previous().unwrap());
        let name = self.consume_identifier("Expected typedef name")?;
        let name_span = token_span(self.previous().unwrap());

        self.consume_semicolon_or_asi();

        let end = Position::from_token(self.previous().unwrap());
        let span = Span::new(start, end);

        Ok(Declaration::Typedef(Typedef {
            name,
            name_span,
            type_ref,
            type_span,
            span,
        }))
    }

    fn parse_function_or_global(&mut self, modifiers: Vec<String>) -> Result<Declaration, String> {
        let start = Position::from_token(self.current());
        let type_ref = self.parse_type()?;
        let type_span = span_to_token_end(start.clone(), self.previous().unwrap());
        let name = self.consume_identifier("Expected function or variable name")?;
        let name_span = token_span(self.previous().unwrap());

        // Array variable: `const string X[1] = ...` (the `[N]` follows the name).
        let type_ref = self.consume_array_brackets(type_ref)?;

        // A following '(' marks a function; otherwise it's a module-level variable
        // (e.g. `static const string DM_BOTORAMA_VERSION = "3.521";`).
        if self.check(&TokenType::LeftParen) {
            let method =
                self.parse_method_rest(modifiers, type_ref, name, name_span, type_span, start)?;
            Ok(Declaration::Function(Box::new(method)))
        } else {
            let field =
                self.parse_field_rest(modifiers, type_ref, name, name_span, type_span, start)?;
            Ok(Declaration::Variable(field))
        }
    }

    fn parse_parameters(&mut self) -> Result<Vec<Parameter>, String> {
        let mut parameters = Vec::new();

        loop {
            let mut modifiers = Vec::new();

            while self.match_token(&[TokenType::Out, TokenType::Inout, TokenType::Ref]) {
                if let Some(token) = self.previous() {
                    modifiers.push(token.lexeme.clone());
                }
            }

            let start = Position::from_token(self.current());
            let type_ref = self.parse_type()?;
            let type_span = span_to_token_end(start.clone(), self.previous().unwrap());
            let name = self.consume_identifier("Expected parameter name")?;
            let name_span = token_span(self.previous().unwrap());

            // Array parameter: `out vector mat[3]`, `float arr[]`.
            let type_ref = self.consume_array_brackets(type_ref)?;

            let default_value = if self.match_token(&[TokenType::Assign]) {
                Some(self.parse_expression()?)
            } else {
                None
            };

            let end = Position::from_token(self.previous().unwrap());
            let span = Span::new(start, end);

            parameters.push(Parameter {
                modifiers,
                type_ref,
                name,
                name_span,
                type_span,
                default_value,
                span,
            });

            if !self.match_token(&[TokenType::Comma]) {
                break;
            }
        }

        Ok(parameters)
    }

    fn parse_type(&mut self) -> Result<TypeRef, String> {
        if self.match_token(&[TokenType::Auto]) {
            return Ok(TypeRef::Auto);
        }

        let mut modifiers = Vec::new();
        loop {
            if self.match_token(&[TokenType::Ref, TokenType::Autoptr, TokenType::Out, TokenType::Inout]) {
                if let Some(token) = self.previous() {
                    modifiers.push(token.lexeme.clone());
                }
                continue;
            }
            // Type modifiers tokenized as identifiers (`volatile`, `owned`,
            // `notnull`, `obsolete`).
            if let Some(token) = self.current_opt()
                && let TokenType::Identifier(name) = &token.token_type
                && matches!(name.as_str(), "volatile" | "owned" | "notnull" | "obsolete" | "reference" | "event" | "local" | "sealed" | "external")
            {
                modifiers.push(name.clone());
                self.advance();
                continue;
            }
            break;
        }

        let base_type = if self.match_token(&[
            TokenType::Void,
            TokenType::Int,
            TokenType::Float,
            TokenType::Bool,
            TokenType::String,
            TokenType::Vector,
            TokenType::Typename,
        ]) {
            let token = self.previous().unwrap();
            TypeRef::Primitive(token.lexeme.clone())
        } else if let Some(token) = self.current_opt() {
            if let TokenType::Identifier(name) = &token.token_type {
                let type_name = name.clone();
                self.advance();

                // Check for template parameters
                if self.match_token(&[TokenType::Less]) {
                    let params = self.parse_type_parameters()?;
                    self.consume_gt("Expected '>'")?;
                    TypeRef::Template(type_name, params)
                } else {
                    TypeRef::Class(type_name)
                }
            } else {
                return Err(format!("Expected type, got {:?}", token.token_type));
            }
        } else {
            return Err("Expected type".to_string());
        };

        // Check for array brackets
        if self.match_token(&[TokenType::LeftBracket]) {
            let size = if !self.check(&TokenType::RightBracket) {
                if let Some(token) = self.current_opt() {
                    if let TokenType::IntLiteral(n) = token.token_type {
                        self.advance();
                        Some(n as usize)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            self.consume(&TokenType::RightBracket, "Expected ']'")?;
            Ok(TypeRef::Array(Box::new(base_type), size))
        } else {
            Ok(base_type)
        }
    }

    fn parse_type_parameters(&mut self) -> Result<Vec<TypeRef>, String> {
        let mut params = Vec::new();

        loop {
            params.push(self.parse_type()?);

            if !self.match_token(&[TokenType::Comma]) {
                break;
            }
        }

        Ok(params)
    }

    fn parse_block(&mut self) -> Result<Statement, String> {
        let start = Position::from_token(self.current());
        self.consume(&TokenType::LeftBrace, "Expected '{'")?;

        let mut statements = Vec::new();

        while !self.check(&TokenType::RightBrace) && !self.is_at_end() {
            match self.parse_statement() {
                Ok(stmt) => statements.push(stmt),
                Err(e) => {
                    self.errors.push(e);
                    self.synchronize();
                }
            }
        }

        let end_line = self.current().line;
        let end_column = self.current().column;
        let end_offset = self.current().offset;
        self.consume(&TokenType::RightBrace, "Expected '}'")?;

        let end = Position::new(end_line, end_column, end_offset);
        let span = Span::new(start, end);

        Ok(Statement::Block { statements, span })
    }

    fn parse_statement(&mut self) -> Result<Statement, String> {
        // Empty statement: a lone `;` (e.g. a stray `;;` after a statement).
        if self.check(&TokenType::Semicolon) {
            let pos = Position::from_token(self.current());
            self.advance();
            return Ok(Statement::Block {
                statements: Vec::new(),
                span: Span::new(pos.clone(), pos),
            });
        }

        if self.match_token(&[TokenType::If]) {
            self.parse_if_statement()
        } else if self.match_token(&[TokenType::Switch]) {
            self.parse_switch_statement()
        } else if self.match_token(&[TokenType::For]) {
            self.parse_for_statement()
        } else if self.match_token(&[TokenType::Foreach]) {
            self.parse_foreach_statement()
        } else if self.match_token(&[TokenType::While]) {
            self.parse_while_statement()
        } else if self.match_token(&[TokenType::Return]) {
            self.parse_return_statement()
        } else if self.match_token(&[TokenType::Break]) {
            let start = Position::from_token(self.previous().unwrap());
            self.consume_semicolon_or_asi();
            let end = Position::from_token(self.previous().unwrap());
            Ok(Statement::Break(Span::new(start, end)))
        } else if self.match_token(&[TokenType::Continue]) {
            let start = Position::from_token(self.previous().unwrap());
            self.consume_semicolon_or_asi();
            let end = Position::from_token(self.previous().unwrap());
            Ok(Statement::Continue(Span::new(start, end)))
        } else if self.match_token(&[TokenType::Delete]) {
            self.parse_delete_statement()
        } else if self.check(&TokenType::LeftBrace) {
            self.parse_block()
        } else {
            self.parse_variable_declaration_or_expression()
        }
    }

    fn parse_variable_declaration_or_expression(&mut self) -> Result<Statement, String> {
        let start_pos = self.position;

        // Try to parse as variable declaration
        let mut modifiers = Vec::new();
        while self.match_token(&[
            TokenType::Const,
            TokenType::Static,
            TokenType::Ref,
            TokenType::Autoptr,
        ]) {
            if let Some(token) = self.previous() {
                modifiers.push(token.lexeme.clone());
            }
        }

        // Check if next is a type
        if self.is_type_start() {
            let start = Position::from_token(self.current());
            let type_ref = self.parse_type()?;
            let type_span = span_to_token_end(start.clone(), self.previous().unwrap());
            let name = self.consume_identifier("Expected variable name")?;
            let name_span = token_span(self.previous().unwrap());

            // Array variable: `float arr[4];`
            let type_ref = self.consume_array_brackets(type_ref)?;

            // Default-constructor call: `Type name();`
            // (e.g. `array<ref RaycastRVResult> results();`).
            if self.check(&TokenType::LeftParen) && self.next_is(&TokenType::RightParen) {
                self.advance(); // '('
                self.advance(); // ')'
            }

            let mut declarators = Vec::new();
            let mut name_spans = vec![name_span];
            let initializer = if self.match_token(&[TokenType::Assign]) {
                Some(self.parse_expression()?)
            } else {
                None
            };
            declarators.push((name, initializer));

            // Multi-variable declaration: `vector a, b, c;` or `int i = 0, nr = N;`
            // — collect each extra name with its optional initializer.
            while self.match_token(&[TokenType::Comma]) {
                let extra_name = self.consume_identifier("Expected variable name")?;
                name_spans.push(token_span(self.previous().unwrap()));
                let extra_init = if self.match_token(&[TokenType::Assign]) {
                    Some(self.parse_expression()?)
                } else {
                    None
                };
                declarators.push((extra_name, extra_init));
            }

            self.consume_semicolon_or_asi();
            let end = Position::from_token(self.previous().unwrap());

            return Ok(Statement::VariableDeclaration {
                modifiers,
                type_ref,
                type_span,
                declarators,
                name_spans,
                span: Span::new(start, end),
            });
        }

        // Otherwise parse as expression statement
        self.position = start_pos; // Backtrack
        let start = Position::from_token(self.current());
        let expression = self.parse_expression()?;
        // Tolerate a missing `;` when the statement is incomplete (e.g. `this.`
        // while the editor awaits a member name) — the next token is `}` or EOF.
        if !self.check(&TokenType::RightBrace) && !self.is_at_end() {
            self.consume_semicolon_or_asi();
        }
        let end = Position::from_token(self.previous().unwrap());

        Ok(Statement::Expression {
            expression,
            span: Span::new(start, end),
        })
    }

    fn is_type_start(&self) -> bool {
        if let Some(token) = self.current_opt() {
            match &token.token_type {
                TokenType::Void
                | TokenType::Int
                | TokenType::Float
                | TokenType::Bool
                | TokenType::String
                | TokenType::Vector
                | TokenType::Typename
                | TokenType::Auto => true,
                // A leading identifier is a type only in a `Type name` declaration;
                // otherwise it begins an expression statement (`x = 1;`, `obj.M()`).
                TokenType::Identifier(_) => self.identifier_starts_declaration(),
                _ => false,
            }
        } else {
            false
        }
    }

    /// Starting at a leading identifier, determine whether it begins a `Type name`
    /// declaration (optionally `Type<...>` or `Type[...]`) rather than an expression
    /// statement. A declaration is always followed by the variable name.
    fn identifier_starts_declaration(&self) -> bool {
        let n = self.tokens.len();
        let mut i = self.position + 1;

        // Skip comments
        while i < n && matches!(self.tokens[i].token_type, TokenType::Comment(_)) {
            i += 1;
        }

        // Skip template arguments: `Type<...>`
        if i < n && matches!(self.tokens[i].token_type, TokenType::Less) {
            let mut depth = 1usize;
            i += 1;
            while i < n && depth > 0 {
                match &self.tokens[i].token_type {
                    TokenType::Less => depth += 1,
                    TokenType::Greater => depth -= 1,
                    // Nested generics `map<string, ref array<int>>` — a `>>`
                    // closes two template lists.
                    TokenType::RightShift => depth = depth.saturating_sub(2),
                    _ => {}
                }
                i += 1;
            }
        }

        // Skip array bounds: `Type[...]`
        loop {
            while i < n && matches!(self.tokens[i].token_type, TokenType::Comment(_)) {
                i += 1;
            }
            if i < n && matches!(self.tokens[i].token_type, TokenType::LeftBracket) {
                let mut depth = 1usize;
                i += 1;
                while i < n && depth > 0 {
                    match &self.tokens[i].token_type {
                        TokenType::LeftBracket => depth += 1,
                        TokenType::RightBracket => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
            } else {
                break;
            }
        }

        // Skip comments before the variable name
        while i < n && matches!(self.tokens[i].token_type, TokenType::Comment(_)) {
            i += 1;
        }

        // A declaration ends with the variable name.
        i < n && matches!(self.tokens[i].token_type, TokenType::Identifier(_))
    }

    /// Whether the current position is a generic type access `Identifier<T>.` —
    /// an identifier, then template args, then a `.` (static access on a generic
    /// type, e.g. `JsonFileLoader<T>.SaveFile(...)`).
    fn is_generic_type_access(&self) -> bool {
        let n = self.tokens.len();
        let Some(tok) = self.current_opt() else {
            return false;
        };
        if !matches!(tok.token_type, TokenType::Identifier(_)) {
            return false;
        }
        let mut i = self.position + 1;
        if i >= n || !matches!(self.tokens[i].token_type, TokenType::Less) {
            return false;
        }
        let mut depth = 0usize;
        while i < n {
            match &self.tokens[i].token_type {
                TokenType::Less => depth += 1,
                TokenType::Greater => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                // Nested generics `A<B<C>>.` — a `>>` closes two lists.
                TokenType::RightShift => {
                    depth = depth.saturating_sub(2);
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        i + 1 < n && matches!(self.tokens[i + 1].token_type, TokenType::Dot)
    }

    /// Parse a statement, or an empty block when the body was removed by
    /// preprocessor `#ifdef` (e.g. `if (cond) #ifdef X stmt #endif` with X undefined).
    fn parse_statement_or_empty(&mut self) -> Result<Statement, String> {
        if self.check(&TokenType::RightBrace) || self.check(&TokenType::Else) {
            let pos = Position::from_token(self.current());
            return Ok(Statement::Block {
                statements: Vec::new(),
                span: Span::new(pos.clone(), pos),
            });
        }
        self.parse_statement()
    }

    fn parse_if_statement(&mut self) -> Result<Statement, String> {
        let start = Position::from_token(self.previous().unwrap());

        self.consume(&TokenType::LeftParen, "Expected '(' after 'if'")?;
        let condition = self.parse_expression()?;
        self.consume(&TokenType::RightParen, "Expected ')'")?;

        let then_branch = Box::new(self.parse_statement_or_empty()?);

        let else_branch = if self.match_token(&[TokenType::Else]) {
            Some(Box::new(self.parse_statement_or_empty()?))
        } else {
            None
        };

        let end = Position::from_token(self.previous().unwrap());
        let span = Span::new(start, end);

        Ok(Statement::If {
            condition,
            then_branch,
            else_branch,
            span,
        })
    }

    fn parse_switch_statement(&mut self) -> Result<Statement, String> {
        let start = Position::from_token(self.previous().unwrap());

        self.consume(&TokenType::LeftParen, "Expected '(' after 'switch'")?;
        let expression = self.parse_expression()?;
        self.consume(&TokenType::RightParen, "Expected ')'")?;
        self.consume(&TokenType::LeftBrace, "Expected '{'")?;

        // Enforce allows statements/declarations before the first `case`
        // label (they run in the switch's own scope, e.g.
        // `switch (x) { float level = 0; case A: ... }`).
        let mut pre_case_statements = Vec::new();
        while !self.check(&TokenType::RightBrace)
            && !self.is_at_end()
            && !self.check(&TokenType::Case)
            && !self.check(&TokenType::Default)
        {
            pre_case_statements.push(self.parse_statement()?);
        }

        let mut cases = Vec::new();

        while !self.check(&TokenType::RightBrace) && !self.is_at_end() {
            if self.match_token(&[TokenType::Case]) {
                let case_expr = self.parse_expression()?;
                self.consume(&TokenType::Colon, "Expected ':' after case")?;

                let mut case_statements = Vec::new();
                while !self.check(&TokenType::Case)
                    && !self.check(&TokenType::Default)
                    && !self.check(&TokenType::RightBrace)
                {
                    case_statements.push(self.parse_statement()?);
                }

                cases.push((Some(case_expr), case_statements));
            } else if self.match_token(&[TokenType::Default]) {
                self.consume(&TokenType::Colon, "Expected ':' after default")?;

                let mut case_statements = Vec::new();
                while !self.check(&TokenType::Case)
                    && !self.check(&TokenType::Default)
                    && !self.check(&TokenType::RightBrace)
                {
                    case_statements.push(self.parse_statement()?);
                }

                cases.push((None, case_statements));
            } else {
                break;
            }
        }

        let end_line = self.current().line;
        let end_column = self.current().column;
        let end_offset = self.current().offset;
        self.consume(&TokenType::RightBrace, "Expected '}'")?;

        let end = Position::new(end_line, end_column, end_offset);
        let span = Span::new(start, end);

        Ok(Statement::Switch {
            expression,
            pre_case_statements,
            cases,
            span,
        })
    }

    fn parse_for_statement(&mut self) -> Result<Statement, String> {
        let start = Position::from_token(self.previous().unwrap());

        self.consume(&TokenType::LeftParen, "Expected '(' after 'for'")?;

        let initializer = if self.match_token(&[TokenType::Semicolon]) {
            None
        } else {
            Some(Box::new(self.parse_variable_declaration_or_expression()?))
        };

        let condition = if !self.check(&TokenType::Semicolon) {
            Some(self.parse_expression()?)
        } else {
            None
        };
        self.consume_semicolon_or_asi();

        // Tolerate extra `;` before `)` (vanilla `for (...; ...;;)` treats the
        // increment as empty).
        while self.check(&TokenType::Semicolon) {
            self.advance();
        }
        let increment = if !self.check(&TokenType::RightParen) {
            Some(self.parse_expression()?)
        } else {
            None
        };
        self.consume(&TokenType::RightParen, "Expected ')'")?;

        let body = Box::new(self.parse_statement()?);

        let end = Position::from_token(self.previous().unwrap());
        let span = Span::new(start, end);

        Ok(Statement::For {
            initializer,
            condition,
            increment,
            body,
            span,
        })
    }

    fn parse_foreach_statement(&mut self) -> Result<Statement, String> {
        let start = Position::from_token(self.previous().unwrap());

        self.consume(&TokenType::LeftParen, "Expected '(' after 'foreach'")?;

        // Parse loop variables
        let first_start = Position::from_token(self.current());
        let first_type = self.parse_type()?;
        let first_type_span = span_to_token_end(first_start.clone(), self.previous().unwrap());
        let first_name = self.consume_identifier("Expected variable name")?;
        let first_name_span = token_span(self.previous().unwrap());
        let first_end = Position::from_token(self.previous().unwrap());
        let first_span = Span::new(first_start, first_end);

        let (key_var, value_var, key_name_span, value_name_span, _value_type_span) =
            if self.match_token(&[TokenType::Comma]) {
                // Two variables: key and value
                let value_start = Position::from_token(self.current());
                let value_type = self.parse_type()?;
                let value_type_span = span_to_token_end(value_start.clone(), self.previous().unwrap());
                let value_name = self.consume_identifier("Expected variable name")?;
                let value_name_span = token_span(self.previous().unwrap());
                let value_end = Position::from_token(self.previous().unwrap());
                let value_span = Span::new(value_start, value_end);
                (
                    Some((first_type, first_name, first_span)),
                    (value_type, value_name, value_span),
                    Some(first_name_span),
                    value_name_span,
                    value_type_span,
                )
            } else {
                // One variable: just value
                (
                    None,
                    (first_type, first_name, first_span),
                    None,
                    first_name_span,
                    first_type_span.clone(),
                )
            };

        self.consume(&TokenType::Colon, "Expected ':' in foreach")?;
        let iterable = self.parse_expression()?;
        self.consume(&TokenType::RightParen, "Expected ')'")?;

        let body = Box::new(self.parse_statement()?);

        let end = Position::from_token(self.previous().unwrap());
        let span = Span::new(start, end);

        Ok(Statement::Foreach {
            key_var,
            value_var,
            key_name_span,
            value_name_span,
            iterable,
            body,
            span,
        })
    }

    fn parse_while_statement(&mut self) -> Result<Statement, String> {
        let start = Position::from_token(self.previous().unwrap());

        self.consume(&TokenType::LeftParen, "Expected '(' after 'while'")?;
        let condition = self.parse_expression()?;
        self.consume(&TokenType::RightParen, "Expected ')'")?;

        let body = Box::new(self.parse_statement()?);

        let end = Position::from_token(self.previous().unwrap());
        let span = Span::new(start, end);

        Ok(Statement::While {
            condition,
            body,
            span,
        })
    }

    fn parse_return_statement(&mut self) -> Result<Statement, String> {
        let start = Position::from_token(self.previous().unwrap());

        let value = if !self.check(&TokenType::Semicolon) {
            Some(self.parse_expression()?)
        } else {
            None
        };

        self.consume_semicolon_or_asi();
        let end = Position::from_token(self.previous().unwrap());

        Ok(Statement::Return {
            value,
            span: Span::new(start, end),
        })
    }

    fn parse_delete_statement(&mut self) -> Result<Statement, String> {
        let start = Position::from_token(self.previous().unwrap());
        let expression = self.parse_expression()?;
        self.consume_semicolon_or_asi();
        let end = Position::from_token(self.previous().unwrap());

        Ok(Statement::Delete {
            expression,
            span: Span::new(start, end),
        })
    }

    fn parse_expression(&mut self) -> Result<Expression, String> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Result<Expression, String> {
        let expr = self.parse_ternary()?;

        if self.match_token(&[
            TokenType::Assign,
            TokenType::PlusAssign,
            TokenType::MinusAssign,
            TokenType::StarAssign,
            TokenType::SlashAssign,
            TokenType::OrAssign,
            TokenType::AndAssign,
            TokenType::XorAssign,
            TokenType::LeftShiftAssign,
            TokenType::RightShiftAssign,
        ]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_assignment()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());

            return Ok(Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            });
        }

        Ok(expr)
    }

    fn parse_ternary(&mut self) -> Result<Expression, String> {
        let expr = self.parse_logical_or()?;

        if self.match_token(&[TokenType::Question]) {
            let then_expr = self.parse_expression()?;
            self.consume(&TokenType::Colon, "Expected ':' in ternary expression")?;
            let else_expr = self.parse_ternary()?;
            let span = Span::new(expr.span().start.clone(), else_expr.span().end.clone());

            return Ok(Expression::Ternary {
                condition: Box::new(expr),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
                span,
            });
        }

        Ok(expr)
    }

    fn parse_logical_or(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_logical_and()?;

        while self.match_token(&[TokenType::LogicalOr]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_logical_and()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_logical_and(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_bitwise_or()?;

        while self.match_token(&[TokenType::LogicalAnd]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_bitwise_or()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_bitwise_or(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_bitwise_xor()?;

        while self.match_token(&[TokenType::BitwiseOr]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_bitwise_xor()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_bitwise_xor(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_bitwise_and()?;

        while self.match_token(&[TokenType::BitwiseXor]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_bitwise_and()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_bitwise_and(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_equality()?;

        while self.match_token(&[TokenType::BitwiseAnd]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_equality()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_equality(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_comparison()?;

        while self.match_token(&[TokenType::Equal, TokenType::NotEqual]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_comparison()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_comparison(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_shift()?;

        while self.match_token(&[
            TokenType::Greater,
            TokenType::GreaterEqual,
            TokenType::Less,
            TokenType::LessEqual,
        ]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_shift()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_shift(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_term()?;

        while self.match_token(&[TokenType::LeftShift, TokenType::RightShift]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_term()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_term(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_factor()?;

        while self.match_token(&[TokenType::Plus, TokenType::Minus]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_factor()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_factor(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_unary()?;

        while self.match_token(&[TokenType::Star, TokenType::Slash, TokenType::Percent]) {
            let operator = self.previous().unwrap().lexeme.clone();
            let right = self.parse_unary()?;
            let span = Span::new(expr.span().start.clone(), right.span().end.clone());
            expr = Expression::Binary {
                left: Box::new(expr),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expression, String> {
        if self.match_token(&[
            TokenType::Not,
            TokenType::Minus,
            TokenType::BitwiseNot,
            TokenType::Increment,
            TokenType::Decrement,
        ]) {
            let start = Position::from_token(self.previous().unwrap());
            let operator = self.previous().unwrap().lexeme.clone();
            let operand = Box::new(self.parse_unary()?);
            let end = operand.span().end.clone();
            let span = Span::new(start, end);
            return Ok(Expression::Unary {
                operator,
                operand,
                span,
            });
        }

        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expression, String> {
        let mut expr = self.parse_primary()?;

        loop {
            if self.match_token(&[TokenType::LeftParen]) {
                let arguments = self.parse_arguments()?;
                let end_line = self.current().line;
                let end_column = self.current().column;
                let end_offset = self.current().offset;
                self.consume(&TokenType::RightParen, "Expected ')'")?;
                let span = Span::new(
                    expr.span().start.clone(),
                    Position::new(end_line, end_column, end_offset),
                );
                expr = Expression::Call {
                    callee: Box::new(expr),
                    arguments,
                    span,
                };
            } else if self.match_token(&[TokenType::Dot]) {
                // `.!` — a negated member access: `obj.!Method()` == `!obj.Method()`.
                let negate = self.match_token(&[TokenType::Not]);
                // Tolerate an incomplete member access (`obj.` with no member typed
                // yet, e.g. while the editor is awaiting completion): use an empty
                // member name instead of failing the whole statement.
                let member_start = Position::from_token(self.current());
                let member = if matches!(
                    self.current_opt().map(|t| &t.token_type),
                    Some(TokenType::Identifier(_)) | Some(TokenType::Default)
                ) {
                    self.consume_identifier("Expected member name")?
                } else {
                    String::new()
                };
                let member_span = if member.is_empty() {
                    Span::new(member_start.clone(), member_start)
                } else {
                    token_span(self.previous().unwrap())
                };
                let start = expr.span().start.clone();
                // Span must cover the member too (not just up to its start), so
                // go-to-definition/hover can resolve `obj.member` at the member.
                let prev = self.previous().unwrap();
                let end = Position::new(
                    prev.line,
                    prev.column + prev.lexeme.chars().count(),
                    prev.offset + prev.lexeme.chars().count(),
                );
                let mut result = Expression::MemberAccess {
                    object: Box::new(expr),
                    member,
                    member_span,
                    span: Span::new(start.clone(), end.clone()),
                };
                if negate {
                    result = Expression::Unary {
                        operator: "!".to_string(),
                        operand: Box::new(result),
                        span: Span::new(start, end),
                    };
                }
                expr = result;
            } else if self.match_token(&[TokenType::LeftBracket]) {
                let index = Box::new(self.parse_expression()?);
                let end_line = self.current().line;
                let end_column = self.current().column;
                let end_offset = self.current().offset;
                self.consume(&TokenType::RightBracket, "Expected ']'")?;
                let span = Span::new(
                    expr.span().start.clone(),
                    Position::new(end_line, end_column, end_offset),
                );
                expr = Expression::Index {
                    object: Box::new(expr),
                    index,
                    span,
                };
            } else if self.match_token(&[TokenType::Increment, TokenType::Decrement]) {
                let operator = self.previous().unwrap().lexeme.clone();
                let span = Span::new(
                    expr.span().start.clone(),
                    Position::from_token(self.previous().unwrap()),
                );
                expr = Expression::Unary {
                    operator: format!("post{}", operator),
                    operand: Box::new(expr),
                    span,
                };
            } else {
                break;
            }
        }

        Ok(expr)
    }

    fn parse_arguments(&mut self) -> Result<Vec<Expression>, String> {
        let mut arguments = Vec::new();

        if !self.check(&TokenType::RightParen) {
            loop {
                arguments.push(self.parse_expression()?);

                if !self.match_token(&[TokenType::Comma]) {
                    break;
                }
                // Trailing comma: `f(a, b,)` — break if `)` follows.
                if self.check(&TokenType::RightParen) {
                    break;
                }
            }
        }

        Ok(arguments)
    }

    fn parse_primary(&mut self) -> Result<Expression, String> {
        if self.match_token(&[TokenType::True]) {
            let token = self.previous().unwrap();
            return Ok(Expression::BoolLiteral(true, Span::from_token(token)));
        }

        if self.match_token(&[TokenType::False]) {
            let token = self.previous().unwrap();
            return Ok(Expression::BoolLiteral(false, Span::from_token(token)));
        }

        if self.match_token(&[TokenType::Null]) {
            let token = self.previous().unwrap();
            return Ok(Expression::NullLiteral(Span::from_token(token)));
        }

        if self.match_token(&[TokenType::This]) {
            let token = self.previous().unwrap();
            return Ok(Expression::This(Span::from_token(token)));
        }

        if self.match_token(&[TokenType::Super]) {
            let token = self.previous().unwrap();
            return Ok(Expression::Super(Span::from_token(token)));
        }

        // Generic type access: `Identifier<T>.member` (static access on a generic type).
        if self.is_generic_type_access() {
            let start = Position::from_token(self.current());
            let type_ref = self.parse_type()?;
            let end = Position::from_token(self.previous().unwrap());
            return Ok(Expression::TypeRef(type_ref, Span::new(start, end)));
        }

        if let Some(token) = self.current_opt() {
            match &token.token_type {
                TokenType::IntLiteral(n) => {
                    let value = *n;
                    let span = Span::from_token(token);
                    self.advance();
                    return Ok(Expression::IntLiteral(value, span));
                }
                TokenType::FloatLiteral(f) => {
                    let value = *f;
                    let span = Span::from_token(token);
                    self.advance();
                    return Ok(Expression::FloatLiteral(value, span));
                }
                TokenType::StringLiteral(s) => {
                    let value = s.clone();
                    let span = Span::from_token(token);
                    self.advance();

                    // A vector literal has the form `"x y z"` where all three
                    // components are numbers. Arbitrary 3-word strings
                    // (`"error: value ="`) are ordinary string literals.
                    let parts: Vec<&str> = value.split_whitespace().collect();
                    if parts.len() == 3 && parts.iter().all(|p| p.parse::<f64>().is_ok()) {
                        return Ok(Expression::VectorLiteral(value, span));
                    }
                    return Ok(Expression::StringLiteral(value, span));
                }
                TokenType::Identifier(name) => {
                    let identifier = name.clone();
                    let span = Span::from_token(token);
                    self.advance();
                    return Ok(Expression::Identifier(identifier, span));
                }
                // A primitive type keyword used as a value (a `typename` object):
                // `x.GetVariableType(i) != int`, `== float`, etc.
                TokenType::Int
                | TokenType::Float
                | TokenType::Bool
                | TokenType::String
                | TokenType::Vector
                | TokenType::Typename
                | TokenType::Default => {
                    let name = match &token.token_type {
                        TokenType::Int => "int",
                        TokenType::Float => "float",
                        TokenType::Bool => "bool",
                        TokenType::String => "string",
                        TokenType::Vector => "vector",
                        TokenType::Typename => "typename",
                        TokenType::Default => "default",
                        _ => unreachable!(),
                    }
                    .to_string();
                    let span = Span::from_token(token);
                    self.advance();
                    return Ok(Expression::Identifier(name, span));
                }
                _ => {}
            }
        }

        if self.match_token(&[TokenType::New]) {
            let start = Position::from_token(self.previous().unwrap());
            let type_start = Position::from_token(self.current());
            let type_ref = self.parse_type()?;
            let type_span = span_to_token_end(type_start, self.previous().unwrap());

            let arguments = if self.match_token(&[TokenType::LeftParen]) {
                let args = self.parse_arguments()?;
                self.consume(&TokenType::RightParen, "Expected ')'")?;
                args
            } else {
                Vec::new()
            };

            let end = Position::from_token(self.previous().unwrap());
            let span = Span::new(start, end);

            return Ok(Expression::New {
                type_ref,
                type_span,
                arguments,
                span,
            });
        }

        if self.match_token(&[TokenType::LeftParen]) {
            // C-style cast `(type)expr` — a type keyword or `(ClassName)` right after '('.
            let is_cast = match self.current_opt().map(|t| &t.token_type) {
                Some(
                    TokenType::Void
                        | TokenType::Int
                        | TokenType::Float
                        | TokenType::Bool
                        | TokenType::String
                        | TokenType::Vector
                        | TokenType::Typename
                        | TokenType::Auto,
                ) => true,
                // `(ClassName)expr` cast — an identifier immediately followed by `)`
                // and then an expression (not an operator).
                Some(TokenType::Identifier(_)) => self.identifier_is_cast_type(),
                _ => false,
            };
            if is_cast {
                let start = Position::from_token(self.previous().unwrap());
                let type_start = Position::from_token(self.current());
                let type_ref = self.parse_type()?;
                let type_span = span_to_token_end(type_start, self.previous().unwrap());
                self.consume(&TokenType::RightParen, "Expected ')' after cast type")?;
                let expression = self.parse_unary()?;
                let end = Position::from_token(self.previous().unwrap());
                let span = Span::new(start, end);
                return Ok(Expression::Cast {
                    type_ref,
                    type_span,
                    expression: Box::new(expression),
                    span,
                });
            }

            let expr = self.parse_expression()?;
            self.consume(&TokenType::RightParen, "Expected ')'")?;
            return Ok(expr);
        }

        // Array/object initializer (config.cpp style): {value1, value2, ...}
        if self.match_token(&[TokenType::LeftBrace]) {
            let start = Position::from_token(self.previous().unwrap());
            let mut elements = Vec::new();

            while !self.check(&TokenType::RightBrace) && !self.is_at_end() {
                elements.push(self.parse_expression()?);
                if !self.match_token(&[TokenType::Comma]) {
                    break;
                }
            }

            let end_line = self.current().line;
            let end_column = self.current().column;
            let end_offset = self.current().offset;
            self.consume(&TokenType::RightBrace, "Expected '}'")?;

            let end = Position::new(end_line, end_column, end_offset);
            let span = Span::new(start, end);

            return Ok(Expression::ArrayLiteral { elements, span });
        }

        Err(format!("Unexpected token: {:?}", self.current_opt()))
    }

    // Helper methods
    fn current(&self) -> &Token {
        &self.tokens[self.position]
    }

    fn current_opt(&self) -> Option<&Token> {
        if self.position < self.tokens.len() {
            Some(&self.tokens[self.position])
        } else {
            None
        }
    }

    fn previous(&self) -> Option<&Token> {
        if self.position > 0 {
            Some(&self.tokens[self.position - 1])
        } else {
            None
        }
    }

    fn is_at_end(&self) -> bool {
        if let Some(token) = self.current_opt() {
            matches!(token.token_type, TokenType::Eof)
        } else {
            true
        }
    }

    fn advance(&mut self) {
        if !self.is_at_end() {
            self.position += 1;
            self.skip_comments();
        }
    }

    fn skip_comments(&mut self) {
        while !self.is_at_end() {
            if let Some(token) = self.current_opt() {
                if matches!(token.token_type, TokenType::Comment(_)) {
                    self.position += 1;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
    }

    fn check(&self, token_type: &TokenType) -> bool {
        if let Some(token) = self.current_opt() {
            std::mem::discriminant(&token.token_type) == std::mem::discriminant(token_type)
        } else {
            false
        }
    }

    /// Whether the token after the current one (skipping comments) matches `token_type`.
    fn next_is(&self, token_type: &TokenType) -> bool {
        let mut i = self.position + 1;
        while i < self.tokens.len() && matches!(self.tokens[i].token_type, TokenType::Comment(_)) {
            i += 1;
        }
        i < self.tokens.len()
            && std::mem::discriminant(&self.tokens[i].token_type)
                == std::mem::discriminant(token_type)
    }

    /// Whether the current identifier begins a `(ClassName)expr` cast: it must be
    /// immediately followed by `)`, and the token after `)` must start an
    /// expression (so `(Object)crash` is a cast but `(value) & 255` is not).
    fn identifier_is_cast_type(&self) -> bool {
        if !self.next_is(&TokenType::RightParen) {
            return false;
        }
        let mut i = self.position + 1; // the `)`
        while i < self.tokens.len() && matches!(self.tokens[i].token_type, TokenType::Comment(_)) {
            i += 1;
        }
        i += 1; // past `)`
        while i < self.tokens.len() && matches!(self.tokens[i].token_type, TokenType::Comment(_)) {
            i += 1;
        }
        i < self.tokens.len() && token_starts_expression(&self.tokens[i].token_type)
    }

    fn match_token(&mut self, types: &[TokenType]) -> bool {
        for token_type in types {
            if self.check(token_type) {
                self.advance();
                return true;
            }
        }
        false
    }

    fn consume(&mut self, token_type: &TokenType, message: &str) -> Result<(), String> {
        if self.check(token_type) {
            self.advance();
            Ok(())
        } else {
            Err(format!("{} at line {}", message, self.current().line))
        }
    }

    /// Consume an optional statement terminator `;`. If it is missing (automatic
    /// semicolon insertion at end of line / before `}` / EOF), record a warning
    /// instead of a hard error — the engine tolerates a missing `;` here.
    fn consume_semicolon_or_asi(&mut self) {
        if self.check(&TokenType::Semicolon) {
            self.advance();
            return;
        }
        let line = self
            .previous()
            .map(|t| t.line)
            .unwrap_or_else(|| self.current().line);
        self.warnings.push(format!("Missing ';' at line {}", line));
    }

    /// Skip a `[...]` group (used for `[ClassName(...)]` registration attributes),
    /// handling nested brackets. Assumes the current token is `[`.
    fn skip_bracketed_group(&mut self) {
        let mut depth = 0;
        loop {
            match self.current_opt() {
                None => return,
                Some(t) => match t.token_type {
                    TokenType::LeftBracket => depth += 1,
                    TokenType::RightBracket => {
                        depth -= 1;
                        if depth == 0 {
                            self.advance();
                            return;
                        }
                    }
                    _ => {}
                },
            }
            self.advance();
        }
    }

    /// Consume a `>` closing a generic argument list, splitting a trailing `>>`
    /// into two `>` tokens for nested generics like `map<string, ref array<int>>`.
    fn consume_gt(&mut self, message: &str) -> Result<(), String> {
        if self.check(&TokenType::Greater) {
            self.advance();
            return Ok(());
        }
        if self.check(&TokenType::RightShift) {
            // Replace `>>` with `>` and insert a second `>` for the outer close.
            let (line, column, offset) = {
                let t = &self.tokens[self.position];
                (t.line, t.column, t.offset)
            };
            self.tokens[self.position].token_type = TokenType::Greater;
            self.tokens[self.position].lexeme = ">".to_string();
            self.tokens.insert(
                self.position + 1,
                Token {
                    token_type: TokenType::Greater,
                    lexeme: ">".to_string(),
                    line,
                    column: column + 1,
                    offset: offset + 1,
                },
            );
            self.advance();
            return Ok(());
        }
        Err(format!("{} at line {}", message, self.current().line))
    }

    fn consume_identifier(&mut self, message: &str) -> Result<String, String> {
        if let Some(token) = self.current_opt() {
            match &token.token_type {
                TokenType::Identifier(name) => {
                    let result = name.clone();
                    self.advance();
                    return Ok(result);
                }
                // `default` is a soft keyword — usable as a parameter/variable name
                // (e.g. `void F(float default = 0)`).
                TokenType::Default => {
                    self.advance();
                    return Ok("default".to_string());
                }
                _ => {}
            }
        }
        Err(format!("{} at line {}", message, self.current().line))
    }

    fn synchronize(&mut self) {
        self.advance();

        while !self.is_at_end() {
            if let Some(prev) = self.previous()
                && matches!(prev.token_type, TokenType::Semicolon)
            {
                return;
            }

            if let Some(curr) = self.current_opt()
                && matches!(
                    curr.token_type,
                    TokenType::Class
                        | TokenType::Enum
                        | TokenType::Typedef
                        | TokenType::Void
                        | TokenType::Int
                        | TokenType::Float
                        | TokenType::Bool
                        | TokenType::String
                        | TokenType::For
                        | TokenType::If
                        | TokenType::While
                        | TokenType::Return
                )
            {
                return;
            }

            self.advance();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;

    #[test]
    fn test_parse_simple_class() {
        let code = r#"
class MyClass
{
    void Method()
    {
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
        let program = result.unwrap();
        assert_eq!(program.declarations.len(), 1);
    }

    #[test]
    fn test_parse_enum() {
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
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_enum_missing_comma() {
        // Some vanilla enums omit the comma between variants (newline-separated),
        // e.g. `CMD_ACTIONMOD_WASHFACE` followed directly by the next variant.
        let code = r#"
enum MyEnum
{
    A = 1,
    B
    C = 500
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();
        assert!(result.is_ok(), "expected missing-comma enum to parse, got {:?}", result);
    }

    #[test]
    fn test_parse_expressions() {
        let code = r#"
void Test()
{
    int x = 5 + 3 * 2;
    bool y = x > 10 && x < 20;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_c_style_cast() {
        let code = r#"
void Test()
{
    int ticks = 5;
    if ((float)ticks > 10.0)
    {
        int a = (int)3.5;
        bool b = (bool)0;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
        assert!(parser.get_errors().is_empty());
    }

    #[test]
    fn test_parse_class_with_inheritance() {
        let code = r#"
class Dog extends AnimalClass
{
    override void MakeSound()
    {
        Print("Wof! Wof!");
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
        let program = result.unwrap();
        assert_eq!(program.declarations.len(), 1);
    }

    #[test]
    fn test_parse_modded_class() {
        let code = r#"
modded class ModMe
{
    override void Say()
    {
        super.Say();
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
        assert!(parser.get_errors().is_empty());
    }

    #[test]
    fn test_parse_non_moddable_modded_class_is_recoverable_error() {
        let code = "modded class WeatherPhenomenon\n{\n}\nclass AfterMarker\n{\n}\n";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();
        // Error is recoverable: parsing continues and the AST keeps the class
        // and the declarations after it.
        assert!(result.is_ok(), "parse failed: {:?}", parser.get_errors());
        let program = result.unwrap();
        let names: Vec<&str> = program
            .declarations
            .iter()
            .filter_map(|d| match d {
                Declaration::Class(c) => Some(c.name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["WeatherPhenomenon", "AfterMarker"]);
        let errors = parser.get_errors();
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert!(
            errors[0].contains("Engine class 'WeatherPhenomenon' cannot be modded at line 1"),
            "{:?}",
            errors
        );

        // Configurable extras (LSP `nonModdableClasses`) follow the same path.
        let code2 = "modded class CustomProbeClass {}\nclass StillParsed {}\n";
        let tokens2 = Lexer::new(code2).tokenize();
        let mut parser2 = Parser::new(tokens2);
        let mut extra = HashSet::new();
        extra.insert("CustomProbeClass".to_string());
        parser2.set_non_moddable_classes(&extra);
        assert!(parser2.parse().is_ok());
        assert_eq!(parser2.get_errors().len(), 1, "{:?}", parser2.get_errors());
        assert!(
            parser2.get_errors()[0]
                .contains("Engine class 'CustomProbeClass' cannot be modded at line 1")
        );

        // Ordinary modded classes stay clean.
        let code3 = "modded class ItemBase {}\nmodded class DayZGame {}\nmodded class MissionServer {}\n";
        let tokens3 = Lexer::new(code3).tokenize();
        let mut parser3 = Parser::new(tokens3);
        assert!(parser3.parse().is_ok());
        assert!(parser3.get_errors().is_empty(), "{:?}", parser3.get_errors());
    }

    #[test]
    fn test_parse_constructor_destructor() {
        let code = r#"
class MyClass
{
    void MyClass()
    {
        Print("Constructor");
    }
    
    void ~MyClass()
    {
        Print("Destructor");
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_method_modifiers() {
        let code = r#"
class TestClass
{
    private void PrivateMethod() {}
    protected void ProtectedMethod() {}
    static void StaticMethod() {}
    proto native void NativeMethod();
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_variables() {
        let code = r#"
void Test()
{
    int a;
    a = 5;
    int b = 9;
    auto c = 10;
    const int MAX = 100;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_array_fields_and_vars() {
        let code = r#"
class MyClass
{
    float m_ProbeSeen[4];
    vector m_ProbePos[4];
    void Method()
    {
        int arr[10];
        float matrix[3];
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
        assert!(parser.get_errors().is_empty());
    }

    #[test]
    fn test_parse_global_constants() {
        let code = r#"
static const string VERSION = "3.521";
static const float DROP_COEF_INIT = 0.8;
static const int MAX_COUNT = 100;
enum POIType { NONE = 0, WATER };
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
        assert!(parser.get_errors().is_empty());
    }

    #[test]
    fn test_parse_functions_with_params() {
        let code = r#"
int GiveMeTen()
{
    return 10;
}

void GiveMeElevenAndTwelve(out int val1, out int val2, int val3)
{
    val1 = 11;
    val2 = 12;
    val3 = 13;
}

void PrintNum(int a = 0)
{
    Print(a);
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_if_statement() {
        let code = r#"
void Method()
{
    int a = 4;
    int b = 5;
    
    if (a > 0)
    {
        Print("A is greater than zero!");
    }
    else if (a > 5)
    {
        Print("A is bigger than 5");
    }
    else
    {
        Print("A is not greater than zero!");
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_if_with_preprocessor_else() {
        // The `else` branch may be conditionally compiled via `#ifdef X`. Both
        // the defined (else kept → normal if-else) and undefined (else skipped
        // → plain if) cases must parse without an orphan/unmatched `else`.
        let code = r#"
void Method()
{
    int a = 4;
    if (a > 0)
    {
        Print("a");
    }
#ifdef X
    else
    {
        Print("else");
    }
#endif
}
"#;

        // X defined → the `else` branch is kept, forming a normal if-else.
        let mut lexer = Lexer::new(code);
        lexer.set_active_defines(&["X".to_string()].into_iter().collect());
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        assert!(parser.parse().is_ok());

        // X undefined → the `else` branch is skipped, leaving a plain `if`.
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        assert!(parser.parse().is_ok());
    }

    #[test]
    fn test_parse_switch_statement() {
        let code = r#"
void Method()
{
    int a = 2;
    switch(a)
    {
        case 1:
            Print("a is 1");
            break;
        case 2:
            Print("a is 2");
            break;
        default:
            Print("it's something else");
            break;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_for_loop() {
        let code = r#"
void Method()
{
    for (int i = 0; i < 3; i++)
    {
        Print(i);
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_foreach_loop() {
        let code = r#"
void TestFn()
{
    int pole1[] = {7,3,6,8};
    
    foreach(int v: pole1)
    {
        Print(v);
    }
    
    foreach(int i, string j: pole2)
    {
        Print("pole[" + i + "] = " + j);
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_while_loop() {
        let code = r#"
void Method()
{
    int i = 0;
    while (i < 3)
    {
        Print(i);
        i++;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_static_arrays() {
        let code = r#"
void MethodA()
{
    int numbersArray[3];
    numbersArray[0] = 54;
    numbersArray[1] = 82;
    numbersArray[2] = 7;
    
    int anotherArray[3] = {53, 90, 7};
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_template_types() {
        let code = r#"
class Item<class T>
{
    T m_data;
    
    void Item(T data)
    {
        m_data = data;
    }
    
    T GetData()
    {
        return m_data;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_vectors() {
        let code = r#"
void Method()
{
    vector up = "0 1 0";
    vector down;
    down = up;
    down[1] = -1;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_three_word_string_is_not_vector_literal() {
        let code = r#"void F() { string s = "HUD: scroll vpos01="; }"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let found_string = program.declarations.iter().any(|d| {
            if let Declaration::Function(f) = d
                && let Some(Statement::Block { statements, .. }) = &f.body
                && let Some(Statement::VariableDeclaration { declarators, .. }) = statements.first()
                && let Some((_, Some(Expression::StringLiteral(s, _)))) = declarators.first()
            {
                s == "HUD: scroll vpos01="
            } else {
                false
            }
        });
        assert!(found_string, "expected 3-word string literal, got: {:#?}", program);
    }

    #[test]
    fn test_parse_nested_generics() {
        let code = r#"
class dmCampCoverFinder
{
    ref map<string, ref array<int>> m_DoorCache;
    ref map<string, ref array<vector>> m_CoverCache;

    void dmCampCoverFinder()
    {
        m_DoorCache = new map<string, ref array<int>>();
        m_CoverCache = new map<string, ref array<vector>>();
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok(), "nested generics parse error: {:?}", result.err());
    }

    #[test]
    fn test_asi_missing_semicolon() {
        // A `break` without a trailing `;` (automatic semicolon insertion) must
        // parse and produce a warning, not a hard error.
        let code = r#"
void F()
{
    switch (x)
    {
        case 1:
            break
        case 2:
            break;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();
        assert!(result.is_ok(), "{:?}", result.err());
        assert!(parser.get_errors().is_empty(), "errors: {:?}", parser.get_errors());
        assert!(
            parser.get_warnings().iter().any(|w| w.contains("Missing ';'")),
            "expected missing-; warning, got: {:?}",
            parser.get_warnings()
        );
    }

    #[test]
    fn test_parse_registration_attribute() {
        let code = r#"
[eAIRegisterFaction(eAIFactionCivilian)]
class eAIFactionCivilian : eAIFaction
{
	[NonSerialized()];
	private int m_Index;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        assert!(parser.parse().is_ok(), "{:?}", parser.get_errors());
    }

    #[test]
    fn test_parse_generic_extends() {
        let code = r#"
class Expansion_EffectAreas: array<EffectArea>
{
	int Count() { return 0; }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        assert!(parser.parse().is_ok(), "{:?}", parser.get_errors());
    }

    #[test]
    fn test_parse_primitive_member_access() {
        let code = r#"
void F()
{
	if (m_X != string.Empty)
		return;
	float m = float.MAX;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        assert!(parser.parse().is_ok(), "{:?}", parser.get_errors());
    }

    #[test]
    fn test_parse_object_creation() {
        let code = r#"
void MethodA()
{
    MyClass o;
    o = new MyClass;
    o.Say();
    delete o;
}

void MethodB()
{
    autoptr MyClass o;
    o = new MyClass;
    o.Say();
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_enum_with_extends() {
        let code = r#"
enum MyEnumBase
{
    Alfa = 5,
    Beta,
    Gamma
}

enum MyEnum extends MyEnumBase
{
    Blue,
    Yellow,
    Green = 20,
    Orange
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_switch_statements_before_first_case() {
        // Vanilla plugin code declares locals before the first case label.
        let code = r#"
void F(int x)
{
    switch (x)
    {
        float level = 0.0;
        Man man;
        case 1:
            level = 1.0;
            break;
        default:
            break;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().expect("switch with pre-case statements should parse");
        assert!(parser.get_errors().is_empty(), "{:?}", parser.get_errors());
        let Declaration::Function(func) = &program.declarations[0] else {
            panic!("expected function");
        };
        let Statement::Block { statements, .. } = func.body.as_ref().unwrap() else {
            panic!("expected block");
        };
        let Statement::Switch { pre_case_statements, cases, .. } = &statements[0] else {
            panic!("expected switch");
        };
        assert_eq!(pre_case_statements.len(), 2, "pre-case declarations preserved");
        assert_eq!(cases.len(), 2);
    }

    #[test]
    fn test_parse_for_loop_extra_semicolon() {
        // Vanilla `for (...; ...;;)` — empty increment with an extra `;`.
        let code = r#"
void F()
{
    int i;
    for (i = 0; i < 3;;)
    {
        i++;
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        assert!(parser.parse().is_ok());
        assert!(parser.get_errors().is_empty(), "{:?}", parser.get_errors());
    }

    #[test]
    fn test_parse_string_operations() {
        let code = r#"
void Method()
{
    string a = "Hello";
    string b = " world!";
    string c = a + b;
    Print(c);
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_this_super() {
        let code = r#"
class HoneyBadger extends AnimalClass
{
    override void Hello()
    {
        Print("HoneyBadger.Hello()");
    }
    
    void Test()
    {
        Hello();
        this.Hello();
        super.Hello();
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_operators() {
        let code = r#"
void Test()
{
    int a = 10;
    int b = 5;
    
    int sum = a + b;
    int diff = a - b;
    int prod = a * b;
    int quot = a / b;
    int mod = a % b;
    
    bool eq = a == b;
    bool neq = a != b;
    bool gt = a > b;
    bool lt = a < b;
    bool gte = a >= b;
    bool lte = a <= b;
    
    bool and_result = (a > 0) && (b > 0);
    bool or_result = (a > 0) || (b > 0);
    bool not_result = !eq;
    
    int bitwise_and = a & b;
    int bitwise_or = a | b;
    int bitwise_xor = a ^ b;
    int bitwise_not = ~a;
    int left_shift = a << 2;
    int right_shift = a >> 2;
    
    a += 5;
    b -= 2;
    a *= 3;
    b /= 2;
    a |= 1;
    b &= 0xFF;
    a <<= 1;
    b >>= 1;
    
    ++a;
    --b;
    a++;
    b--;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_member_access() {
        let code = r#"
void Test()
{
    MyClass obj = new MyClass;
    obj.method();
    obj.property = 5;
    int val = obj.arr[0];
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_typedef() {
        let code = r#"
typedef array<string> TStringArray;
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_ref_keyword() {
        let code = r#"
class Parent
{
    ref Child m_child;
}

class Child
{
    Parent m_parent;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_function_overloading() {
        let code = r#"
float Sum(float a, float b)
{
    return a + b;
}

float Sum(int a, int b)
{
    return a + b;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_return_continue_break() {
        let code = r#"
void Test()
{
    for (int i = 0; i < 10; i++)
    {
        if (i == 5)
            continue;
        if (i == 8)
            break;
        Print(i);
    }
    return;
}

int GetValue()
{
    return 42;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_ternary_operator() {
        let code = r#"
void Test()
{
    int x = 5;
    int y = (x > 0) ? 10 : 20;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_primitive_classes() {
        // 1_core declares the primitive value types as classes.
        let code = r#"
class bool
{
    string ToString() { return "true"; }
};
class int
{
    const int MAX = 2147483647;
    proto string ToString();
};
class float
{
    const float MIN = FLT_MIN;
};
class vector
{
    static const vector Up = "0 1 0";
    proto native float Length();
};
class typename
{
    proto native bool IsInherited(typename baseType);
};
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_proto_external_static_modifiers() {
        // enscript.c declares `proto external static ...` and
        // `proto native owned external ...` — modifier order must parse.
        let code = r#"class Class
{
    proto native external bool IsInherited(typename type);
    proto native owned external string ClassName();
    proto external static typename StaticType();
    proto static Class Cast(Class from);
}"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();
        assert!(
            result.is_ok(),
            "expected modifiers to parse, got {:?}",
            result.err()
        );
        assert_eq!(parser.get_errors().len(), 0);
    }

    #[test]
    fn test_parse_external_modifier() {
        // `external` is a method modifier (like `proto native`) — it must not be
        // mistaken for the return type, or the method name is lost.
        let code = r#"
class Entity
{
    proto native external EntityEvent SetEventMask(EntityEvent e);
};
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();
        assert!(result.is_ok(), "expected external modifier to parse, got {:?}", result);
    }

    #[test]
    fn test_parse_notnull_out_array_param() {
        // `notnull out array<LOD> lods` — the identifier modifier (`notnull`)
        // appears before `out`. parse_type must consume `out` as a modifier so
        // it doesn't fail with "Expected type, got Out".
        let code = r#"
class Foo { proto native bool GetLODS(notnull out array<LOD> lods); }
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();
        assert!(result.is_ok(), "expected notnull out array param to parse, got {:?}", result);
    }

    #[test]
    fn test_parse_generic_class_with_class_t() {
        let code = r#"
class dmJsonFile<Class T>
{
    private ref array<string> m_Errors;
    bool Load(out T config)
    {
        return JsonFileLoader<T>.LoadFile("", config, "");
    }
    static bool Save(T config)
    {
        dmJsonFile<T> reader = new dmJsonFile<T>("");
        return reader.Save(config);
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
        assert!(parser.get_errors().is_empty());
    }

    #[test]
    fn test_parse_complex_class() {
        let code = r#"
class ComplexClass extends BaseClass
{
    private int m_privateField;
    protected string m_protectedField;
    static int s_staticField;
    ref array<int> m_refArray;
    autoptr MyClass m_autoPtr;
    
    void ComplexClass(int param)
    {
        m_privateField = param;
    }
    
    void ~ComplexClass()
    {
    }
    
    private void PrivateMethod()
    {
    }
    
    protected override void ProtectedOverride()
    {
        super.ProtectedOverride();
    }
    
    static void StaticMethod()
    {
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_nested_expressions() {
        let code = r#"
void Test()
{
    int result = ((a + b) * (c - d)) / ((e + f) * (g - h));
    bool complex = (x > 0 && y < 10) || (z >= 5 && w <= 15);
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_function_calls() {
        let code = r#"
void Test()
{
    Print("Hello");
    int result = Calculate(5, 10);
    obj.Method(arg1, arg2, arg3);
    thread SomeFunction();
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_const_declarations() {
        let code = r#"
const int MONTHS_COUNT = 12;
const float PI = 3.14159;

class TestConst
{
    const int CONST_BASE = 4;
    const int CONST_TEST = 5;
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_with_comments() {
        let code = r#"
// This is a file comment
modded class StaminaHandler
{
    // This function is called every frame to update the stamina state.
    // By overriding it with an empty function, we prevent any stamina
    // calculations from happening.
    override void Update(float deltaT, int pCurrentCommandID)
    {
        // Stamina update logic is intentionally left blank.
        // This stops stamina from draining or regenerating based on player actions.
        // The stamina bar will appear full at all times.
    }

    /* This function is called when an action should deplete stamina.
       We override it to do nothing. */
    override void DepleteStamina(EStaminaModifiers modifier, float dT = -1)
    {
        // Stamina depletion logic is intentionally left blank.
    }
}
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        if let Err(e) = &result {
            eprintln!("Parse error: {}", e);
        }
        for error in parser.get_errors() {
            eprintln!("Parser error: {}", error);
        }

        assert!(result.is_ok());
        assert_eq!(
            parser.get_errors().len(),
            0,
            "Parser should not have any errors"
        );
    }

    #[test]
    fn test_parse_config_cpp_style() {
        let code = r#"
class CfgPatches
{
    class MyMod
    {
        requiredAddons[]={"DZ_Characters_Vests"};
    };
};

class CfgVehicles
{
    class Clothing;
    class SmershVest: Clothing
    {
        inventorySlot[]=
        {
            "Vest",
            "Hips"
        };
        itemSize[]={2,2};
    };
};
"#;
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let result = parser.parse();

        if let Err(e) = &result {
            eprintln!("Parse error: {}", e);
        }
        for error in parser.get_errors() {
            eprintln!("Parser error: {}", error);
        }

        assert!(result.is_ok());
        assert_eq!(
            parser.get_errors().len(),
            0,
            "Config.cpp style should parse without errors"
        );
    }
    #[test]
    fn test_declaration_and_member_name_spans() {
        let code = "class Foo : Base\n{\n    Foo Foo;\n    int x;\n    void Bar(out string s)\n    {\n        int x = 1;\n        this.Foo = Foo;\n    }\n}\n";
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().unwrap();
        let span_text = |span: &Span| -> String {
            let lines: Vec<Vec<char>> = code.lines().map(|l| l.chars().collect()).collect();
            let start_line = span.start.line - 1;
            let end_line = span.end.line - 1;
            let mut out = String::new();
            for i in start_line..=end_line {
                let from = if i == start_line { span.start.column - 1 } else { 0 };
                let to = if i == end_line { span.end.column - 1 } else { lines[i].len() };
                out.extend(&lines[i][from..to]);
            }
            out
        };
        let Declaration::Class(class) = &program.declarations[0] else {
            panic!("expected class");
        };
        assert_eq!(span_text(&class.name_span), "Foo");
        assert_eq!(span_text(class.extends_span.as_ref().unwrap()), "Base");
        let field = &class.fields[0];
        assert_eq!(span_text(&field.type_span), "Foo");
        assert_eq!(span_text(&field.name_span), "Foo");
        assert!(field.name_span.start.column > field.type_span.start.column);
        let method = &class.methods[0];
        assert_eq!(span_text(&method.type_span), "void");
        assert_eq!(span_text(&method.name_span), "Bar");
        let param = &method.parameters[0];
        assert_eq!(span_text(&param.type_span), "string");
        assert_eq!(span_text(&param.name_span), "s");
        let Statement::Block { statements, .. } = method.body.as_ref().unwrap() else {
            panic!("expected block");
        };
        let Statement::VariableDeclaration { name_spans, type_span, .. } = &statements[0] else {
            panic!("expected var decl");
        };
        assert_eq!(span_text(type_span), "int");
        assert_eq!(span_text(&name_spans[0]), "x");
        let Statement::Expression { expression, .. } = &statements[1] else {
            panic!("expected expression");
        };
        let Expression::Binary { right, .. } = expression else {
            panic!("expected assignment");
        };
        let Expression::Identifier(_, ident_span) = right.as_ref() else {
            panic!("expected identifier");
        };
        assert_eq!(span_text(ident_span), "Foo");
        // The assignment's left side is `this.Foo` — member span must be exact.
        let Expression::Binary { left, .. } = expression else { panic!() };
        let Expression::MemberAccess { member_span, .. } = left.as_ref() else {
            panic!("expected member access");
        };
        assert_eq!(span_text(member_span), "Foo");
    }

}
