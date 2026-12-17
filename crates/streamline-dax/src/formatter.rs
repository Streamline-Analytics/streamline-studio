//! Pure-Rust offline DAX Formatter — zero external network calls (never transmits
//! client table, column, or measure names to third-party formatting APIs).

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    Word,
    TableRef,    // 'Table Name'
    ColRef,      // [Measure or Column]
    StringLit,   // "literal"
    Number,
    LParen,
    RParen,
    Comma,
    Operator,
    LineComment,
    BlockComment,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    text: String,
}

const TOP_LEVEL_KEYWORDS: &[&str] = &[
    "DEFINE",
    "EVALUATE",
    "MEASURE",
    "TABLE",
    "COLUMN",
    "FUNCTION",
    "VAR",
    "RETURN",
    "ORDER",
    "START",
];

const UPPER_KEYWORDS: &[&str] = &[
    "DEFINE", "EVALUATE", "MEASURE", "TABLE", "COLUMN", "VAR", "RETURN", "ORDER", "BY", "ASC",
    "DESC", "START", "AT", "IN", "NOT", "AND", "OR", "TRUE", "FALSE", "BLANK",
    "CALCULATE", "CALCULATETABLE", "SUMMARIZECOLUMNS", "SUMMARIZE", "ADDCOLUMNS", "SELECTCOLUMNS",
    "FILTER", "ALL", "ALLEXCEPT", "ALLSELECTED", "REMOVEFILTERS", "KEEPFILTERS", "VALUES",
    "DISTINCT", "TOPN", "ROW", "DATATABLE", "SWITCH", "IF", "COALESCE", "DIVIDE", "SUM", "SUMX",
    "AVERAGE", "AVERAGEX", "COUNT", "COUNTROWS", "DISTINCTCOUNT", "MIN", "MAX", "MINX", "MAXX",
    "RELATED", "RELATEDTABLE", "USERELATIONSHIP", "CROSSFILTER", "TREATAS", "DATESYTD",
    "SAMEPERIODLASTYEAR", "DATEADD", "TOTALYTD", "EARLIER", "ISBLANK", "HASONEVALUE",
    "SELECTEDVALUE", "FORMAT", "CONCATENATEX", "GENERATESERIES", "UNION", "INTERSECT", "EXCEPT",
];

/// Format a DAX query or measure expression offline with consistent indentation & casing.
pub fn format_dax(input: &str) -> String {
    let input = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let tokens = tokenize_dax(input);
    if tokens.is_empty() {
        return String::new();
    }

    let mut out = String::with_capacity(input.len() + 64);
    let mut indent: usize = 0;
    let mut paren_stack: Vec<bool> = Vec::new(); // true = multiline paren block
    let mut at_line_start = true;
    let mut prev_kind: Option<TokenKind> = None;
    let mut i = 0;

    while i < tokens.len() {
        let tok = &tokens[i];
        let upper = tok.text.to_ascii_uppercase();

        match tok.kind {
            TokenKind::LineComment => {
                if !at_line_start {
                    out.push(' ');
                } else {
                    push_indent(&mut out, indent);
                }
                out.push_str(tok.text.trim_end());
                out.push('\n');
                at_line_start = true;
                prev_kind = Some(TokenKind::LineComment);
                i += 1;
                continue;
            }
            TokenKind::BlockComment => {
                if at_line_start {
                    push_indent(&mut out, indent);
                } else {
                    out.push(' ');
                }
                out.push_str(&tok.text);
                out.push('\n');
                at_line_start = true;
                prev_kind = Some(TokenKind::BlockComment);
                i += 1;
                continue;
            }
            _ => {}
        }

        // Top-level clause newlines
        if tok.kind == TokenKind::Word && paren_stack.is_empty() {
            match upper.as_str() {
                "DEFINE" | "EVALUATE" | "ORDER" | "START" => {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    if upper == "EVALUATE" && !out.is_empty() && !out.ends_with("\n\n") {
                        out.push('\n');
                    }
                    indent = 0;
                    at_line_start = true;
                }
                "MEASURE" | "TABLE" | "COLUMN" => {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    indent = 1;
                    at_line_start = true;
                }
                "VAR" | "RETURN" => {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    if indent == 0 {
                        indent = 1;
                    }
                    at_line_start = true;
                }
                _ => {}
            }
        } else if tok.kind == TokenKind::Word && (upper == "VAR" || upper == "RETURN") {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            at_line_start = true;
        }

        match tok.kind {
            TokenKind::LParen => {
                if at_line_start {
                    push_indent(&mut out, indent);
                } else if matches!(prev_kind, Some(TokenKind::Word)) {
                    if let Some(prev_tok) = i.checked_sub(1).and_then(|idx| tokens.get(idx)) {
                        let pu = prev_tok.text.to_ascii_uppercase();
                        if matches!(pu.as_str(), "AND" | "OR" | "IN" | "NOT" | "RETURN" | "BY" | "AT") {
                            out.push(' ');
                        }
                    }
                }
                let multiline = should_break_paren(&tokens, i);
                out.push('(');
                paren_stack.push(multiline);
                if multiline {
                    indent += 1;
                    out.push('\n');
                    at_line_start = true;
                } else {
                    at_line_start = false;
                }
                prev_kind = Some(TokenKind::LParen);
            }
            TokenKind::RParen => {
                let was_multiline = paren_stack.pop().unwrap_or(false);
                if was_multiline {
                    indent = indent.saturating_sub(1);
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                    push_indent(&mut out, indent);
                }
                out.push(')');
                at_line_start = false;
                prev_kind = Some(TokenKind::RParen);
            }
            TokenKind::Comma => {
                out.push(',');
                if paren_stack.last().copied().unwrap_or(false) {
                    out.push('\n');
                    at_line_start = true;
                } else {
                    out.push(' ');
                    at_line_start = false;
                }
                prev_kind = Some(TokenKind::Comma);
            }
            TokenKind::Operator => {
                let text = tok.text.as_str();
                let is_unary = matches!(text, "-" | "+")
                    && matches!(
                        prev_kind,
                        None | Some(TokenKind::LParen) | Some(TokenKind::Comma) | Some(TokenKind::Operator)
                    );
                if at_line_start {
                    push_indent(&mut out, indent);
                } else if text != "."
                    && !matches!(
                        prev_kind,
                        Some(TokenKind::LParen) | Some(TokenKind::Comma) | Some(TokenKind::Operator)
                    )
                {
                    out.push(' ');
                }
                out.push_str(text);
                if !is_unary && text != "." {
                    out.push(' ');
                }
                at_line_start = false;
                prev_kind = Some(TokenKind::Operator);
            }
            TokenKind::ColRef => {
                // Keep 'Table'[Col] and Table[Col] attached with no space!
                if at_line_start {
                    push_indent(&mut out, indent);
                } else if !matches!(
                    prev_kind,
                    Some(TokenKind::TableRef)
                        | Some(TokenKind::Word)
                        | Some(TokenKind::LParen)
                        | Some(TokenKind::Comma)
                        | Some(TokenKind::Operator)
                ) {
                    out.push(' ');
                } else if matches!(prev_kind, Some(TokenKind::Word)) {
                    // If previous word was a keyword (like RETURN [X] or MEASURE), add space!
                    if let Some(prev_tok) = i.checked_sub(1).and_then(|idx| tokens.get(idx)) {
                        let pu = prev_tok.text.to_ascii_uppercase();
                        if TOP_LEVEL_KEYWORDS.contains(&pu.as_str())
                            || matches!(pu.as_str(), "IN" | "NOT" | "AND" | "OR" | "BY" | "AT")
                        {
                            out.push(' ');
                        }
                    }
                }
                out.push_str(&tok.text);
                at_line_start = false;
                prev_kind = Some(TokenKind::ColRef);
            }
            TokenKind::Word => {
                let formatted = if UPPER_KEYWORDS.contains(&upper.as_str()) {
                    upper.clone()
                } else {
                    tok.text.clone()
                };

                if at_line_start {
                    push_indent(&mut out, indent);
                } else if !matches!(
                    prev_kind,
                    Some(TokenKind::LParen) | Some(TokenKind::Comma) | Some(TokenKind::Operator)
                ) {
                    out.push(' ');
                }
                out.push_str(&formatted);

                // Break line after DEFINE / EVALUATE / RETURN when followed by expression
                if matches!(upper.as_str(), "DEFINE" | "EVALUATE") && paren_stack.is_empty() {
                    indent = 1;
                    out.push('\n');
                    at_line_start = true;
                } else {
                    at_line_start = false;
                }
                prev_kind = Some(TokenKind::Word);
            }
            TokenKind::TableRef | TokenKind::StringLit | TokenKind::Number => {
                if at_line_start {
                    push_indent(&mut out, indent);
                } else if !matches!(
                    prev_kind,
                    Some(TokenKind::LParen) | Some(TokenKind::Comma) | Some(TokenKind::Operator)
                ) {
                    out.push(' ');
                }
                out.push_str(&tok.text);
                at_line_start = false;
                prev_kind = Some(tok.kind.clone());
            }
            TokenKind::LineComment | TokenKind::BlockComment => unreachable!(),
        }

        i += 1;
    }

    // Clean up trailing whitespace on each line
    let cleaned: Vec<&str> = out.lines().map(|l| l.trim_end()).collect();
    cleaned.join("\n")
}

/// Break parentheses across lines when there are >= 2 top-level arguments or nested calls/long body.
fn should_break_paren(tokens: &[Token], lparen_idx: usize) -> bool {
    let mut depth = 0usize;
    let mut commas = 0usize;
    let mut total_chars = 0usize;
    let mut nested = false;

    for tok in &tokens[lparen_idx + 1..] {
        match tok.kind {
            TokenKind::LParen => {
                depth += 1;
                nested = true;
            }
            TokenKind::RParen => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            TokenKind::Comma if depth == 0 => {
                commas += 1;
            }
            TokenKind::LineComment | TokenKind::BlockComment => return true,
            TokenKind::Word
                if tok.text.eq_ignore_ascii_case("VAR")
                    || tok.text.eq_ignore_ascii_case("RETURN") =>
            {
                return true;
            }
            _ => {}
        }
        total_chars += tok.text.len() + 1;
        if total_chars > 55 || (commas >= 1 && nested) || commas >= 2 {
            return true;
        }
    }
    false
}

fn push_indent(out: &mut String, level: usize) {
    for _ in 0..level.min(32) {
        out.push_str("    ");
    }
}

fn tokenize_dax(input: &str) -> Vec<Token> {
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < len {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }

        // Line comments: -- or //
        if i + 1 < len && ((c == '-' && chars[i + 1] == '-') || (c == '/' && chars[i + 1] == '/')) {
            let start = i;
            i += 2;
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::LineComment,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }

        // Block comment: /* ... */
        if i + 1 < len && c == '/' && chars[i + 1] == '*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(len);
            tokens.push(Token {
                kind: TokenKind::BlockComment,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }

        // Single-quoted table reference: 'Table Name' (with '' escape)
        if c == '\'' {
            let start = i;
            i += 1;
            while i < len {
                if chars[i] == '\'' {
                    if i + 1 < len && chars[i + 1] == '\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::TableRef,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }

        // Double-quoted string literal: "abc" (with "" escape)
        if c == '"' {
            let start = i;
            i += 1;
            while i < len {
                if chars[i] == '"' {
                    if i + 1 < len && chars[i + 1] == '"' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::StringLit,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }

        // Bracketed column or measure reference: [Total Sales] (with ]] escape)
        if c == '[' {
            let start = i;
            i += 1;
            while i < len {
                if chars[i] == ']' {
                    if i + 1 < len && chars[i + 1] == ']' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            tokens.push(Token {
                kind: TokenKind::ColRef,
                text: chars[start..i].iter().collect(),
            });
            continue;
        }

        match c {
            '(' => {
                tokens.push(Token {
                    kind: TokenKind::LParen,
                    text: "(".to_string(),
                });
                i += 1;
            }
            ')' => {
                tokens.push(Token {
                    kind: TokenKind::RParen,
                    text: ")".to_string(),
                });
                i += 1;
            }
            ',' => {
                tokens.push(Token {
                    kind: TokenKind::Comma,
                    text: ",".to_string(),
                });
                i += 1;
            }
            '=' | '<' | '>' | '&' | '|' | '+' | '-' | '*' | '/' | '^' | ':' => {
                let start = i;
                i += 1;
                if i < len {
                    let two: String = chars[start..=i].iter().collect();
                    if matches!(
                        two.as_str(),
                        "==" | "<>" | "<=" | ">=" | "&&" | "||" | ":="
                    ) {
                        i += 1;
                    }
                }
                tokens.push(Token {
                    kind: TokenKind::Operator,
                    text: chars[start..i].iter().collect(),
                });
            }
            c if c.is_ascii_digit() => {
                let start = i;
                i += 1;
                while i < len && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                tokens.push(Token {
                    kind: TokenKind::Number,
                    text: chars[start..i].iter().collect(),
                });
            }
            c if c.is_alphanumeric() || c == '_' || c == '$' => {
                let start = i;
                i += 1;
                while i < len
                    && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '.' || chars[i] == '$')
                {
                    i += 1;
                }
                tokens.push(Token {
                    kind: TokenKind::Word,
                    text: chars[start..i].iter().collect(),
                });
            }
            _ => {
                tokens.push(Token {
                    kind: TokenKind::Operator,
                    text: c.to_string(),
                });
                i += 1;
            }
        }
    }

    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dax_query_with_var_and_calculate_offline() {
        let raw = "define measure 'Sales'[Net] = var gross = sum('Sales'[Amount]) return calculate(gross, 'Calendar'[Year] = 2026, 'Sales'[Active] = true()) evaluate summarizecolumns('Calendar'[Month], \"Net\", [Net])";
        let formatted = format_dax(raw);
        assert!(formatted.contains("DEFINE"));
        assert!(formatted.contains("MEASURE 'Sales'[Net]"));
        assert!(formatted.contains("CALCULATE("));
        assert!(formatted.contains("EVALUATE"));
        assert!(formatted.contains("SUMMARIZECOLUMNS("));
        assert!(formatted.contains("'Sales'[Amount]"));
    }
}
