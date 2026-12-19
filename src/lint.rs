use crate::lexer::{Token, TokenType};
use crate::parser::{Declaration, Expression, Program, Statement};

/// Configurable lint thresholds.
#[derive(Debug, Clone)]
pub struct LintConfig {
    /// Max `+` operators in a single expression (string concat / addition chain).
    pub max_concat: usize,
    /// Max `||`/`&&` operators in a single expression.
    pub max_logical: usize,
}

impl Default for LintConfig {
    fn default() -> Self {
        LintConfig {
            // Enforce "Formula too complex" — empirically ~15 `+` is still fine
            // (botorama has working 15-operator chains).
            max_concat: 15,
            // Empirically calibrated: 16 `&&` / 18 `||` operators fail, while
            // vanilla chains up to 10 are valid; 15 catches only real risks.
            max_logical: 15,
        }
    }
}

/// A single lint finding: message + 1-based line + whether it's an error.
#[derive(Debug, Clone)]
pub struct LintIssue {
    pub message: String,
    pub line: usize,
    pub is_error: bool,
}

/// Built-in class/type names that a field or variable must not shadow.
/// Naming one after these crashes the engine on script load
/// (`Variable name '<X>' already used as type name` → segfault), and
/// AddonBuilder does NOT catch it (codeguide rule #1).
const RESERVED_TYPE_NAMES: &[&str] = &[
    "Surface", "Object", "Game", "Shape", "LOD", "Car", "Human",
];

fn is_reserved_type_name(name: &str) -> bool {
    RESERVED_TYPE_NAMES.contains(&name)
}

/// Run all Enforce-specific lint checks over the parsed program and token stream.
pub fn lint(program: &Program, tokens: &[Token], config: &LintConfig) -> Vec<LintIssue> {
    let mut issues = Vec::new();
    for decl in &program.declarations {
        lint_declaration(decl, config, &mut issues);
    }
    lint_line_break_after_dot(tokens, &mut issues);
    issues
}

fn lint_declaration(decl: &Declaration, config: &LintConfig, issues: &mut Vec<LintIssue>) {
    match decl {
        Declaration::Class(class) => {
            for field in &class.fields {
                if is_reserved_type_name(&field.name) {
                    issues.push(LintIssue {
                        message: format!(
                            "Field '{}' shadows a built-in class name (engine crash on startup)",
                            field.name
                        ),
                        line: field.span.start.line,
                        is_error: true,
                    });
                }
                if let Some(init) = &field.initializer {
                    lint_expression(init, config, issues, None);
                }
            }
            for method in &class.methods {
                if let Some(body) = &method.body {
                    lint_statement(body, config, issues);
                }
            }
        }
        Declaration::Function(method) => {
            if let Some(body) = &method.body {
                lint_statement(body, config, issues);
            }
        }
        Declaration::Variable(field) => {
            if let Some(init) = &field.initializer {
                lint_expression(init, config, issues, None);
            }
        }
        Declaration::Enum(_) | Declaration::Typedef(_) => {}
    }
}

fn lint_statement(stmt: &Statement, config: &LintConfig, issues: &mut Vec<LintIssue>) {
    match stmt {
        Statement::VariableDeclaration {
            declarators,
            span,
            ..
        } => {
            for (name, initializer) in declarators {
                // Note: duplicate variable declarations are reported by the
                // semantic analyzer (method-scoped symbol table), so lint only
                // checks the built-in-name shadowing rule here.
                if is_reserved_type_name(name) {
                    issues.push(LintIssue {
                        message: format!(
                            "Variable '{}' shadows a built-in class name (engine crash on startup)",
                            name
                        ),
                        line: span.start.line,
                        is_error: true,
                    });
                }
                if let Some(init) = initializer {
                    lint_expression(init, config, issues, None);
                }
            }
        }
        Statement::Expression { expression, .. } => {
            lint_expression(expression, config, issues, None);
        }
        Statement::Block { statements, .. } => {
            for s in statements {
                lint_statement(s, config, issues);
            }
        }
        Statement::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            lint_expression(condition, config, issues, None);
            lint_statement(then_branch, config, issues);
            if let Some(e) = else_branch {
                lint_statement(e, config, issues);
            }
        }
        Statement::Switch {
            expression,
            pre_case_statements,
            cases,
            ..
        } => {
            lint_expression(expression, config, issues, None);
            for stmt in pre_case_statements {
                lint_statement(stmt, config, issues);
            }
            for (case_expr, case_stmts) in cases {
                if let Some(ce) = case_expr {
                    lint_expression(ce, config, issues, None);
                }
                for s in case_stmts {
                    lint_statement(s, config, issues);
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
                lint_statement(i, config, issues);
            }
            if let Some(c) = condition {
                lint_expression(c, config, issues, None);
            }
            if let Some(inc) = increment {
                lint_expression(inc, config, issues, None);
            }
            lint_statement(body, config, issues);
        }
        Statement::Foreach { iterable, body, .. } => {
            lint_expression(iterable, config, issues, None);
            lint_statement(body, config, issues);
        }
        Statement::While { condition, body, .. } => {
            lint_expression(condition, config, issues, None);
            lint_statement(body, config, issues);
        }
        Statement::Return { value, .. } => {
            if let Some(v) = value {
                lint_expression(v, config, issues, None);
            }
        }
        Statement::Delete { expression, .. } => {
            lint_expression(expression, config, issues, None);
        }
        Statement::Break(_) | Statement::Continue(_) => {}
    }
}

fn lint_expression(
    expr: &Expression,
    config: &LintConfig,
    issues: &mut Vec<LintIssue>,
    parent_op: Option<&str>,
) {
    match expr {
        Expression::Binary {
            left,
            operator,
            right,
            span,
        } => {
            // A `+` whose operand is a parenthesized `&&`/`||` crashes the Enforce
            // compiler ("Formula too complex" → native crash). This is a nesting
            // trigger, distinct from the chain-length limits below.
            if operator == "+" && (is_logical_binary(left) || is_logical_binary(right)) {
                issues.push(LintIssue {
                    message: "Logical operator (&&/||) nested in a string '+' expression — engine crash"
                        .to_string(),
                    line: span.start.line,
                    is_error: true,
                });
            }
            if operator == "+" {
                // `string.ToLower()` / `ToUpper()` mutate the string in place and
                // return `int`; inside a `+` chain the result becomes a number
                // (and the receiver is silently mutated) instead of the lowercased
                // text. This compiles silently in Enforce, so report a warning.
                for operand in [left.as_ref(), right.as_ref()] {
                    if let Some((method, line)) = mutating_case_call(operand) {
                        issues.push(LintIssue {
                            message: format!(
                                "{}() mutates the string in place and returns int; \
                                 do not use it in a string '+' concatenation \
                                 (call it on a separate line)",
                                method
                            ),
                            line,
                            is_error: false,
                        });
                    }
                }
            }
            if operator == "+" || operator == "||" || operator == "&&" {
                // Flag only at the root of a maximal same-operator chain.
                if parent_op != Some(operator.as_str()) {
                    let operands = chain_operand_count(expr, operator);
                    let n_ops = operands.saturating_sub(1);
                    let threshold = if operator == "+" {
                        config.max_concat
                    } else {
                        config.max_logical
                    };
                    if n_ops > threshold {
                        issues.push(LintIssue {
                            message: format!(
                                "Chained '{}' ({} operators) exceeds limit ({})",
                                operator, n_ops, threshold
                            ),
                            line: span.start.line,
                            is_error: true,
                        });
                    }
                }
                lint_expression(left, config, issues, Some(operator));
                lint_expression(right, config, issues, None);
            } else {
                lint_expression(left, config, issues, None);
                lint_expression(right, config, issues, None);
            }
        }
        Expression::MemberAccess { object, .. } => {
            lint_expression(object, config, issues, None);
        }
        Expression::Call {
            callee, arguments, ..
        } => {
            lint_expression(callee, config, issues, None);
            for a in arguments {
                lint_expression(a, config, issues, None);
            }
        }
        Expression::Unary { operand, .. } => lint_expression(operand, config, issues, None),
        Expression::Index { object, index, .. } => {
            lint_expression(object, config, issues, None);
            lint_expression(index, config, issues, None);
        }
        Expression::Cast { expression, .. } => lint_expression(expression, config, issues, None),
        Expression::Ternary {
            condition,
            then_expr,
            else_expr,
            span,
        } => {
            // codeguide: ternary `cond ? a : b` is NOT supported in Enforce Script.
            issues.push(LintIssue {
                message: "Ternary operator is not supported in Enforce Script".to_string(),
                line: span.start.line,
                is_error: true,
            });
            lint_expression(condition, config, issues, None);
            lint_expression(then_expr, config, issues, None);
            lint_expression(else_expr, config, issues, None);
        }
        Expression::ArrayLiteral { elements, .. } => {
            for e in elements {
                lint_expression(e, config, issues, None);
            }
        }
        Expression::New { arguments, .. } => {
            for a in arguments {
                lint_expression(a, config, issues, None);
            }
        }
        _ => {}
    }
}

/// Number of operands in a flat same-operator chain rooted at `expr`.
fn chain_operand_count(expr: &Expression, op: &str) -> usize {
    match expr {
        Expression::Binary {
            left,
            operator,
            right,
            ..
        } if operator == op => {
            chain_operand_count(left, op) + chain_operand_count(right, op)
        }
        _ => 1,
    }
}

/// Whether `expr` is a logical `&&`/`||` binary (a parenthesized operand of a
/// string `+` crashes the engine).
fn is_logical_binary(expr: &Expression) -> bool {
    matches!(
        expr,
        Expression::Binary { operator, .. } if operator == "&&" || operator == "||"
    )
}

/// If `expr` is a direct call to `string.ToLower()`/`ToUpper()`, return the
/// method name and its 1-based line. Those methods mutate the receiver and
/// return `int`, so using the result inside `+` is almost always a bug.
fn mutating_case_call(expr: &Expression) -> Option<(&str, usize)> {
    let Expression::Call { callee, span, .. } = expr else {
        return None;
    };
    let Expression::MemberAccess { member, .. } = callee.as_ref() else {
        return None;
    };
    if member == "ToLower" || member == "ToUpper" {
        Some((member.as_str(), span.start.line))
    } else {
        None
    }
}

/// Flag a `.` whose next token (member) is on a later line — a real syntax error
/// in Enforce (`A.` newline `B()`).
fn lint_line_break_after_dot(tokens: &[Token], issues: &mut Vec<LintIssue>) {
    for i in 0..tokens.len() {
        if !matches!(tokens[i].token_type, TokenType::Dot) {
            continue;
        }
        let mut j = i + 1;
        while j < tokens.len() && matches!(tokens[j].token_type, TokenType::Comment(_)) {
            j += 1;
        }
        if j < tokens.len() && tokens[j].line > tokens[i].line {
            issues.push(LintIssue {
                message: "Line break after '.'".to_string(),
                line: tokens[i].line,
                is_error: true,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn lint_code(code: &str) -> Vec<LintIssue> {
        let mut lexer = Lexer::new(code);
        let tokens = lexer.tokenize();
        let mut parser = Parser::new(tokens.clone());
        let program = parser.parse().unwrap();
        lint(&program, &tokens, &LintConfig::default())
    }

    #[test]
    fn test_long_concat() {
        // 16 '+' operators — over the threshold of 15.
        let code = r#"void F() { string s = "a"+"b"+"c"+"d"+"e"+"f"+"g"+"h"+"i"+"j"+"k"+"l"+"m"+"n"+"o"+"p"+"q"; }"#;
        let issues = lint_code(code);
        assert!(issues.iter().any(|i| i.message.contains("Chained '+'")));
    }

    #[test]
    fn test_long_logical() {
        // 16 '||' operators — over the threshold of 15 (vanilla 10 is legal).
        let vars: Vec<String> = (0..17).map(|i| format!("bool b{}", i)).collect();
        let cond: Vec<String> = (0..17).map(|i| format!("b{}", i)).collect();
        let code = format!(
            "void F({}) {{ if ({}) {{}} }}",
            vars.join(","),
            cond.join("||")
        );
        let issues = lint_code(&code);
        assert!(issues.iter().any(|i| i.message.contains("Chained '||'")));
    }

    #[test]
    fn test_ten_logical_operators_allowed() {
        // Vanilla `playerbase.c:2173` has a 10-operator || chain and compiles.
        let code = "void F(bool a,bool b,bool c,bool d,bool e,bool f,bool g,bool h,bool i,bool j,bool k) { if (a||b||c||d||e||f||g||h||i||j||k) {} }";
        let issues = lint_code(code);
        assert!(
            !issues.iter().any(|i| i.message.contains("Chained '||'")),
            "{:?}",
            issues
        );
    }

    #[test]
    fn test_logical_nested_in_concat() {
        // `&&` inside a parenthesized `+` operand → engine crash ("Formula too
        // complex"). This is a nesting trigger, not a chain-length one.
        let code = r#"void F(Object a, Object b) { string s = "x=" + (a != null && b != null) + " y"; }"#;
        let issues = lint_code(code);
        assert!(issues.iter().any(|i| i.message.contains("Logical operator")));
    }

    #[test]
    fn test_logical_at_top_of_concat_not_flagged() {
        // `&&` binds looser than `+`, so `"x=" + a && b` parses as `("x=" + a) && b`:
        // the `+` operand is `a` (not a logical), so it must NOT be flagged.
        let code = r#"void F(bool a, bool b) { bool r = "x=" + a && b; }"#;
        let issues = lint_code(code);
        assert!(!issues.iter().any(|i| i.message.contains("Logical operator")));
    }

    #[test]
    fn test_ternary() {
        let code = r#"void F(bool c) { string s = c ? "a" : "b"; }"#;
        let issues = lint_code(code);
        assert!(issues.iter().any(|i| i.message.contains("Ternary")));
    }

    #[test]
    fn test_duplicate_variable_is_not_linted_twice() {
        // Duplicate declarations are owned by the semantic analyzer (method
        // scope, including foreach variables); lint must not report them again.
        let code = r#"
void F()
{
    int i;
    for (i = 0; i < 5; i++) {}
    for (i = 0; i < 5; i++) {}
}
"#;
        let issues = lint_code(code);
        assert!(!issues.iter().any(|i| i.message.contains("declared more than once")));
    }

    #[test]
    fn test_field_shadows_builtin_class() {
        let code = "class F { int Surface; }";
        let issues = lint_code(code);
        assert!(issues.iter().any(|i| i.message.contains("shadows a built-in")));
    }

    #[test]
    fn test_line_break_after_dot() {
        let code = "void F() { int x = obj.\n  field; }";
        let issues = lint_code(code);
        assert!(issues.iter().any(|i| i.message.contains("Line break")));
    }

    #[test]
    fn test_long_concat_19_operators_feedback_example() {
        // 19 '+' operators in one expression (20 operands) — the OneShotDevaliada
        // `Formula too complex` case (single line: Enforce does not allow line
        // breaks inside an expression).
        let code = r#"void F(string a, int n)
{
    string s = "x=" + a + " y=" + n + " z=" + a + " w=" + n + " q=" + a + " r=" + n + " t=" + a + " u=" + n + " v=" + a + " k=" + n;
}
"#;
        let issues = lint_code(code);
        assert!(
            issues
                .iter()
                .any(|i| i.message.contains("Chained '+' (19 operators)")),
            "expected concat issue, got: {:?}",
            issues
        );
    }

    #[test]
    fn test_concat_threshold_boundary() {
        // 15 operators are allowed by the default threshold; 16 are flagged.
        let make = |ops: usize| {
            let expr = vec!["\"x\""; ops + 1].join(" + ");
            format!("void F() {{ string r = {}; }}", expr)
        };
        let issues = lint_code(&make(15));
        assert!(
            !issues.iter().any(|i| i.message.contains("Chained '+'")),
            "15 operators should be allowed: {:?}",
            issues
        );
        let issues = lint_code(&make(16));
        assert!(
            issues.iter().any(|i| i.message.contains("Chained '+' (16 operators)")),
            "16 operators should be flagged: {:?}",
            issues
        );
    }

    #[test]
    fn test_short_concat_not_flagged() {
        let code = r#"void F() { string s = "a" + "b" + "c"; }"#; // 2 '+', under threshold
        let issues = lint_code(code);
        assert!(!issues.iter().any(|i| i.message.contains("Chained '+'")));
    }

    #[test]
    fn test_tolower_toupper_in_string_concat_is_warning() {
        // `ToLower()`/`ToUpper()` return int and mutate the receiver; using
        // them inside `+` must produce a warning (not an error — it compiles).
        let code = r#"class T {
    void F(string objType, string name) {
        string key = "c:" + objType.ToLower() + "|" + name.ToUpper();
    }
}"#;
        let issues = lint_code(code);
        let case_warnings: Vec<_> = issues
            .iter()
            .filter(|i| i.message.contains("ToLower") || i.message.contains("ToUpper"))
            .collect();
        assert_eq!(
            case_warnings.len(),
            2,
            "expected ToLower + ToUpper warnings, got: {:?}",
            issues
        );
        assert!(case_warnings.iter().all(|i| !i.is_error));
        assert!(case_warnings.iter().any(|i| i.message.contains("ToLower")));
        assert!(case_warnings.iter().any(|i| i.message.contains("ToUpper")));
    }

    #[test]
    fn test_tolower_toupper_outside_concat_not_flagged() {
        let code = r#"class T {
    void F(string s) {
        s.ToLower();
        s.ToUpper();
        string copy = s;
        int n = s.ToLower();
    }
}"#;
        let issues = lint_code(code);
        assert!(
            !issues
                .iter()
                .any(|i| i.message.contains("ToLower") || i.message.contains("ToUpper")),
            "unexpected case-method warning: {:?}",
            issues
        );
    }
}
