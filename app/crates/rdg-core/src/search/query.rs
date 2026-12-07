//! 检索查询语法（PoC-27 高级检索）：AND/OR/NOT 布尔、`field:term`
//! 字段限定（file: 按文件名，ext: 按扩展名）、引号短语、括号分组。
//!
//! 设计（Zotero advanced search 先例 + 邮件检索面惯例）：
//! - 纯单词照旧（向后兼容——旧查询零变化直通 FTS）
//! - `a AND b`（缺省算符 = AND）、`a OR b`、`NOT a`
//! - `file:rust` → id 前缀过滤（filename）；`ext:pdf` → 扩展名过滤
//! - `"exact phrase"` → FTS 短语查询直通
//! - 解析失败（括号不闭合等）→ 回落整体自由文本（宽容策略：
//!   检索框不是语法课——用户不知道语法也能查）
//!
//! 语义分层（两阶段执行）：
//! 1. 纯 SQL 可表达面（file:/ext: 过滤）→ lance `only_if` 谓词
//! 2. 词项布尔 → 多路 FTS/LIKE 查询在客户端按布尔组合（lance FTS
//!    单查询无布尔组合面；多查询 + 结果集运算语义同）

use std::collections::BTreeSet;
use std::fmt::Write as _;

/// 解析后的查询。
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedQuery {
    /// 布尔 AST（None = 空查询）。
    pub filter: Option<BoolNode>,
    /// 文件名前缀限定（多个 = OR 语义）。
    pub files: Vec<String>,
    /// 扩展名限定（如 "pdf"——不含点；多个 = OR）。
    pub exts: Vec<String>,
    /// 纯自由文本（所有词项拼接——嵌入向量用；含 field 词外的全部）。
    pub free_text: String,
}

/// 布尔 AST 节点。
#[derive(Debug, Clone, PartialEq)]
pub enum BoolNode {
    Term(String),
    Phrase(String),
    And(Vec<BoolNode>),
    Or(Vec<BoolNode>),
    Not(Box<BoolNode>),
}

/// 词法 token。
#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Phrase(String),
    Field { name: String, value: String },
    And,
    Or,
    Not,
    LParen,
    RParen,
}

fn lex(input: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut rest = input.trim();
    while !rest.is_empty() {
        let bytes = rest.as_bytes();
        match bytes[0] {
            b'(' => { out.push(Tok::LParen); rest = rest[1..].trim_start(); }
            b')' => { out.push(Tok::RParen); rest = rest[1..].trim_start(); }
            b'"' => {
                if let Some(end) = rest[1..].find('"') {
                    out.push(Tok::Phrase(rest[1..1 + end].to_string()));
                    rest = rest[2 + end..].trim_start();
                } else {
                    // 引号不闭合：余下全当短语（宽容）
                    out.push(Tok::Phrase(rest[1..].to_string()));
                    rest = "";
                }
            }
            _ => {
                let word_end = rest
                    .find(|c: char| c.is_whitespace() || c == '(' || c == ')')
                    .unwrap_or(rest.len());
                let word = &rest[..word_end];
                let upper = word.to_ascii_uppercase();
                let tok = match upper.as_str() {
                    "AND" | "&&" => Tok::And,
                    "OR" | "||" => Tok::Or,
                    "NOT" | "!" => Tok::Not,
                    _ => match word.find(':') {
                        Some(p) if p > 0 => Tok::Field {
                            name: word[..p].to_ascii_lowercase(),
                            value: word[p + 1..].to_string(),
                        },
                        _ => Tok::Word(word.to_string()),
                    },
                };
                out.push(tok);
                rest = rest[word_end..].trim_start();
            }
        }
    }
    out
}

/// 语法解析：or_expr → and_expr → not_expr → primary。
/// 失败返 Err（调用方回落自由文本）。
fn parse(input: &str) -> Result<ParsedQuery, String> {
    let toks = lex(input);
    let mut files = Vec::new();
    let mut exts = Vec::new();
    let mut terms = Vec::new();
    let mut pos = 0usize;

    fn peek(toks: &[Tok], pos: usize) -> Option<&Tok> {
        toks.get(pos)
    }

    // 递归下降闭包（显式函数参数传态——Box 递归签名）。
    // 节点为 Option<BoolNode>：None = 本子树无词项（纯 field: 过滤），
    // 邻接组合时 None 透明传播（AND 吸收单元）。
    fn or_expr(
        toks: &[Tok],
        pos: &mut usize,
        files: &mut Vec<String>,
        exts: &mut Vec<String>,
        terms: &mut Vec<String>,
    ) -> Result<Option<BoolNode>, String> {
        let mut nodes = vec![and_expr(toks, pos, files, exts, terms)?];
        loop {
            match peek(toks, *pos) {
                Some(Tok::Or) => {
                    *pos += 1;
                    nodes.push(and_expr(toks, pos, files, exts, terms)?);
                }
                _ => break,
            }
        }
        let mut nodes: Vec<BoolNode> = nodes.into_iter().flatten().collect();
        Ok(match nodes.len() {
            0 => None,
            1 => Some(nodes.pop().unwrap()),
            _ => Some(BoolNode::Or(nodes)),
        })
    }

    fn and_expr(
        toks: &[Tok],
        pos: &mut usize,
        files: &mut Vec<String>,
        exts: &mut Vec<String>,
        terms: &mut Vec<String>,
    ) -> Result<Option<BoolNode>, String> {
        let mut nodes = vec![not_expr(toks, pos, files, exts, terms)?];
        loop {
            match peek(toks, *pos) {
                Some(Tok::And) => {
                    *pos += 1;
                    nodes.push(not_expr(toks, pos, files, exts, terms)?);
                }
                // 隐式 AND：词项/否定/左括/字段项直接邻接（a b = a AND b）
                Some(Tok::Word(_)) | Some(Tok::Phrase(_)) | Some(Tok::Not)
                | Some(Tok::LParen) | Some(Tok::Field { .. }) => {
                    nodes.push(not_expr(toks, pos, files, exts, terms)?);
                }
                _ => break,
            }
        }
        let mut nodes: Vec<BoolNode> = nodes.into_iter().flatten().collect();
        Ok(match nodes.len() {
            0 => None,
            1 => Some(nodes.pop().unwrap()),
            _ => Some(BoolNode::And(nodes)),
        })
    }

    fn not_expr(
        toks: &[Tok],
        pos: &mut usize,
        files: &mut Vec<String>,
        exts: &mut Vec<String>,
        terms: &mut Vec<String>,
    ) -> Result<Option<BoolNode>, String> {
        if let Some(Tok::Not) = peek(toks, *pos) {
            *pos += 1;
            let inner = not_expr(toks, pos, files, exts, terms)?;
            // NOT (纯 field:)：field 过滤无补集 SQL 面——当无词项
            return Ok(inner.map(|n| BoolNode::Not(Box::new(n))));
        }
        primary(toks, pos, files, exts, terms)
    }

    fn primary(
        toks: &[Tok],
        pos: &mut usize,
        files: &mut Vec<String>,
        exts: &mut Vec<String>,
        terms: &mut Vec<String>,
    ) -> Result<Option<BoolNode>, String> {
        let Some(tok) = toks.get(*pos) else {
            return Err("unexpected end".into());
        };
        *pos += 1;
        Ok(match tok.clone() {
            Tok::Word(w) => {
                terms.push(w.clone());
                Some(BoolNode::Term(w))
            }
            Tok::Phrase(p) => {
                terms.push(p.clone());
                Some(BoolNode::Phrase(p))
            }
            Tok::Field { name, value } => {
                if value.is_empty() {
                    return Err(format!("empty field value: {name}:"));
                }
                match name.as_str() {
                    "file" | "filename" | "doc" => {
                        files.push(value);
                        None // 纯 SQL 过滤面——不进布尔树
                    }
                    "ext" | "type" => {
                        exts.push(value.trim_start_matches('.').to_ascii_lowercase());
                        None
                    }
                    // 未知字段：当普通词入 terms（宽容——不炸查询）
                    _ => {
                        let w = format!("{name}:{value}");
                        terms.push(w.clone());
                        Some(BoolNode::Term(w))
                    }
                }
            }
            Tok::LParen => {
                let inner = or_expr(toks, pos, files, exts, terms)?;
                match toks.get(*pos) {
                    Some(Tok::RParen) => {
                        *pos += 1;
                        inner
                    }
                    _ => return Err("unclosed paren".into()),
                }
            }
            Tok::RParen => return Err("unexpected )".into()),
            Tok::And | Tok::Or | Tok::Not => return Err("operator without operand".into()),
        })
    }

    let filter = if toks.is_empty() {
        None
    } else {
        let node = or_expr(&toks, &mut pos, &mut files, &mut exts, &mut terms)?;
        if pos != toks.len() {
            return Err("trailing tokens".into());
        }
        node
    };
    let free_text = terms.join(" ");
    Ok(ParsedQuery { filter, files, exts, free_text })
}

/// 入口：解析失败回落整体自由文本（全词 AND 语义）。
pub fn parse_query(input: &str) -> ParsedQuery {
    if input.trim().is_empty() {
        return ParsedQuery { filter: None, files: Vec::new(), exts: Vec::new(), free_text: String::new() };
    }
    match parse(input) {
        Ok(pq) => pq,
        Err(_) => {
            // 回落：剥 field: 词后整体当短语词集
            let words: Vec<String> = input
                .split_whitespace()
                .filter(|w| {
                    let p = w.find(':').unwrap_or(w.len());
                    !matches!(w[..p].to_ascii_lowercase().as_str(), "file" | "filename" | "doc" | "ext" | "type") || p == w.len()
                })
                .map(|w| w.trim_matches('"').to_string())
                .collect();
            let free_text = words.join(" ");
            let filter = if words.is_empty() {
                None
            } else if words.len() == 1 {
                Some(BoolNode::Term(words[0].clone()))
            } else {
                Some(BoolNode::And(words.into_iter().map(BoolNode::Term).collect()))
            };
            ParsedQuery { filter, files: Vec::new(), exts: Vec::new(), free_text }
        }
    }
}

/// SQL 字面量转义（lance only_if 判例：引号双写 + LIKE 通配转义）。
fn sql_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// lance SQL 谓词：file:/ext: 过滤面（id 形如 `filename#N`——
/// 前缀 LIKE + 扩展名后缀判定）。
pub fn sql_filter(pq: &ParsedQuery) -> Option<String> {
    let mut parts = Vec::new();
    if !pq.files.is_empty() {
        let conds: Vec<String> = pq
            .files
            .iter()
            .map(|f| {
                let pat = format!(
                    "{}%",
                    f.replace('\'', "''").replace('%', r"\%").replace('_', r"\_")
                );
                format!("id LIKE {} ESCAPE '\\'", sql_quote(&pat))
            })
            .collect();
        parts.push(format!("({})", conds.join(" OR ")));
    }
    if !pq.exts.is_empty() {
        let conds: Vec<String> = pq
            .exts
            .iter()
            .map(|e| {
                // chunk id 形如 `filename#N`——ext 在中段（#. 边界），
                // 后缀 LIKE 必须带 # 尾判据
                let pat = format!(
                    "%.{}#%",
                    e.replace('\'', "''").replace('%', r"\%").replace('_', r"\_")
                );
                format!("id LIKE {} ESCAPE '\\'", sql_quote(&pat))
            })
            .collect();
        parts.push(format!("({})", conds.join(" OR ")));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" AND "))
    }
}

/// 布尔 AST 的叶子词清单（去重排序——多路 FTS 查询用）。
pub fn leaf_terms(node: &BoolNode) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    fn walk(n: &BoolNode, out: &mut BTreeSet<String>) {
        match n {
            BoolNode::Term(t) | BoolNode::Phrase(t) => {
                out.insert(t.clone());
            }
            BoolNode::And(v) | BoolNode::Or(v) => {
                for c in v {
                    walk(c, out);
                }
            }
            BoolNode::Not(c) => walk(c, out),
        }
    }
    walk(node, &mut out);
    out
}

/// 诊断面：AST 展平（日志/测试断言用）。
pub fn debug_node(node: &BoolNode) -> String {
    let mut s = String::new();
    fn w(n: &BoolNode, s: &mut String) {
        match n {
            BoolNode::Term(t) => {
                let _ = write!(s, "T({t})");
            }
            BoolNode::Phrase(t) => {
                let _ = write!(s, "P({t})");
            }
            BoolNode::And(v) => {
                let _ = write!(s, "AND(");
                for (i, c) in v.iter().enumerate() {
                    if i > 0 {
                        let _ = write!(s, " ");
                    }
                    w(c, s);
                }
                let _ = write!(s, ")");
            }
            BoolNode::Or(v) => {
                let _ = write!(s, "OR(");
                for (i, c) in v.iter().enumerate() {
                    if i > 0 {
                        let _ = write!(s, " ");
                    }
                    w(c, s);
                }
                let _ = write!(s, ")");
            }
            BoolNode::Not(c) => {
                let _ = write!(s, "NOT(");
                w(c, s);
                let _ = write!(s, ")");
            }
        }
    }
    w(node, &mut s);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_word_backcompat() {
        let pq = parse_query("buffer overflow");
        assert_eq!(pq.free_text, "buffer overflow");
        match &pq.filter {
            Some(BoolNode::And(v)) => assert_eq!(v.len(), 2),
            other => panic!("expected implicit AND, got {other:?}"),
        }
        assert!(pq.files.is_empty() && pq.exts.is_empty());
    }

    #[test]
    fn boolean_or_and_not() {
        let pq = parse_query("heap OR stack AND NOT spray");
        match &pq.filter {
            Some(BoolNode::Or(v)) => {
                assert_eq!(v.len(), 2);
                assert_eq!(v[0], BoolNode::Term("heap".into()));
                match &v[1] {
                    BoolNode::And(a) => {
                        assert_eq!(a[0], BoolNode::Term("stack".into()));
                        assert_eq!(a[1], BoolNode::Not(Box::new(BoolNode::Term("spray".into()))));
                    }
                    other => panic!("AND expected, got {other:?}"),
                }
            }
            other => panic!("OR expected, got {other:?}"),
        }
    }

    #[test]
    fn paren_grouping() {
        let pq = parse_query("(heap OR stack) AND overflow");
        assert!(matches!(&pq.filter, Some(BoolNode::And(v)) if v.len() == 2));
        assert!(matches!(&pq.filter, Some(BoolNode::And(v)) if matches!(&v[0], BoolNode::Or(_))));
    }

    #[test]
    fn field_filters() {
        let pq = parse_query("file:rust kernel ext:pdf");
        assert_eq!(pq.files, vec!["rust"]);
        assert_eq!(pq.exts, vec!["pdf"]);
        assert_eq!(pq.free_text, "kernel");
        // field-only 查询：布尔树空
        let pq2 = parse_query("ext:pdf");
        assert_eq!(pq2.filter, None);
        assert_eq!(pq2.exts, vec!["pdf"]);
        assert_eq!(pq2.free_text, "");
    }

    #[test]
    fn phrase_and_unknown_field() {
        let pq = parse_query("\"buffer overflow\" foo:bar");
        assert!(matches!(&pq.filter, Some(BoolNode::And(v)) if v.len() == 2));
        assert!(matches!(&pq.filter, Some(BoolNode::And(v)) if matches!(&v[0], BoolNode::Phrase(_))));
        // 未知字段宽容入词
        assert!(pq.free_text.contains("foo:bar"));
    }

    #[test]
    fn sql_filter_shape() {
        let pq = parse_query("file:rust ext:pdf");
        let sql = sql_filter(&pq).unwrap();
        assert!(sql.contains("id LIKE 'rust%'"), "file prefix: {sql}");
        assert!(sql.contains("id LIKE '%.pdf#%'"), "ext suffix 带 # 边界: {sql}");
        assert!(sql.contains(" AND "), "两 field 组合: {sql}");
    }

    #[test]
    fn malformed_falls_back() {
        let pq = parse_query("buffer (overflow");
        // 回落自由文本
        assert!(pq.free_text.contains("buffer"));
        assert!(pq.free_text.contains("overflow"));
    }

    #[test]
    fn leaf_terms_dedup() {
        let pq = parse_query("rust AND rust OR rust");
        assert_eq!(leaf_terms(pq.filter.as_ref().unwrap()).len(), 1);
    }

    #[test]
    fn like_injection_escaped() {
        let pq = parse_query("file:a%b_c");
        let sql = sql_filter(&pq).unwrap();
        assert!(sql.contains(r"a\%b\_c%"), "通配转义: {sql}");
    }

    #[test]
    fn quoted_phrase_single_word() {
        let pq = parse_query("\"rust\"");
        assert!(matches!(&pq.filter, Some(BoolNode::Phrase(_))));
        assert_eq!(pq.free_text, "rust");
    }
}
