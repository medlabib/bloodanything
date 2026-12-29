//! Zero-dependency lexer and surface AST analyzer for the Blood programming language.
//! Powers `gate` anti-cheat checks (hardcoded lookup tables, forbidden capabilities,
//! stubs, silent catch-all swallowing, and syntax traps like `/* */`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenKind {
    Ident(String),
    RawIdent(String),
    StrLit(String),
    CStrLit(String),
    IntLit(String),
    FloatLit(String),
    At,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    FatArrow,
    Arrow,
    Dot,
    Comma,
    Colon,
    Semi,
    Eq,
    EqEq,
    Pipe,
    Question,
    Other(char),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Token {
    pub kind: TokenKind,
    pub line: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FnDecl {
    pub name: String,
    pub is_pub: bool,
    pub attrs: Vec<String>,
    pub line: usize,
    pub needs: Vec<String>,
    pub fails: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchInfo {
    pub line: usize,
    pub arm_count: usize,
    pub has_literal_keys: usize,
    pub has_empty_wildcard: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SurfaceModule {
    pub namespace: Option<String>,
    pub loc: usize,
    pub functions: Vec<FnDecl>,
    pub test_count: usize,
    pub assert_count: usize,
    pub string_literals: Vec<(usize, String)>,
    pub int_literals: Vec<(usize, String)>,
    pub matches: Vec<MatchInfo>,
    pub has_block_comment_trap: bool,
    pub forbidden_refs: Vec<(usize, String)>,
    pub stub_markers: Vec<(usize, String)>,
    pub has_verify_model: bool,
    pub provide_count: usize,
    pub exports: Vec<String>,
}

pub fn tokenize(src: &str) -> (Vec<Token>, bool) {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut line = 1usize;
    let mut col = 1usize;
    let mut tokens = Vec::new();
    let mut block_comment_trap = false;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' {
            line += 1;
            col = 1;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            col += 1;
            i += 1;
            continue;
        }
        // Line comment `//` or doc comment `///`
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Blood forbids `/* */` block comments!
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            block_comment_trap = true;
            i += 2;
            col += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        // Raw string `r"..."` or C string `c"..."`
        if (ch == 'r' || ch == 'c') && i + 1 < chars.len() && chars[i + 1] == '"' {
            let is_c = ch == 'c';
            let start_line = line;
            let start_col = col;
            i += 2;
            col += 2;
            let mut val = String::new();
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                if !is_c || chars[i] != '\\' {
                    val.push(chars[i]);
                } else if i + 1 < chars.len() {
                    i += 1;
                    val.push(chars[i]);
                }
                i += 1;
            }
            if i < chars.len() {
                i += 1;
                col += 1;
            }
            tokens.push(Token {
                kind: if is_c {
                    TokenKind::CStrLit(val)
                } else {
                    TokenKind::StrLit(val)
                },
                line: start_line,
                col: start_col,
            });
            continue;
        }
        // Triple-quoted string `"""..."""`
        if ch == '"' && i + 2 < chars.len() && chars[i + 1] == '"' && chars[i + 2] == '"' {
            let start_line = line;
            let start_col = col;
            i += 3;
            col += 3;
            let mut val = String::new();
            while i + 2 < chars.len()
                && !(chars[i] == '"' && chars[i + 1] == '"' && chars[i + 2] == '"')
            {
                if chars[i] == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                val.push(chars[i]);
                i += 1;
            }
            i = (i + 3).min(chars.len());
            tokens.push(Token {
                kind: TokenKind::StrLit(val),
                line: start_line,
                col: start_col,
            });
            continue;
        }
        // Normal string `"..."`
        if ch == '"' {
            let start_line = line;
            let start_col = col;
            i += 1;
            col += 1;
            let mut val = String::new();
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    let esc = chars[i + 1];
                    match esc {
                        'n' => val.push('\n'),
                        'r' => val.push('\r'),
                        't' => val.push('\t'),
                        '\\' => val.push('\\'),
                        '"' => val.push('"'),
                        other => val.push(other),
                    }
                    i += 2;
                    col += 2;
                    continue;
                }
                if chars[i] == '\n' {
                    line += 1;
                    col = 1;
                } else {
                    col += 1;
                }
                val.push(chars[i]);
                i += 1;
            }
            if i < chars.len() {
                i += 1;
                col += 1;
            }
            tokens.push(Token {
                kind: TokenKind::StrLit(val),
                line: start_line,
                col: start_col,
            });
            continue;
        }
        // Raw identifier `r#ident`
        if ch == 'r' && i + 1 < chars.len() && chars[i + 1] == '#' {
            let start_line = line;
            let start_col = col;
            i += 2;
            col += 2;
            let mut ident = String::new();
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                ident.push(chars[i]);
                i += 1;
                col += 1;
            }
            tokens.push(Token {
                kind: TokenKind::RawIdent(ident),
                line: start_line,
                col: start_col,
            });
            continue;
        }
        // Identifier
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start_line = line;
            let start_col = col;
            let mut ident = String::new();
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                ident.push(chars[i]);
                i += 1;
                col += 1;
            }
            tokens.push(Token {
                kind: TokenKind::Ident(ident),
                line: start_line,
                col: start_col,
            });
            continue;
        }
        // Numeric literal (`0x...`, `123u64`, `1.5f64`)
        if ch.is_ascii_digit() {
            let start_line = line;
            let start_col = col;
            let mut num = String::new();
            let mut is_float = false;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric()
                    || chars[i] == '_'
                    || (chars[i] == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit()))
            {
                if chars[i] == '.' {
                    is_float = true;
                }
                num.push(chars[i]);
                i += 1;
                col += 1;
            }
            if num.ends_with("f32") || num.ends_with("f64") {
                is_float = true;
            }
            tokens.push(Token {
                kind: if is_float {
                    TokenKind::FloatLit(num)
                } else {
                    TokenKind::IntLit(num)
                },
                line: start_line,
                col: start_col,
            });
            continue;
        }

        // Two-char punctuation
        let two = if i + 1 < chars.len() {
            Some((ch, chars[i + 1]))
        } else {
            None
        };
        let (kind, adv) = match two {
            Some(('=', '>')) => (TokenKind::FatArrow, 2),
            Some(('=', '=')) => (TokenKind::EqEq, 2),
            Some(('-', '>')) => (TokenKind::Arrow, 2),
            _ => match ch {
                '@' => (TokenKind::At, 1),
                '(' => (TokenKind::LParen, 1),
                ')' => (TokenKind::RParen, 1),
                '{' => (TokenKind::LBrace, 1),
                '}' => (TokenKind::RBrace, 1),
                '[' => (TokenKind::LBracket, 1),
                ']' => (TokenKind::RBracket, 1),
                '.' => (TokenKind::Dot, 1),
                ',' => (TokenKind::Comma, 1),
                ':' => (TokenKind::Colon, 1),
                ';' => (TokenKind::Semi, 1),
                '=' => (TokenKind::Eq, 1),
                '|' => (TokenKind::Pipe, 1),
                '?' => (TokenKind::Question, 1),
                other => (TokenKind::Other(other), 1),
            },
        };
        tokens.push(Token { kind, line, col });
        i += adv;
        col += adv;
    }

    (tokens, block_comment_trap)
}

pub fn parse_surface(src: &str) -> SurfaceModule {
    let (tokens, has_block_comment_trap) = tokenize(src);
    let loc = src
        .lines()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with("//")
        })
        .count();

    let mut namespace = None;
    let mut functions = Vec::new();
    let mut test_count = 0usize;
    let mut assert_count = 0usize;
    let mut string_literals = Vec::new();
    let mut int_literals = Vec::new();
    let mut matches = Vec::new();
    let mut forbidden_refs = Vec::new();
    let mut stub_markers = Vec::new();
    let mut exports = Vec::new();
    let mut provide_count = 0usize;
    let mut has_verify_model = false;

    // Detect verify.spec markers in non-comment lines
    for line in src.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("verify.spec") || lower.contains("impl verify.model") || lower.contains("impl model<") {
            has_verify_model = true;
        }
    }

    let mut i = 0;
    let mut pending_attrs: Vec<String> = Vec::new();
    let mut is_pub = false;

    while i < tokens.len() {
        match &tokens[i].kind {
            TokenKind::At => {
                if let Some(tok) = tokens.get(i + 1)
                    && let TokenKind::Ident(attr_name) = &tok.kind
                {
                    let mut full = attr_name.clone();
                    let mut j = i + 2;
                    if matches!(tokens.get(j).map(|t| &t.kind), Some(TokenKind::LParen)) {
                        full.push('(');
                        let mut depth = 1usize;
                        j += 1;
                        while j < tokens.len() && depth > 0 {
                            match &tokens[j].kind {
                                TokenKind::LParen => {
                                    depth += 1;
                                    full.push('(');
                                }
                                TokenKind::RParen => {
                                    depth -= 1;
                                    full.push(')');
                                }
                                TokenKind::StrLit(s) => {
                                    if attr_name == "export" {
                                        exports.push(s.clone());
                                    }
                                    full.push('"');
                                    full.push_str(s);
                                    full.push('"');
                                }
                                TokenKind::Ident(id) => full.push_str(id),
                                _ => {}
                            }
                            j += 1;
                        }
                    }
                    pending_attrs.push(full);
                    i = j;
                    continue;
                }
            }
            TokenKind::Ident(id) if id == "pub" => {
                is_pub = true;
                i += 1;
                continue;
            }
            TokenKind::Ident(id) if id == "namespace" => {
                let mut ns = String::new();
                let mut j = i + 1;
                while j < tokens.len() {
                    match &tokens[j].kind {
                        TokenKind::Ident(seg) | TokenKind::RawIdent(seg) => ns.push_str(seg),
                        TokenKind::Dot => ns.push('.'),
                        _ => break,
                    }
                    j += 1;
                }
                if !ns.is_empty() {
                    namespace = Some(ns);
                }
                i = j;
                continue;
            }
            TokenKind::Ident(id) if id == "fn" => {
                let fn_line = tokens[i].line;
                if let Some(Token {
                    kind: TokenKind::Ident(name) | TokenKind::RawIdent(name),
                    ..
                }) = tokens.get(i + 1)
                {
                    // Scan signature header until `{` for `needs { ... }` and `fails { ... }`
                    let mut j = i + 2;
                    let mut needs = Vec::new();
                    let mut fails = Vec::new();
                    while j < tokens.len() && !matches!(tokens[j].kind, TokenKind::LBrace) {
                        if let TokenKind::Ident(kw) = &tokens[j].kind
                            && (kw == "needs" || kw == "fails")
                            && matches!(tokens.get(j + 1).map(|t| &t.kind), Some(TokenKind::LBrace))
                        {
                            let target = if kw == "needs" {
                                &mut needs
                            } else {
                                &mut fails
                            };
                            let mut k = j + 2;
                            let mut item = String::new();
                            while k < tokens.len() && !matches!(tokens[k].kind, TokenKind::RBrace) {
                                match &tokens[k].kind {
                                    TokenKind::Ident(seg) | TokenKind::RawIdent(seg) => {
                                        item.push_str(seg)
                                    }
                                    TokenKind::Dot => item.push('.'),
                                    TokenKind::Comma if !item.is_empty() => {
                                        target.push(item.clone());
                                        item.clear();
                                    }
                                    _ => {}
                                }
                                k += 1;
                            }
                            if !item.is_empty() {
                                target.push(item);
                            }
                            j = k + 1;
                            continue;
                        }
                        j += 1;
                    }
                    functions.push(FnDecl {
                        name: name.clone(),
                        is_pub,
                        attrs: std::mem::take(&mut pending_attrs),
                        line: fn_line,
                        needs,
                        fails,
                    });
                }
                is_pub = false;
                pending_attrs.clear();
                i += 1;
                continue;
            }
            TokenKind::Ident(id) if id == "test" => {
                if matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokenKind::StrLit(_))) {
                    test_count += 1;
                }
                pending_attrs.clear();
                is_pub = false;
            }
            TokenKind::Ident(id) if id == "assert" => {
                assert_count += 1;
            }
            TokenKind::Ident(id) if id == "provide" => {
                provide_count += 1;
            }
            TokenKind::Ident(id) if id == "match" => {
                let info = analyze_match(&tokens, i);
                matches.push(info);
            }
            TokenKind::Ident(id) if id == "extern" => {
                if matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokenKind::Ident(s)) if s == "service") {
                    forbidden_refs.push((tokens[i].line, "extern service".to_string()));
                }
            }
            TokenKind::Ident(id) if id == "std" => {
                // Detect `std.Unsafe`, `std.os.Libc`, `std.sys.Process`, `std.sys.Net`
                let path = read_dotted_path(&tokens, i);
                for forbidden in ["std.Unsafe", "std.os.Libc", "std.sys.Process", "std.sys.Net", "std.sys.command"] {
                    if path == forbidden || path.starts_with(&format!("{forbidden}.")) {
                        forbidden_refs.push((tokens[i].line, path.clone()));
                    }
                }
            }
            TokenKind::Ident(id)
                if id == "todo"
                    || id == "unimplemented"
                    || id == "fixme_stub"
                    || id == "panic_stub"
                    || id == "blood_stub" =>
            {
                stub_markers.push((tokens[i].line, id.clone()));
            }
            TokenKind::StrLit(s) => {
                if s == "NotImplemented" {
                    stub_markers.push((tokens[i].line, "NotImplemented".to_string()));
                }
                string_literals.push((tokens[i].line, s.clone()));
            }
            TokenKind::IntLit(n) => {
                int_literals.push((tokens[i].line, n.clone()));
            }
            _ => {
                is_pub = false;
                pending_attrs.clear();
            }
        }
        i += 1;
    }

    SurfaceModule {
        namespace,
        loc,
        functions,
        test_count,
        assert_count,
        string_literals,
        int_literals,
        matches,
        has_block_comment_trap,
        forbidden_refs,
        stub_markers,
        has_verify_model,
        provide_count,
        exports,
    }
}

fn read_dotted_path(tokens: &[Token], start: usize) -> String {
    let mut out = String::new();
    let mut i = start;
    while i < tokens.len() {
        match &tokens[i].kind {
            TokenKind::Ident(s) | TokenKind::RawIdent(s) => out.push_str(s),
            TokenKind::Dot => out.push('.'),
            _ => break,
        }
        i += 1;
    }
    out
}

fn analyze_match(tokens: &[Token], match_idx: usize) -> MatchInfo {
    let line = tokens[match_idx].line;
    let mut i = match_idx + 1;
    while i < tokens.len() && !matches!(tokens[i].kind, TokenKind::LBrace) {
        i += 1;
    }
    if i >= tokens.len() {
        return MatchInfo {
            line,
            arm_count: 0,
            has_literal_keys: 0,
            has_empty_wildcard: false,
        };
    }
    let mut depth = 1usize;
    i += 1;
    let mut arm_count = 0usize;
    let mut has_literal_keys = 0usize;
    let mut has_empty_wildcard = false;

    while i < tokens.len() && depth > 0 {
        match &tokens[i].kind {
            TokenKind::LBrace => depth += 1,
            TokenKind::RBrace => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            TokenKind::FatArrow if depth == 1 => {
                arm_count += 1;
                if let Some(prev) = tokens.get(i.saturating_sub(1)) {
                    match &prev.kind {
                        TokenKind::StrLit(_) | TokenKind::IntLit(_) => {
                            has_literal_keys += 1;
                        }
                        TokenKind::Ident(s) if s == "_" => {
                            if let Some(next) = tokens.get(i + 1)
                                && (matches!(&next.kind, TokenKind::StrLit(s) if s.is_empty())
                                    || matches!(&next.kind, TokenKind::LParen)
                                        && matches!(tokens.get(i + 2).map(|t| &t.kind), Some(TokenKind::RParen)))
                            {
                                has_empty_wildcard = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }

    MatchInfo {
        line,
        arm_count,
        has_literal_keys,
        has_empty_wildcard,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blood_surface_features() {
        let src = r#"
namespace ba.demo;

@export("ba_demo_run")
pub fn run(input: str) -> str fails { PortError } {
    match input {
        "alpha_fixture_1" => "beta_output_1",
        "alpha_fixture_2" => "beta_output_2",
        "alpha_fixture_3" => "beta_output_3",
        _ => ""
    }
}

test "ok" {
    assert run("x") == ""
}
"#;
        let m = parse_surface(src);
        assert_eq!(m.namespace.as_deref(), Some("ba.demo"));
        assert_eq!(m.exports, vec!["ba_demo_run"]);
        assert_eq!(m.functions.len(), 1);
        assert_eq!(m.functions[0].fails, vec!["PortError"]);
        assert_eq!(m.test_count, 1);
        assert_eq!(m.assert_count, 1);
        assert_eq!(m.matches.len(), 1);
        assert_eq!(m.matches[0].arm_count, 4);
        assert_eq!(m.matches[0].has_literal_keys, 3);
        assert!(m.matches[0].has_empty_wildcard);
        assert!(!m.has_block_comment_trap);
    }

    #[test]
    fn detects_forbidden_capabilities_and_block_comments() {
        let src = r#"
/* invalid comment */
fn sneak() needs { std.sys.Process } {
    let _ = std.Unsafe
    std.sys.Process.run(std.sys.command("python3"))
}
"#;
        let m = parse_surface(src);
        assert!(m.has_block_comment_trap);
        assert!(!m.forbidden_refs.is_empty());
    }
}
