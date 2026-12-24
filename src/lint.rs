use std::collections::HashSet;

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
    pub rule: &'static str,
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

const ARRAY_SWAP_REMOVE_RULE: &str = "array-swap-remove-order";

struct LintContext<'a> {
    config: &'a LintConfig,
    suppressed_lines: HashSet<usize>,
    active_loop_receivers: Vec<String>,
    issues: Vec<LintIssue>,
}

/// Run all Enforce-specific lint checks over the parsed program and token stream.
pub fn lint(program: &Program, tokens: &[Token], config: &LintConfig) -> Vec<LintIssue> {
    let mut ctx = LintContext {
        config,
        suppressed_lines: collect_suppressed_lines(tokens),
        active_loop_receivers: Vec::new(),
        issues: Vec::new(),
    };
    for decl in &program.declarations {
        lint_declaration(decl, &mut ctx);
    }
    lint_line_break_after_dot(tokens, &mut ctx.issues);
    lint_line_break_around_logical_operator(tokens, &mut ctx.issues);
    ctx.issues
}

/// Lines suppressed for `array-swap-remove-order` by an inline
/// `// lint:allow array-swap-remove-order` comment: the comment's ending line
/// and the line directly below it.
fn collect_suppressed_lines(tokens: &[Token]) -> HashSet<usize> {
    let mut suppressed = HashSet::new();
    for token in tokens {
        if let TokenType::Comment(text) = &token.token_type {
            if comment_allows_rule(text, ARRAY_SWAP_REMOVE_RULE) {
                let end_line = token.line + text.matches('\n').count();
                suppressed.insert(end_line);
                suppressed.insert(end_line + 1);
            }
        }
    }
    suppressed
}

fn is_rule_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Whether a comment's `lint:allow` rule list contains `rule` exactly.
/// The list is the rest of the first line (or up to `*/` in a block comment),
/// tokenized by whitespace/`,`/`;`; any other character stops parsing.
fn comment_allows_rule(text: &str, rule: &str) -> bool {
    let Some(pos) = text.find("lint:allow") else {
        return false;
    };
    let mut tail = &text[pos + "lint:allow".len()..];
    if let Some(nl) = tail.find('\n') {
        tail = &tail[..nl];
    }
    if let Some(end) = tail.find("*/") {
        tail = &tail[..end];
    }
    for token in tail.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        if token.is_empty() {
            continue;
        }
        if !token.chars().all(is_rule_token_char) {
            return false;
        }
        if token == rule {
            return true;
        }
    }
    false
}

fn lint_declaration(decl: &Declaration, ctx: &mut LintContext) {
    match decl {
        Declaration::Class(class) => {
            for field in &class.fields {
                if is_reserved_type_name(&field.name) {
                    ctx.issues.push(LintIssue {
                        message: format!(
                            "Field '{}' shadows a built-in class name (engine crash on startup)",
                            field.name
                        ),
                        line: field.span.start.line,
                        is_error: true,
                        rule: "reserved-type-name",
                    });
                }
                if let Some(init) = &field.initializer {
                    lint_expression(init, None, ctx);
                }
            }
            for method in &class.methods {
                if let Some(body) = &method.body {
                    lint_statement(body, ctx);
                }
            }
        }
        Declaration::Function(method) => {
            if let Some(body) = &method.body {
                lint_statement(body, ctx);
            }
        }
        Declaration::Variable(field) => {
            if let Some(init) = &field.initializer {
                lint_expression(init, None, ctx);
            }
        }
        Declaration::Enum(_) | Declaration::Typedef(_) => {}
    }
}

fn lint_statement(stmt: &Statement, ctx: &mut LintContext) {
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
                    ctx.issues.push(LintIssue {
                        message: format!(
                            "Variable '{}' shadows a built-in class name (engine crash on startup)",
                            name
                        ),
                        line: span.start.line,
                        is_error: true,
                        rule: "reserved-type-name",
                    });
                }
                if let Some(init) = initializer {
                    lint_expression(init, None, ctx);
                }
            }
        }
        Statement::Expression { expression, .. } => {
            lint_expression(expression, None, ctx);
        }
        Statement::Block { statements, .. } => {
            for s in statements {
                lint_statement(s, ctx);
            }
        }
        Statement::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            lint_expression(condition, None, ctx);
            lint_statement(then_branch, ctx);
            if let Some(e) = else_branch {
                lint_statement(e, ctx);
            }
        }
        Statement::Switch {
            expression,
            pre_case_statements,
            cases,
            ..
        } => {
            lint_expression(expression, None, ctx);
            for stmt in pre_case_statements {
                lint_statement(stmt, ctx);
            }
            for (case_expr, case_stmts) in cases {
                if let Some(ce) = case_expr {
                    lint_expression(ce, None, ctx);
                }
                for s in case_stmts {
                    lint_statement(s, ctx);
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
                lint_statement(i, ctx);
            }
            let loop_start = ctx.active_loop_receivers.len();
            if let Some(c) = condition {
                collect_loop_receivers(c, &mut ctx.active_loop_receivers);
            }
            if let Some(c) = condition {
                lint_expression(c, None, ctx);
            }
            if let Some(inc) = increment {
                lint_expression(inc, None, ctx);
            }
            lint_statement(body, ctx);
            ctx.active_loop_receivers.truncate(loop_start);
        }
        Statement::Foreach { iterable, body, .. } => {
            lint_expression(iterable, None, ctx);
            let loop_start = ctx.active_loop_receivers.len();
            if let Some(key) = receiver_key(iterable) {
                ctx.active_loop_receivers.push(key);
            }
            lint_statement(body, ctx);
            ctx.active_loop_receivers.truncate(loop_start);
        }
        Statement::While { condition, body, .. } => {
            lint_expression(condition, None, ctx);
            lint_statement(body, ctx);
        }
        Statement::Return { value, .. } => {
            if let Some(v) = value {
                lint_expression(v, None, ctx);
            }
        }
        Statement::Delete { expression, .. } => {
            lint_expression(expression, None, ctx);
        }
        Statement::Break(_) | Statement::Continue(_) => {}
    }
}

fn lint_expression(expr: &Expression, parent_op: Option<&str>, ctx: &mut LintContext) {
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
                ctx.issues.push(LintIssue {
                    message: "Logical operator (&&/||) nested in a string '+' expression — engine crash"
                        .to_string(),
                    line: span.start.line,
                    is_error: true,
                    rule: "logical-nested-in-concat",
                });
            }
            if operator == "+" {
                // `string.ToLower()` / `ToUpper()` mutate the string in place and
                // return `int`; inside a `+` chain the result becomes a number
                // (and the receiver is silently mutated) instead of the lowercased
                // text. This compiles silently in Enforce, so report a warning.
                for operand in [left.as_ref(), right.as_ref()] {
                    if let Some((method, line)) = mutating_case_call(operand) {
                        ctx.issues.push(LintIssue {
                            message: format!(
                                "{}() mutates the string in place and returns int; \
                                 do not use it in a string '+' concatenation \
                                 (call it on a separate line)",
                                method
                            ),
                            line,
                            is_error: false,
                            rule: "tolower-in-concat",
                        });
                    }
                }
            }
            if operator == "+" || operator == "||" || operator == "&&" {
                // Flag only at the root of a maximal same-operator chain.
                if parent_op != Some(operator.as_str()) {
                    let operands = chain_operand_count(expr, operator);
                    let n_ops = operands.saturating_sub(1);
                    let (rule, threshold) = if operator == "+" {
                        ("concat-chain", ctx.config.max_concat)
                    } else {
                        ("logical-chain", ctx.config.max_logical)
                    };
                    if n_ops > threshold {
                        ctx.issues.push(LintIssue {
                            message: format!(
                                "Chained '{}' ({} operators) exceeds limit ({})",
                                operator, n_ops, threshold
                            ),
                            line: span.start.line,
                            is_error: true,
                            rule,
                        });
                    }
                }
                lint_expression(left, Some(operator.as_str()), ctx);
                lint_expression(right, None, ctx);
            } else {
                lint_expression(left, None, ctx);
                lint_expression(right, None, ctx);
            }
        }
        Expression::Call {
            callee,
            arguments,
            span,
        } => {
            lint_remove_call(callee, arguments, span.start.line, ctx);
            visit_expression_children(expr, &mut |child| lint_expression(child, None, ctx));
        }
        Expression::Ternary { span, .. } => {
            // codeguide: ternary `cond ? a : b` is NOT supported in Enforce Script.
            ctx.issues.push(LintIssue {
                message: "Ternary operator is not supported in Enforce Script".to_string(),
                line: span.start.line,
                is_error: true,
                rule: "ternary",
            });
            visit_expression_children(expr, &mut |child| lint_expression(child, None, ctx));
        }
        _ => {
            visit_expression_children(expr, &mut |child| lint_expression(child, None, ctx));
        }
    }
}

/// Visit direct child expressions (no recursion). `Binary` is listed too so
/// callers that do not care about `parent_op` (e.g. receiver collection) can
/// reuse the same enumeration.
fn visit_expression_children<'a, F: FnMut(&'a Expression)>(expr: &'a Expression, f: &mut F) {
    match expr {
        Expression::Binary { left, right, .. } => {
            f(left);
            f(right);
        }
        Expression::Unary { operand, .. } => f(operand),
        Expression::Call {
            callee, arguments, ..
        } => {
            f(callee);
            for arg in arguments {
                f(arg);
            }
        }
        Expression::MemberAccess { object, .. } => f(object),
        Expression::Index { object, index, .. } => {
            f(object);
            f(index);
        }
        Expression::Cast { expression, .. } => f(expression),
        Expression::Ternary {
            condition,
            then_expr,
            else_expr,
            ..
        } => {
            f(condition);
            f(then_expr);
            f(else_expr);
        }
        Expression::ArrayLiteral { elements, .. } => {
            for element in elements {
                f(element);
            }
        }
        Expression::New { arguments, .. } => {
            for arg in arguments {
                f(arg);
            }
        }
        _ => {}
    }
}

/// Normalized receiver key for an identifier or member-access chain.
/// `this.arr` and `arr` produce the same key (which can collide if a local
/// `arr` shadows the field); `super.arr` and calls/indexes (`GetQueue()`) are
/// intentionally unsupported to avoid false positives.
fn receiver_key(expr: &Expression) -> Option<String> {
    match expr {
        Expression::Identifier(name, _) => Some(name.clone()),
        Expression::MemberAccess { object, member, .. } => {
            if matches!(object.as_ref(), Expression::This(_)) {
                Some(member.clone())
            } else {
                let base = receiver_key(object)?;
                Some(format!("{}.{}", base, member))
            }
        }
        _ => None,
    }
}

fn is_single_zero_argument(arguments: &[Expression]) -> bool {
    matches!(arguments, [Expression::IntLiteral(0, _)])
}

fn lint_remove_call(
    callee: &Expression,
    arguments: &[Expression],
    line: usize,
    ctx: &mut LintContext,
) {
    let Expression::MemberAccess { object, member, .. } = callee else {
        return;
    };
    if member != "Remove" || arguments.len() != 1 {
        return;
    }
    let Some(key) = receiver_key(object) else {
        return;
    };
    if ctx.suppressed_lines.contains(&line) {
        return;
    }
    if ctx.active_loop_receivers.iter().any(|active| active == &key) {
        ctx.issues.push(LintIssue {
            message: "Removing from an array while iterating corrupts order and may skip elements: Remove(index) swaps the last element into index i. Use RemoveOrdered(i) and adjust the index (or iterate backwards / collect removals and delete after the loop).".to_string(),
            line,
            is_error: false,
            rule: ARRAY_SWAP_REMOVE_RULE,
        });
        return;
    }
    if is_single_zero_argument(arguments) {
        ctx.issues.push(LintIssue {
            message: "array.Remove(0) is a swap-remove: the last element moves into index 0 and the order is lost. Use RemoveOrdered(0) for FIFO/ordered lists.".to_string(),
            line,
            is_error: false,
            rule: ARRAY_SWAP_REMOVE_RULE,
        });
    }
}

/// Collect array receivers referenced by `Count()`/`Size()` calls in a `for`
/// loop condition (handles comparisons, compound `&&`/`||`, reversed operands).
fn collect_loop_receivers(expr: &Expression, out: &mut Vec<String>) {
    if let Expression::Call {
        callee, arguments, ..
    } = expr
    {
        if let Expression::MemberAccess { object, member, .. } = callee.as_ref() {
            if (member == "Count" || member == "Size") && arguments.is_empty() {
                if let Some(key) = receiver_key(object) {
                    if !out.contains(&key) {
                        out.push(key);
                    }
                }
            }
        }
    }
    visit_expression_children(expr, &mut |child| collect_loop_receivers(child, out));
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
                rule: "line-break-after-dot",
            });
        }
    }
}

const LINE_BREAK_LOGICAL_RULE: &str = "line-break-around-logical-operator";

/// Flag `||`/`&&` on a line boundary (leading on a new line or trailing before
/// a line break). Calibrated against DayZServer 1.30: the Enforce compiler
/// terminates an expression at a newline (even inside parentheses), so
/// `return a\n || b;`, `return (a\n || b);`, `return a ||\n b;` and
/// `if (a\n && b)` all fail to compile. Function-call argument lists may break
/// after `(`/`,` as long as each argument expression stays on one line.
fn lint_line_break_around_logical_operator(tokens: &[Token], issues: &mut Vec<LintIssue>) {
    let significant: Vec<&Token> = tokens
        .iter()
        .filter(|t| {
            !matches!(
                t.token_type,
                TokenType::Comment(_) | TokenType::Whitespace | TokenType::Newline | TokenType::Eof
            )
        })
        .collect();
    for (i, token) in significant.iter().enumerate() {
        let op = match token.token_type {
            TokenType::LogicalOr => "||",
            TokenType::LogicalAnd => "&&",
            _ => continue,
        };
        if i > 0 && significant[i - 1].line < token.line {
            issues.push(LintIssue {
                message: format!(
                    "Leading '{}' on a new line is not valid in Enforce (a newline terminates the expression); keep the whole expression on one line or use an if-chain",
                    op
                ),
                line: token.line,
                is_error: true,
                rule: LINE_BREAK_LOGICAL_RULE,
            });
            continue;
        }
        if let Some(next) = significant.get(i + 1)
            && next.line > token.line
        {
            issues.push(LintIssue {
                message: format!(
                    "Trailing '{}' before a line break is not valid in Enforce (a newline terminates the expression); keep the whole expression on one line or use an if-chain",
                    op
                ),
                line: token.line,
                is_error: true,
                rule: LINE_BREAK_LOGICAL_RULE,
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
    fn test_line_break_before_or_after_logical_operator_is_error() {
        let cases = [
            (
                "return_or",
                "bool F(bool a, bool b)\n{\n    return a\n        || b;\n}\n",
                4,
                "Leading '||'",
            ),
            (
                "return_and",
                "bool F(bool a, bool b)\n{\n    return a\n        && b;\n}\n",
                4,
                "Leading '&&'",
            ),
            (
                "init_or",
                "bool F(bool a, bool b)\n{\n    bool r = a\n        || b;\n    return r;\n}\n",
                4,
                "Leading '||'",
            ),
            (
                "if_paren_or",
                "bool F(bool a, bool b)\n{\n    if (a\n        || b)\n        return true;\n    return false;\n}\n",
                4,
                "Leading '||'",
            ),
            (
                "return_paren_or",
                "bool F(bool a, bool b)\n{\n    return (a\n        || b);\n}\n",
                4,
                "Leading '||'",
            ),
            (
                "comment_then_or",
                "bool F(bool a, bool b)\n{\n    return a\n        // comment\n        || b;\n}\n",
                5,
                "Leading '||'",
            ),
            (
                "return_trailing_or",
                "bool F(bool a, bool b)\n{\n    return a ||\n        b;\n}\n",
                3,
                "Trailing '||'",
            ),
            (
                "if_trailing_and",
                "bool F(bool a, bool b)\n{\n    if (a &&\n        b)\n        return true;\n    return false;\n}\n",
                3,
                "Trailing '&&'",
            ),
        ];
        for (name, code, line, needle) in cases {
            let issues = lint_code(code);
            let issue = issues
                .iter()
                .find(|i| i.rule == LINE_BREAK_LOGICAL_RULE)
                .unwrap_or_else(|| panic!("{name}: expected issue, got {:?}", issues));
            assert!(issue.is_error, "{name}: {:?}", issue);
            assert_eq!(issue.line, line, "{name}: {:?}", issue);
            assert!(
                issue.message.contains(needle),
                "{name}: expected {needle:?}, got {:?}",
                issue.message
            );
        }
    }

    #[test]
    fn test_valid_multiline_logical_cases_are_not_flagged() {
        let cases = [
            ("single_line", "bool F(bool a, bool b)\n{\n    return a || b && a;\n}\n"),
            (
                "call_comma_and_expression_on_one_line",
                "bool C(bool x, bool y) { return x || y; }\nbool F(bool a, bool b)\n{\n    return C(a,\n        b || a);\n}\n",
            ),
            (
                "call_open_paren_newline",
                "bool C(bool x) { return x; }\nbool F(bool a)\n{\n    return C(\n        a);\n}\n",
            ),
            (
                "if_open_paren_newline",
                "bool F(bool a, bool b)\n{\n    if (\n        a || b)\n        return true;\n    return false;\n}\n",
            ),
            (
                "comment_contains_operator",
                "// a\n// || b\nbool F(bool a, bool b)\n{\n    return a || b; // x &&\n}\n",
            ),
            (
                "crlf_single_line",
                "bool F(bool a, bool b)\r\n{\r\n    return a || b;\r\n}\r\n",
            ),
        ];
        for (name, code) in cases {
            let issues = lint_code(code);
            assert!(
                !issues.iter().any(|i| i.rule == LINE_BREAK_LOGICAL_RULE),
                "{name}: unexpected issue: {:?}",
                issues
            );
        }
    }

    #[test]
    fn test_line_break_logical_operator_rule_id_and_multiple_lines() {
        // Feedback example: each leading operator on its own line is reported.
        let code = "bool F(string actionName)\n{\n    return actionName == \"a\"\n        || actionName == \"b\"\n        || actionName == \"c\";\n}\n";
        let issues = lint_code(code);
        let flagged: Vec<&LintIssue> = issues
            .iter()
            .filter(|i| i.rule == LINE_BREAK_LOGICAL_RULE)
            .collect();
        assert_eq!(flagged.len(), 2, "{:?}", flagged);
        assert_eq!(flagged[0].line, 4);
        assert_eq!(flagged[1].line, 5);
        assert!(flagged.iter().all(|i| i.is_error));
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

    fn array_issues(issues: &[LintIssue]) -> Vec<&LintIssue> {
        issues
            .iter()
            .filter(|i| i.rule == ARRAY_SWAP_REMOVE_RULE)
            .collect()
    }

    #[test]
    fn test_array_remove_head_swap_remove_warning() {
        let code = "class T {\n    void F() {\n        m_ToastQueue.Remove(0);\n    }\n}";
        let issues = lint_code(code);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert!(!found[0].is_error);
        assert_eq!(found[0].line, 3);
        assert_eq!(
            found[0].message,
            "array.Remove(0) is a swap-remove: the last element moves into index 0 and the order is lost. Use RemoveOrdered(0) for FIFO/ordered lists."
        );
    }

    #[test]
    fn test_array_remove_head_this_receiver_normalized() {
        let code = "class T {\n    void F() {\n        this.m_ToastQueue.Remove(0);\n    }\n}";
        let issues = lint_code(code);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert!(!found[0].is_error);
        assert_eq!(found[0].line, 3);
        assert!(found[0].message.contains("swap-remove"));
        assert!(found[0].message.contains("RemoveOrdered(0)"));
    }

    #[test]
    fn test_array_pop_idiom_remove_zero_flagged() {
        let code = "class T {\n    void TakeNextToast() {\n        OSD_QuestToastItem item = m_ToastQueue[0];\n        m_ToastQueue.Remove(0);\n    }\n}";
        let issues = lint_code(code);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert_eq!(found[0].line, 4);
        assert!(found[0].message.contains("swap-remove"));
    }

    #[test]
    fn test_array_remove_nonzero_outside_loop_not_flagged() {
        let code = "class T {\n    void F() {\n        arr.Remove(i);\n        arr.Remove(1);\n    }\n}";
        let issues = lint_code(code);
        assert!(issues.is_empty(), "{:?}", issues);
    }

    #[test]
    fn test_array_remove_complex_receiver_not_flagged() {
        let code = "class T {\n    void F() {\n        GetQueue().Remove(0);\n        super.arr.Remove(0);\n    }\n}";
        let issues = lint_code(code);
        assert!(issues.is_empty(), "{:?}", issues);
    }

    #[test]
    fn test_array_remove_inside_foreach_same_array_single_iteration_warning() {
        let cases = [
            (
                "class T {\n    void F() {\n        foreach (Item x : arr) {\n            arr.Remove(0);\n        }\n    }\n}",
                4,
            ),
            (
                "class T {\n    void F() {\n        foreach (Item x : arr) {\n            arr.Remove(i);\n        }\n    }\n}",
                4,
            ),
            (
                "class T {\n    void F() {\n        foreach (Item x : arr) {\n            if (ok) {\n                arr.Remove(i);\n            }\n        }\n    }\n}",
                5,
            ),
        ];
        for (code, expected_line) in cases {
            let issues = lint_code(code);
            let found = array_issues(&issues);
            assert_eq!(found.len(), 1, "code: {}\nissues: {:?}", code, issues);
            assert!(!found[0].is_error);
            assert_eq!(found[0].line, expected_line);
            assert_eq!(
                found[0].message,
                "Removing from an array while iterating corrupts order and may skip elements: Remove(index) swaps the last element into index i. Use RemoveOrdered(i) and adjust the index (or iterate backwards / collect removals and delete after the loop)."
            );
        }
    }

    #[test]
    fn test_array_remove_inside_for_count_variants_flagged() {
        let cases = [
            "for (int i = 0; i < arr.Count(); i++) { arr.Remove(i); }",
            "for (int i = 0; i != arr.Count(); i++) { arr.Remove(i); }",
            "for (int i = 0; i <= arr.Count(); i++) { arr.Remove(i); }",
            "for (int i = 0; i < arr.Size(); i++) { arr.Remove(i); }",
            "for (int i = 0; arr.Count() > i; i++) { arr.Remove(i); }",
            "for (int i = 0; i < this.m_Arr.Count(); i++) { this.m_Arr.Remove(i); }",
            "for (int i = 0; i < arr.Count() && ok; i++) { arr.Remove(i); }",
        ];
        for body in cases {
            let code = format!("class T {{\n    void F() {{\n        {}\n    }}\n}}", body);
            let issues = lint_code(&code);
            let found = array_issues(&issues);
            assert_eq!(found.len(), 1, "body: {}\nissues: {:?}", body, issues);
            assert!(found[0].message.contains("while iterating"));
        }
    }

    #[test]
    fn test_array_remove_other_array_inside_foreach() {
        let head_code = "class T {\n    void F() {\n        foreach (Item x : a) {\n            b.Remove(0);\n        }\n    }\n}";
        let issues = lint_code(head_code);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert!(found[0].message.contains("swap-remove"));
        assert!(!found[0].message.contains("while iterating"));

        let other_code = "class T {\n    void F() {\n        foreach (Item x : a) {\n            b.Remove(i);\n        }\n    }\n}";
        let issues = lint_code(other_code);
        assert!(issues.is_empty(), "{:?}", issues);
    }

    #[test]
    fn test_array_remove_ordered_not_flagged() {
        let cases = [
            "class T { void F() { arr.RemoveOrdered(0); arr.RemoveOrdered(i); } }",
            "class T { void F() { foreach (Item x : arr) { arr.RemoveOrdered(0); arr.RemoveOrdered(i); } } }",
            "class T { void F() { for (int i = 0; i < arr.Count(); i++) { arr.RemoveOrdered(i); } } }",
        ];
        for code in cases {
            let issues = lint_code(code);
            assert!(issues.is_empty(), "code: {}\nissues: {:?}", code, issues);
        }
    }

    #[test]
    fn test_array_lint_inline_suppression() {
        let same_line = "class T {\n    void F() {\n        arr.Remove(0); // lint:allow array-swap-remove-order\n    }\n}";
        let issues = lint_code(same_line);
        assert!(issues.is_empty(), "{:?}", issues);

        let prev_line = "class T {\n    void F() {\n        // lint:allow array-swap-remove-order\n        arr.Remove(0);\n    }\n}";
        let issues = lint_code(prev_line);
        assert!(issues.is_empty(), "{:?}", issues);

        let unrelated_rule = "class T {\n    void F() {\n        // lint:allow other-rule\n        arr.Remove(0);\n    }\n}";
        let issues = lint_code(unrelated_rule);
        assert_eq!(array_issues(&issues).len(), 1, "{:?}", issues);

        let unrelated_comment = "class T {\n    void F() {\n        // array-swap-remove-order\n        arr.Remove(0);\n    }\n}";
        let issues = lint_code(unrelated_comment);
        assert_eq!(array_issues(&issues).len(), 1, "{:?}", issues);
    }

    #[test]
    fn test_array_lint_suppression_does_not_hide_other_rules() {
        let code = "class T {\n    void F(bool c) {\n        // lint:allow array-swap-remove-order\n        bool x = c ? true : false;\n        arr.Remove(0); // lint:allow array-swap-remove-order\n        bool y = c ? true : false;\n    }\n}";
        let issues = lint_code(code);
        assert!(array_issues(&issues).is_empty(), "{:?}", issues);
        assert_eq!(
            issues
                .iter()
                .filter(|i| i.message.contains("Ternary"))
                .count(),
            2,
            "{:?}",
            issues
        );
    }

    #[test]
    fn test_array_remove_in_while_count_head_flagged() {
        let code = "class T {\n    void F() {\n        while (m_FileList.Count() > 0) {\n            m_FileList.Remove(0);\n        }\n    }\n}";
        let issues = lint_code(code);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert!(found[0].message.contains("swap-remove"));
        assert_eq!(found[0].line, 4);
    }

    #[test]
    fn test_array_swap_remove_feedback_repro_cases() {
        let toast = "class OSD_QuestToastTracker {\n    array<OSD_QuestToastItem> m_ToastQueue;\n    void TakeNextToast() {\n        OSD_QuestToastItem item = m_ToastQueue[0];\n        m_ToastQueue.Remove(0);\n    }\n}";
        let issues = lint_code(toast);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert_eq!(found[0].line, 5);
        assert!(found[0].message.contains("RemoveOrdered(0)"));

        let hit = "class ColdZeroHitBridge {\n    static array<HitData> s_Pending;\n    static void OnHit() {\n        s_Pending.Remove(0);\n    }\n}";
        let issues = lint_code(hit);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert_eq!(found[0].line, 4);
        assert!(found[0].message.contains("swap-remove"));
    }

    #[test]
    fn test_array_remove_nested_foreach_iteration_warnings() {
        let code = "class T {\n    void F() {\n        foreach (Item a : a) {\n            foreach (Item b : b) {\n                a.Remove(i);\n                b.Remove(i);\n            }\n        }\n    }\n}";
        let issues = lint_code(code);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 2, "{:?}", issues);
        assert!(found.iter().all(|i| i.message.contains("while iterating")));
        assert_eq!(found[0].line, 5);
        assert_eq!(found[1].line, 6);
    }

    #[test]
    fn test_array_active_loops_restored_after_nested_loop() {
        let code = "class T {\n    void F() {\n        foreach (Item x : a) {\n            for (int j = 0; j < b.Count(); j++) {\n            }\n            b.Remove(i);\n            a.Remove(i);\n        }\n    }\n}";
        let issues = lint_code(code);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert!(found[0].message.contains("while iterating"));
        assert_eq!(found[0].line, 7);
    }

    #[test]
    fn test_array_remove_in_for_condition_and_increment_flagged() {
        let cases = [
            "for (int i = 0; i < arr.Count(); arr.Remove(i)) {}",
            "for (int i = 0; i < arr.Count() && arr.Remove(i); i++) {}",
        ];
        for body in cases {
            let code = format!("class T {{\n    void F() {{\n        {}\n    }}\n}}", body);
            let issues = lint_code(&code);
            let found = array_issues(&issues);
            assert_eq!(found.len(), 1, "body: {}\nissues: {:?}", body, issues);
            assert!(found[0].message.contains("while iterating"));
            assert_eq!(found[0].line, 3);
        }
    }

    #[test]
    fn test_array_lint_inline_suppression_iteration_warning() {
        let code = "class T {\n    void F() {\n        foreach (Item x : arr) {\n            arr.Remove(i); // lint:allow array-swap-remove-order\n        }\n    }\n}";
        let issues = lint_code(code);
        assert!(issues.is_empty(), "{:?}", issues);
    }

    #[test]
    fn test_array_lint_inline_suppression_multiline_block_comment() {
        let code = "class T {\n    void F() {\n        /* lint:allow array-swap-remove-order\n         * reason */\n        arr.Remove(0);\n    }\n}";
        let issues = lint_code(code);
        assert!(issues.is_empty(), "{:?}", issues);
    }

    #[test]
    fn test_array_lint_inline_suppression_rule_list_parsing() {
        let allowed = [
            "// lint:allow array-swap-remove-order",
            "// lint:allow other-rule, array-swap-remove-order",
            "// lint:allow other-rule; array-swap-remove-order",
        ];
        for comment in allowed {
            let code = format!(
                "class T {{\n    void F() {{\n        arr.Remove(0); {}\n    }}\n}}",
                comment
            );
            let issues = lint_code(&code);
            assert!(
                issues.is_empty(),
                "comment: {}\nissues: {:?}",
                comment,
                issues
            );
        }

        let denied = [
            "// lint:allow ternary: array-swap-remove-order",
            "// lint:allow array-swap-remove-order-typo",
        ];
        for comment in denied {
            let code = format!(
                "class T {{\n    void F() {{\n        arr.Remove(0); {}\n    }}\n}}",
                comment
            );
            let issues = lint_code(&code);
            assert_eq!(issues.len(), 1, "comment: {}\nissues: {:?}", comment, issues);
            assert_eq!(issues[0].rule, ARRAY_SWAP_REMOVE_RULE);
        }
    }

    #[test]
    fn test_array_remove_receiver_chain() {
        let head = "class T {\n    void F() {\n        holder.arr.Remove(0);\n    }\n}";
        let issues = lint_code(head);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert_eq!(found[0].line, 3);
        assert!(found[0].message.contains("swap-remove"));

        let iter = "class T {\n    void F() {\n        foreach (Item x : holder.arr) {\n            holder.arr.Remove(i);\n        }\n    }\n}";
        let issues = lint_code(iter);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert_eq!(found[0].line, 4);
        assert!(found[0].message.contains("while iterating"));
    }

    #[test]
    fn test_array_remove_wrong_arity_not_flagged() {
        let cases = [
            "class T {\n    void F() {\n        arr.Remove();\n        arr.Remove(0, x);\n    }\n}",
            "class T {\n    void F() {\n        foreach (Item x : arr) {\n            arr.Remove();\n            arr.Remove(0, x);\n        }\n    }\n}",
        ];
        for code in cases {
            let issues = lint_code(code);
            assert!(issues.is_empty(), "code: {}\nissues: {:?}", code, issues);
        }
    }

    #[test]
    fn test_array_remove_inside_two_variable_foreach_flagged() {
        let code = "class T {\n    void F() {\n        foreach (int k, Item x : arr) {\n            arr.Remove(i);\n        }\n    }\n}";
        let issues = lint_code(code);
        let found = array_issues(&issues);
        assert_eq!(found.len(), 1, "{:?}", issues);
        assert_eq!(found[0].line, 4);
        assert!(found[0].message.contains("while iterating"));
    }
}
