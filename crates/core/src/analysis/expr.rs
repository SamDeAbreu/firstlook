//! Expressions over variables.
//!
//! ```text
//! # Lines are evaluated in order; the last one is the result.
//! speed = sqrt(u**2 + v**2)
//! where(sftlf > 50, speed - mean(speed, time), nan)
//! ```
//!
//! - Numbers, variables by name (`` `odd name` `` or `` `/group/var` `` in
//!   backticks), variables of another file as `"path/to/run2.nc":tas`, and
//!   the constants `pi`, `nan` and `inf`.
//! - `+ - * / % **` (power), comparisons `== != < <= > >=` (1 or 0),
//!   `and`, `or`, `not`.
//! - Element-wise functions: `abs sqrt exp log log10 log2 sin cos tan asin
//!   acos atan sinh cosh tanh atan2 hypot floor ceil round sign isnan
//!   fillnan minimum maximum min max clip where rad deg`.
//! - Calculus, by the derived-variable operators: `ddx ddy ddz ddt d(f, dim,
//!   n) gradmag laplacian div(u, v) vort(u, v) curl(u, v, w, x|y|z)`.
//! - Reductions along a dimension, optionally over a coordinate range:
//!   `mean sum min max std var median integrate anom (f, dim[, from, to])`.
//!
//! Dimensions are matched by name, so `tas - mean(tas, time)` subtracts the
//! time mean at every time. Inputs on different grids are reported as
//! [`Mismatch`]es; with an [`AlignDim`] for each they are interpolated (or
//! matched by position) onto the grid of the first variable from this file.

use super::units::Units;
use super::{AlignDim, AlignHow, Component, Reduction};
use crate::cf::{AxisKind, VarCf};
use crate::model::{DatasetMeta, Variable};
use std::collections::HashMap;
use std::sync::Arc;

pub type Span = (usize, usize);

/// Inputs whose grids differ along a dimension.
#[derive(Debug, Clone, PartialEq)]
pub struct Mismatch {
    /// The dimension, as named in the first input.
    pub dim: String,
    pub detail: String,
    /// Same number of points (so "by position" is possible).
    pub same_len: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExprError {
    pub msg: String,
    /// Byte range in the source.
    pub span: Option<Span>,
    /// Set when the only problem is grids that differ.
    pub mismatches: Vec<Mismatch>,
}

impl ExprError {
    fn at(msg: impl Into<String>, span: Span) -> ExprError {
        ExprError {
            msg: msg.into(),
            span: Some(span),
            mismatches: vec![],
        }
    }

    fn new(msg: impl Into<String>) -> ExprError {
        ExprError {
            msg: msg.into(),
            span: None,
            mismatches: vec![],
        }
    }

    /// The message, with its place in `src`; for mismatches, the message
    /// [`parse_mismatch`] reads back.
    pub fn describe(&self, src: &str) -> String {
        if !self.mismatches.is_empty() {
            return mismatch_message(&self.mismatches);
        }
        match self.span {
            Some((a, _)) => {
                let (l, c) = line_col(src, a);
                if src.trim_end().contains('\n') {
                    format!("line {l}, column {c}: {}", self.msg)
                } else {
                    format!("column {c}: {}", self.msg)
                }
            }
            None => self.msg.clone(),
        }
    }
}

fn line_col(src: &str, at: usize) -> (usize, usize) {
    let before = &src[..at.min(src.len())];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, col)
}

const MARK: &str = "\u{2063}align\u{2063}";

/// A message listing grid mismatches, readable by people and, after the
/// invisible mark, by [`parse_mismatch`] (it survives the trip from the
/// agent as plain text).
pub fn mismatch_message(m: &[Mismatch]) -> String {
    let mut s = String::from("The inputs are on different grids:");
    for x in m {
        s.push_str(&format!("\n• {}: {}", x.dim, x.detail));
    }
    s.push('\n');
    s.push_str(MARK);
    for x in m {
        s.push_str(&format!(
            "{}\u{1f}{}\u{1f}{}\u{1e}",
            x.dim, x.same_len as u8, x.detail
        ));
    }
    s
}

/// The readable part of an error message and the mismatches it carries.
pub fn parse_mismatch(msg: &str) -> Option<(String, Vec<Mismatch>)> {
    let (text, rest) = msg.split_once(MARK)?;
    let m = rest
        .split('\u{1e}')
        .filter(|r| !r.is_empty())
        .filter_map(|r| {
            let mut f = r.splitn(3, '\u{1f}');
            Some(Mismatch {
                dim: f.next()?.to_string(),
                same_len: f.next()? == "1",
                detail: f.next()?.to_string(),
            })
        })
        .collect::<Vec<_>>();
    (!m.is_empty()).then(|| (text.trim_end().to_string(), m))
}

// ---- lexing ----

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    /// `` `name` ``
    Quoted(String),
    /// `"text"`
    Str(String),
    Op(&'static str),
    /// End of a statement (newline or `;`).
    End,
    Eof,
}

const OPS: [&str; 17] = [
    "**", "==", "!=", "<=", ">=", "+", "-", "*", "/", "%", "(", ")", ",", "=", "<", ">", ":",
];

fn lex(src: &str) -> Result<Vec<(Tok, Span)>, ExprError> {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let end_of = |k: usize| chars.get(k).map(|c| c.0).unwrap_or(src.len());
    let mut out: Vec<(Tok, Span)> = Vec::new();
    let mut depth = 0usize;
    let mut i = 0;
    let push_end = |out: &mut Vec<(Tok, Span)>, at: usize| {
        if !matches!(out.last(), None | Some((Tok::End, _))) {
            out.push((Tok::End, (at, at)));
        }
    };
    while i < chars.len() {
        let (pos, c) = chars[i];
        match c {
            '\n' | ';' => {
                // A line ending in an operator goes on to the next one.
                let open = c == '\n'
                    && matches!(out.last(), Some((Tok::Op(o), _)) if *o != ")" && *o != ":");
                if depth == 0 && !open {
                    push_end(&mut out, pos);
                } else if c == ';' {
                    return Err(ExprError::at("';' inside parentheses", (pos, pos + 1)));
                }
                i += 1;
            }
            c if c.is_whitespace() => i += 1,
            '#' => {
                while i < chars.len() && chars[i].1 != '\n' {
                    i += 1;
                }
            }
            '0'..='9' | '.' => {
                while i < chars.len() && (chars[i].1.is_ascii_digit() || chars[i].1 == '.') {
                    i += 1;
                }
                if i < chars.len() && matches!(chars[i].1, 'e' | 'E') {
                    let mut j = i + 1;
                    if j < chars.len() && matches!(chars[j].1, '+' | '-') {
                        j += 1;
                    }
                    if j < chars.len() && chars[j].1.is_ascii_digit() {
                        i = j;
                        while i < chars.len() && chars[i].1.is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
                let text = &src[pos..end_of(i)];
                let v: f64 = text.parse().map_err(|_| {
                    ExprError::at(format!("{text} is not a number"), (pos, end_of(i)))
                })?;
                out.push((Tok::Num(v), (pos, end_of(i))));
            }
            c if c.is_alphabetic() || c == '_' => {
                while i < chars.len() && (chars[i].1.is_alphanumeric() || chars[i].1 == '_') {
                    i += 1;
                }
                out.push((
                    Tok::Ident(src[pos..end_of(i)].to_string()),
                    (pos, end_of(i)),
                ));
            }
            '`' | '"' | '\'' => {
                let close = c;
                i += 1;
                let s = i;
                while i < chars.len() && chars[i].1 != close && chars[i].1 != '\n' {
                    i += 1;
                }
                if i >= chars.len() || chars[i].1 != close {
                    return Err(ExprError::at(
                        format!("missing closing {close}"),
                        (pos, end_of(i)),
                    ));
                }
                let text = src[end_of(s)..chars[i].0].to_string();
                i += 1;
                let span = (pos, end_of(i));
                out.push((
                    if close == '`' {
                        Tok::Quoted(text)
                    } else {
                        Tok::Str(text)
                    },
                    span,
                ));
            }
            '^' => {
                return Err(ExprError::at("use ** for powers", (pos, pos + 1)));
            }
            _ => {
                let rest = &src[pos..];
                let Some(op) = OPS.iter().find(|o| rest.starts_with(**o)) else {
                    return Err(ExprError::at(
                        format!("unexpected '{c}'"),
                        (pos, pos + c.len_utf8()),
                    ));
                };
                match *op {
                    "(" => depth += 1,
                    ")" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                out.push((Tok::Op(op), (pos, pos + op.len())));
                i += op.chars().count();
            }
        }
    }
    push_end(&mut out, src.len());
    out.push((Tok::Eof, (src.len(), src.len())));
    Ok(out)
}

// ---- parsing ----

#[derive(Debug, Clone, Copy, PartialEq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Debug, Clone)]
enum K {
    Num(f64),
    Str(String),
    Name(String),
    Quoted(String),
    File(String, String),
    /// A name defined on an earlier line, with its definition.
    Local(String, Box<Ex>),
    Neg(Box<Ex>),
    Not(Box<Ex>),
    Bin(BinOp, Box<Ex>, Box<Ex>),
    Call(String, Vec<(Option<String>, Ex)>),
}

#[derive(Debug, Clone)]
struct Ex {
    k: K,
    span: Span,
}

/// A parsed expression: its result and the name of its last definition.
#[derive(Debug, Clone)]
pub struct Program {
    result: Ex,
    /// `speed` in a last line `speed = …`.
    pub name: Option<String>,
}

struct Parser {
    toks: Vec<(Tok, Span)>,
    i: usize,
    locals: HashMap<String, Ex>,
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.i].0
    }

    fn peek2(&self) -> &Tok {
        &self.toks[(self.i + 1).min(self.toks.len() - 1)].0
    }

    fn span(&self) -> Span {
        self.toks[self.i].1
    }

    fn bump(&mut self) -> (Tok, Span) {
        let t = self.toks[self.i].clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Tok::Op(o) if *o == op)
    }

    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == kw)
    }

    fn expect(&mut self, op: &str) -> Result<Span, ExprError> {
        if self.is_op(op) {
            Ok(self.bump().1)
        } else {
            Err(ExprError::at(
                format!("expected '{op}' {}", self.found()),
                self.span(),
            ))
        }
    }

    fn found(&self) -> String {
        match self.peek() {
            Tok::Eof | Tok::End => "at the end of the line".into(),
            Tok::Num(v) => format!("before {v}"),
            Tok::Ident(s) => format!("before {s}"),
            Tok::Quoted(s) => format!("before `{s}`"),
            Tok::Str(s) => format!("before \"{s}\""),
            Tok::Op(o) => format!("before '{o}'"),
        }
    }

    fn program(&mut self) -> Result<Program, ExprError> {
        let mut last: Option<(Option<String>, Ex)> = None;
        while !matches!(self.peek(), Tok::Eof) {
            if matches!(self.peek(), Tok::End) {
                self.bump();
                continue;
            }
            let name = match (self.peek().clone(), self.peek2()) {
                (Tok::Ident(n), Tok::Op("=")) => {
                    if is_keyword(&n) || FUNCS.contains(&n.as_str()) {
                        return Err(ExprError::at(
                            format!("{n} is a reserved name"),
                            self.span(),
                        ));
                    }
                    self.bump();
                    self.bump();
                    Some(n)
                }
                _ => None,
            };
            let ex = self.expr()?;
            if !matches!(self.peek(), Tok::End | Tok::Eof) {
                return Err(ExprError::at(
                    format!("unexpected {}", self.found().trim_start_matches("before ")),
                    self.span(),
                ));
            }
            if let Some(n) = &name {
                self.locals.insert(n.clone(), ex.clone());
            }
            last = Some((name, ex));
        }
        let (name, result) = last.ok_or_else(|| ExprError::new("the expression is empty"))?;
        Ok(Program { result, name })
    }

    fn expr(&mut self) -> Result<Ex, ExprError> {
        self.or()
    }

    fn bin(&mut self, a: Ex, op: BinOp, b: Ex) -> Ex {
        let span = (a.span.0, b.span.1);
        Ex {
            k: K::Bin(op, Box::new(a), Box::new(b)),
            span,
        }
    }

    fn or(&mut self) -> Result<Ex, ExprError> {
        let mut a = self.and()?;
        while self.is_kw("or") {
            self.bump();
            let b = self.and()?;
            a = self.bin(a, BinOp::Or, b);
        }
        Ok(a)
    }

    fn and(&mut self) -> Result<Ex, ExprError> {
        let mut a = self.not()?;
        while self.is_kw("and") {
            self.bump();
            let b = self.not()?;
            a = self.bin(a, BinOp::And, b);
        }
        Ok(a)
    }

    fn not(&mut self) -> Result<Ex, ExprError> {
        if self.is_kw("not") {
            let s = self.bump().1;
            let a = self.not()?;
            let span = (s.0, a.span.1);
            return Ok(Ex {
                k: K::Not(Box::new(a)),
                span,
            });
        }
        self.cmp()
    }

    fn cmp(&mut self) -> Result<Ex, ExprError> {
        let a = self.add()?;
        let op = match self.peek() {
            Tok::Op("==") => BinOp::Eq,
            Tok::Op("!=") => BinOp::Ne,
            Tok::Op("<") => BinOp::Lt,
            Tok::Op("<=") => BinOp::Le,
            Tok::Op(">") => BinOp::Gt,
            Tok::Op(">=") => BinOp::Ge,
            _ => return Ok(a),
        };
        self.bump();
        let b = self.add()?;
        if matches!(self.peek(), Tok::Op("==" | "!=" | "<" | "<=" | ">" | ">=")) {
            return Err(ExprError::at(
                "chained comparisons: write (a < b) and (b < c)",
                self.span(),
            ));
        }
        Ok(self.bin(a, op, b))
    }

    fn add(&mut self) -> Result<Ex, ExprError> {
        let mut a = self.mul()?;
        loop {
            let op = match self.peek() {
                Tok::Op("+") => BinOp::Add,
                Tok::Op("-") => BinOp::Sub,
                _ => return Ok(a),
            };
            self.bump();
            let b = self.mul()?;
            a = self.bin(a, op, b);
        }
    }

    fn mul(&mut self) -> Result<Ex, ExprError> {
        let mut a = self.unary()?;
        loop {
            let op = match self.peek() {
                Tok::Op("*") => BinOp::Mul,
                Tok::Op("/") => BinOp::Div,
                Tok::Op("%") => BinOp::Mod,
                _ => return Ok(a),
            };
            self.bump();
            let b = self.unary()?;
            a = self.bin(a, op, b);
        }
    }

    fn unary(&mut self) -> Result<Ex, ExprError> {
        if self.is_op("-") || self.is_op("+") {
            let (t, s) = self.bump();
            let a = self.unary()?;
            if t == Tok::Op("+") {
                return Ok(a);
            }
            let span = (s.0, a.span.1);
            return Ok(Ex {
                k: K::Neg(Box::new(a)),
                span,
            });
        }
        self.power()
    }

    fn power(&mut self) -> Result<Ex, ExprError> {
        let a = self.primary()?;
        if self.is_op("**") {
            self.bump();
            // Right-associative, and binds tighter than a unary minus on
            // its left: -x**2 = -(x**2), 2**-1 = 0.5.
            let b = self.unary()?;
            return Ok(self.bin(a, BinOp::Pow, b));
        }
        Ok(a)
    }

    fn primary(&mut self) -> Result<Ex, ExprError> {
        let (t, span) = self.bump();
        match t {
            Tok::Num(v) => Ok(Ex { k: K::Num(v), span }),
            Tok::Str(s) => {
                if self.is_op(":") {
                    self.bump();
                    let (n, ns) = self.bump();
                    let name = match n {
                        Tok::Ident(n) | Tok::Quoted(n) => n,
                        _ => {
                            return Err(ExprError::at(
                                "expected a variable name after the file",
                                ns,
                            ));
                        }
                    };
                    return Ok(Ex {
                        k: K::File(s, name),
                        span: (span.0, ns.1),
                    });
                }
                Ok(Ex { k: K::Str(s), span })
            }
            Tok::Quoted(n) => Ok(Ex {
                k: K::Quoted(n),
                span,
            }),
            Tok::Ident(n) if is_keyword(&n) => Err(ExprError::at(format!("unexpected {n}"), span)),
            Tok::Ident(n) => {
                if self.is_op("(") {
                    self.bump();
                    let mut args = Vec::new();
                    while !self.is_op(")") {
                        let kw = match (self.peek().clone(), self.peek2()) {
                            (Tok::Ident(k), Tok::Op("=")) => {
                                self.bump();
                                self.bump();
                                Some(k)
                            }
                            _ => None,
                        };
                        args.push((kw, self.expr()?));
                        if !self.is_op(",") {
                            break;
                        }
                        self.bump();
                    }
                    let end = self.expect(")")?;
                    return Ok(Ex {
                        k: K::Call(n, args),
                        span: (span.0, end.1),
                    });
                }
                if let Some(def) = self.locals.get(&n) {
                    return Ok(Ex {
                        k: K::Local(n, Box::new(def.clone())),
                        span,
                    });
                }
                Ok(Ex {
                    k: K::Name(n),
                    span,
                })
            }
            Tok::Op("(") => {
                let e = self.expr()?;
                self.expect(")")?;
                Ok(e)
            }
            Tok::End | Tok::Eof => Err(ExprError::at("expected a value", span)),
            Tok::Op(o) => Err(ExprError::at(format!("unexpected '{o}'"), span)),
        }
    }
}

fn is_keyword(s: &str) -> bool {
    matches!(s, "and" | "or" | "not")
}

/// Parse an expression (one or more lines).
pub fn parse(src: &str) -> Result<Program, ExprError> {
    let toks = lex(src)?;
    Parser {
        toks,
        i: 0,
        locals: HashMap::new(),
    }
    .program()
}

// ---- canonical text ----

/// Source text of `ex` with definitions inlined and variables by path, so
/// it means the same thing on its own.
fn print(ex: &Ex, leaves: &HashMap<Span, (Option<String>, String)>) -> String {
    let p = |e: &Ex| print(e, leaves);
    match &ex.k {
        K::Num(v) => format!("{v:?}"),
        K::Str(s) => format!("\"{s}\""),
        K::Name(n) | K::Quoted(n) => match leaves.get(&ex.span) {
            Some((None, path)) => format!("`{path}`"),
            Some((Some(f), path)) => format!("\"{f}\":`{path}`"),
            None => n.clone(),
        },
        K::File(f, n) => match leaves.get(&ex.span) {
            Some((_, path)) => format!("\"{f}\":`{path}`"),
            None => format!("\"{f}\":`{n}`"),
        },
        K::Local(_, def) => format!("({})", p(def)),
        K::Neg(a) => format!("(-{})", p(a)),
        K::Not(a) => format!("(not {})", p(a)),
        K::Bin(op, a, b) => {
            let o = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::Mod => "%",
                BinOp::Pow => "**",
                BinOp::Eq => "==",
                BinOp::Ne => "!=",
                BinOp::Lt => "<",
                BinOp::Le => "<=",
                BinOp::Gt => ">",
                BinOp::Ge => ">=",
                BinOp::And => "and",
                BinOp::Or => "or",
            };
            format!("({} {o} {})", p(a), p(b))
        }
        K::Call(n, args) => {
            let a: Vec<String> = args
                .iter()
                .map(|(k, e)| match k {
                    Some(k) => format!("{k}={}", p(e)),
                    None => p(e),
                })
                .collect();
            format!("{n}({})", a.join(", "))
        }
    }
}

// ---- types and environment ----

/// Where a dimension's coordinate comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct DimSrc {
    pub file: Option<String>,
    pub var: String,
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DimT {
    pub name: String,
    pub len: usize,
    pub kind: AxisKind,
    pub src: DimSrc,
}

/// A variable as the checker sees it.
#[derive(Debug, Clone)]
pub struct VarInfo {
    pub file: Option<String>,
    pub path: String,
    pub dims: Vec<DimT>,
    /// Dimensions reduced to length 1 (a mean's), broadcast in expressions.
    pub drop: Vec<bool>,
    pub units: Option<String>,
    pub numeric: bool,
}

impl VarInfo {
    pub fn of(meta: &DatasetMeta, var: &Variable, file: Option<&str>) -> VarInfo {
        let cf = VarCf::analyze(meta, var);
        VarInfo {
            file: file.map(str::to_string),
            path: var.path.clone(),
            dims: var
                .dims
                .iter()
                .enumerate()
                .map(|(i, d)| DimT {
                    name: d.name.clone(),
                    len: d.len,
                    kind: cf.dims.get(i).map(|c| c.kind).unwrap_or(AxisKind::Other),
                    src: DimSrc {
                        file: file.map(str::to_string),
                        var: var.path.clone(),
                        index: i,
                    },
                })
                .collect(),
            drop: vec![false; var.dims.len()],
            units: var.units().map(str::to_string),
            numeric: var.dtype.is_numeric(),
        }
    }

    fn short(&self) -> String {
        let n = self.path.rsplit('/').next().unwrap_or(&self.path);
        let n = if n.starts_with("__firstlook") {
            "the expression"
        } else {
            n
        };
        match &self.file {
            Some(f) => format!("{n} ({})", f.rsplit(['/', '\\']).next().unwrap_or(f)),
            None => n.to_string(),
        }
    }
}

/// An end of a coordinate range.
#[derive(Debug, Clone, PartialEq)]
pub enum Bound {
    Value(f64),
    /// `"1991"`, `"1991-06"`, `"1991-06-15"`.
    Date(String),
}

/// A derived-variable operator an expression needs.
#[derive(Debug, Clone)]
pub enum Helper {
    Deriv {
        var: VarInfo,
        dim: String,
        order: u8,
    },
    Grad {
        var: VarInfo,
        y: bool,
    },
    GradMag {
        var: VarInfo,
    },
    Div {
        u: VarInfo,
        v: VarInfo,
    },
    Vort {
        u: VarInfo,
        v: VarInfo,
    },
    Curl {
        u: VarInfo,
        v: VarInfo,
        w: VarInfo,
        component: Component,
    },
    Reduce {
        var: VarInfo,
        dim: String,
        /// `None`: the mean.
        kind: Option<Reduction>,
        range: Option<(Bound, Bound)>,
    },
}

/// What the checker needs from the data.
pub trait Env {
    /// A variable by name (or `/path`), in this file or in `file`.
    fn var(&mut self, file: Option<&str>, name: &str) -> Result<VarInfo, String>;
    /// Whether two dimensions have the same coordinates; `None` if unknown.
    fn same_coords(&mut self, a: &DimSrc, b: &DimSrc) -> Option<bool>;
    /// A variable in this file holding the expression `src`, whose result
    /// looks like `like`.
    fn materialize(&mut self, src: &str, like: &VarInfo) -> Result<VarInfo, String>;
    /// A variable computed by a derived-variable operator.
    fn helper(&mut self, h: &Helper) -> Result<VarInfo, String>;
    /// The dimensions x, y, z and t stand for.
    fn axis_map(&self) -> super::AxisMap {
        super::AxisMap::default()
    }
}

/// Find a variable by short name or path.
pub fn find_var<'m>(meta: &'m DatasetMeta, name: &str) -> Result<&'m Variable, String> {
    if name.starts_with('/') {
        return meta
            .variable(name)
            .ok_or_else(|| format!("no variable {name}"));
    }
    let all: Vec<&Variable> = meta.all_variables().filter(|v| v.name == name).collect();
    match all.as_slice() {
        [v] => Ok(v),
        [] => {
            let lower = name.to_lowercase();
            let near: Vec<&str> = meta
                .all_variables()
                .filter(|v| {
                    !v.name.starts_with("__firstlook")
                        && (v.name.to_lowercase() == lower
                            || (lower.len() > 2 && v.name.to_lowercase().starts_with(&lower)))
                })
                .map(|v| v.name.as_str())
                .take(3)
                .collect();
            if near.is_empty() {
                Err(format!("no variable named {name}"))
            } else {
                Err(format!(
                    "no variable named {name} (did you mean {}?)",
                    near.join(", ")
                ))
            }
        }
        many => match many.iter().find(|v| v.path == format!("/{name}")) {
            Some(v) => Ok(v),
            None => Err(format!(
                "{name} is in several groups ({}); write its path in backticks, like `{}`",
                many.iter()
                    .map(|v| v.path.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                many[0].path
            )),
        },
    }
}

// ---- the element-wise program ----

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum F {
    Neg,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Not,
    Abs,
    Sqrt,
    Exp,
    Log,
    Log10,
    Log2,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Tanh,
    Atan2,
    Hypot,
    Min,
    Max,
    Clip,
    Where,
    Floor,
    Ceil,
    Round,
    Sign,
    IsNan,
    FillNan,
    Scale(f64),
}

/// Element-wise program over the leaves.
#[derive(Debug, Clone, PartialEq)]
pub enum Ir {
    Num(f64),
    Leaf(usize),
    Call(F, Vec<Ir>),
}

fn bool_f(b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

/// One element of `f` applied to `a`.
pub fn apply(f: F, a: &[f64]) -> f64 {
    let nan = a.iter().any(|x| x.is_nan());
    let x = a[0];
    match f {
        F::Neg => -x,
        F::Add => x + a[1],
        F::Sub => x - a[1],
        F::Mul => x * a[1],
        F::Div => x / a[1],
        F::Mod => x - a[1] * (x / a[1]).floor(),
        F::Pow => x.powf(a[1]),
        F::Eq | F::Ne | F::Lt | F::Le | F::Gt | F::Ge | F::And | F::Or | F::Not if nan => f64::NAN,
        F::Eq => bool_f(x == a[1]),
        F::Ne => bool_f(x != a[1]),
        F::Lt => bool_f(x < a[1]),
        F::Le => bool_f(x <= a[1]),
        F::Gt => bool_f(x > a[1]),
        F::Ge => bool_f(x >= a[1]),
        F::And => bool_f(x != 0.0 && a[1] != 0.0),
        F::Or => bool_f(x != 0.0 || a[1] != 0.0),
        F::Not => bool_f(x == 0.0),
        F::Abs => x.abs(),
        F::Sqrt => x.sqrt(),
        F::Exp => x.exp(),
        F::Log => x.ln(),
        F::Log10 => x.log10(),
        F::Log2 => x.log2(),
        F::Sin => x.sin(),
        F::Cos => x.cos(),
        F::Tan => x.tan(),
        F::Asin => x.asin(),
        F::Acos => x.acos(),
        F::Atan => x.atan(),
        F::Sinh => x.sinh(),
        F::Cosh => x.cosh(),
        F::Tanh => x.tanh(),
        F::Atan2 => x.atan2(a[1]),
        F::Hypot => x.hypot(a[1]),
        F::Min | F::Max | F::Clip if nan => f64::NAN,
        F::Min => x.min(a[1]),
        F::Max => x.max(a[1]),
        F::Clip => x.max(a[1]).min(a[2]),
        F::Where if x.is_nan() => f64::NAN,
        F::Where => {
            if x != 0.0 {
                a[1]
            } else {
                a[2]
            }
        }
        F::Floor => x.floor(),
        F::Ceil => x.ceil(),
        F::Round => x.round(),
        F::Sign => {
            if x == 0.0 {
                0.0
            } else {
                x.signum()
            }
        }
        F::IsNan => bool_f(x.is_nan()),
        F::FillNan => {
            if x.is_nan() {
                a[1]
            } else {
                x
            }
        }
        F::Scale(s) => x * s,
    }
}

enum Val {
    Scalar(f64),
    Arr(Vec<f64>),
}

/// Evaluate `ir` over `n` elements; `leaves[i]` has all `n` values of leaf
/// `i`. Leaves used once are consumed, not copied.
pub fn eval(ir: &Ir, mut leaves: Vec<Vec<f64>>, n: usize) -> Vec<f64> {
    let mut uses = vec![0usize; leaves.len()];
    count_uses(ir, &mut uses);
    match eval_val(ir, &mut leaves, &mut uses) {
        Val::Scalar(x) => vec![x; n],
        Val::Arr(v) => v,
    }
}

fn count_uses(ir: &Ir, uses: &mut [usize]) {
    match ir {
        Ir::Num(_) => {}
        Ir::Leaf(i) => uses[*i] += 1,
        Ir::Call(_, args) => args.iter().for_each(|a| count_uses(a, uses)),
    }
}

/// Arithmetic `f` with one array operand and a scalar on the given side,
/// in place.
fn binary_scalar(f: F, mut a: Vec<f64>, s: f64, scalar_first: bool) -> Vec<f64> {
    match (f, scalar_first) {
        (F::Add, _) => a.iter_mut().for_each(|x| *x += s),
        (F::Mul, _) => a.iter_mut().for_each(|x| *x *= s),
        (F::Sub, false) => a.iter_mut().for_each(|x| *x -= s),
        (F::Sub, true) => a.iter_mut().for_each(|x| *x = s - *x),
        (F::Div, false) => a.iter_mut().for_each(|x| *x /= s),
        (F::Div, true) => a.iter_mut().for_each(|x| *x = s / *x),
        _ => unreachable!("arithmetic only"),
    }
    a
}

fn binary_arrays(f: F, mut a: Vec<f64>, b: &[f64]) -> Vec<f64> {
    let z = a.iter_mut().zip(b);
    match f {
        F::Add => z.for_each(|(x, y)| *x += y),
        F::Sub => z.for_each(|(x, y)| *x -= y),
        F::Mul => z.for_each(|(x, y)| *x *= y),
        F::Div => z.for_each(|(x, y)| *x /= y),
        _ => unreachable!("arithmetic only"),
    }
    a
}

fn eval_val(ir: &Ir, leaves: &mut [Vec<f64>], uses: &mut [usize]) -> Val {
    match ir {
        Ir::Num(x) => Val::Scalar(*x),
        Ir::Leaf(i) => {
            uses[*i] -= 1;
            Val::Arr(if uses[*i] == 0 {
                std::mem::take(&mut leaves[*i])
            } else {
                leaves[*i].clone()
            })
        }
        Ir::Call(f, args) => {
            let mut vals: Vec<Val> = args.iter().map(|a| eval_val(a, leaves, uses)).collect();
            // Whole-array forms of the common operations.
            if vals.len() == 1
                && let Val::Arr(a) = &mut vals[0]
            {
                let mut a = std::mem::take(a);
                let mut buf = [0.0];
                a.iter_mut().for_each(|x| {
                    buf[0] = *x;
                    *x = apply(*f, &buf);
                });
                return Val::Arr(a);
            }
            if vals.len() == 2 && matches!(f, F::Add | F::Sub | F::Mul | F::Div) {
                let (l, r) = vals.split_at_mut(1);
                match (&mut l[0], &mut r[0]) {
                    (Val::Arr(a), Val::Scalar(s)) => {
                        return Val::Arr(binary_scalar(*f, std::mem::take(a), *s, false));
                    }
                    (Val::Scalar(s), Val::Arr(a)) => {
                        return Val::Arr(binary_scalar(*f, std::mem::take(a), *s, true));
                    }
                    (Val::Arr(a), Val::Arr(b)) if a.len() == b.len() => {
                        return Val::Arr(binary_arrays(*f, std::mem::take(a), b));
                    }
                    _ => {}
                }
            }
            eval_generic(*f, &vals)
        }
    }
}

fn eval_generic(f: F, vals: &[Val]) -> Val {
    let n = vals.iter().find_map(|v| match v {
        Val::Arr(a) => Some(a.len()),
        Val::Scalar(_) => None,
    });
    let mut buf = vec![0.0; vals.len()];
    match n {
        None => {
            for (b, v) in buf.iter_mut().zip(vals) {
                if let Val::Scalar(x) = v {
                    *b = *x;
                }
            }
            Val::Scalar(apply(f, &buf))
        }
        Some(n) => {
            let mut out = Vec::with_capacity(n);
            for k in 0..n {
                for (b, v) in buf.iter_mut().zip(vals) {
                    *b = match v {
                        Val::Scalar(x) => *x,
                        Val::Arr(a) => a[k],
                    };
                }
                out.push(apply(f, &buf));
            }
            Val::Arr(out)
        }
    }
}

// ---- checking ----

/// A leaf of the program: a variable read for the result's region.
#[derive(Debug, Clone)]
pub struct LeafRef {
    pub file: Option<String>,
    pub path: String,
    pub dims: Vec<DimT>,
    pub drop: Vec<bool>,
}

/// A checked expression, ready to evaluate.
#[derive(Debug, Clone)]
pub struct Compiled {
    pub ir: Ir,
    pub leaves: Vec<LeafRef>,
    /// The result's dimensions, in order.
    pub dims: Vec<DimT>,
    /// The leaf whose grid the result is on.
    pub reference: usize,
    /// Worked-out units; `None` if unknown.
    pub units: Option<String>,
    /// Changes sign around zero (differences, derivatives, anomalies).
    pub signed: bool,
    /// Things worth telling (units added up differently, degrees converted).
    pub notes: Vec<String>,
    /// The name of the last line's definition.
    pub name: Option<String>,
    /// Every variable of this file it reads, through helpers too.
    pub inputs: Vec<String>,
}

#[derive(Debug, Clone)]
struct Ty {
    dims: Vec<DimT>,
    units: Option<Units>,
    signed: bool,
}

impl Ty {
    fn scalar() -> Ty {
        Ty {
            dims: vec![],
            units: Some(Units::one()),
            signed: false,
        }
    }
}

const FUNCS: &[&str] = &[
    "abs",
    "sqrt",
    "exp",
    "log",
    "log10",
    "log2",
    "sin",
    "cos",
    "tan",
    "asin",
    "acos",
    "atan",
    "sinh",
    "cosh",
    "tanh",
    "atan2",
    "hypot",
    "floor",
    "ceil",
    "round",
    "sign",
    "isnan",
    "fillnan",
    "minimum",
    "maximum",
    "min",
    "max",
    "clip",
    "where",
    "rad",
    "deg",
    "ddx",
    "ddy",
    "ddz",
    "ddt",
    "d",
    "deriv",
    "gradmag",
    "laplacian",
    "div",
    "vort",
    "curl",
    "mean",
    "sum",
    "std",
    "var",
    "median",
    "integrate",
    "anom",
];

/// Every function name, for completion.
pub fn function_names() -> &'static [&'static str] {
    FUNCS
}

struct Ck<'a, E: Env> {
    env: &'a mut E,
    align: &'a [AlignDim],
    leaves: Vec<LeafRef>,
    infos: Vec<VarInfo>,
    /// Leaves by the span of the name that read them (for printing).
    names: HashMap<Span, (Option<String>, String)>,
    mismatches: Vec<Mismatch>,
    notes: Vec<String>,
    inputs: Vec<String>,
}

fn geo(k: AxisKind) -> bool {
    !matches!(k, AxisKind::Other)
}

fn same_kind(a: AxisKind, b: AxisKind) -> bool {
    std::mem::discriminant(&a) == std::mem::discriminant(&b)
}

impl<E: Env> Ck<'_, E> {
    fn aligned(&self, a: &str, b: &str) -> bool {
        self.align.iter().any(|x| x.dim == a || x.dim == b)
    }

    fn mismatch(&mut self, dim: &str, detail: String, same_len: bool) {
        if !self.mismatches.iter().any(|m| m.dim == dim) {
            self.mismatches.push(Mismatch {
                dim: dim.to_string(),
                detail,
                same_len,
            });
        }
    }

    fn who(&self, d: &DimT) -> String {
        let n = d.src.var.rsplit('/').next().unwrap_or(&d.src.var);
        let n = if n.starts_with("__firstlook") {
            "a sub-expression"
        } else {
            n
        };
        match &d.src.file {
            Some(f) => format!("{n} ({})", f.rsplit(['/', '\\']).next().unwrap_or(f)),
            None => n.to_string(),
        }
    }

    /// Dimensions of a combination of `a` and `b`, matched by name.
    fn merge(&mut self, a: &[DimT], b: &[DimT]) -> Vec<DimT> {
        let mut out = a.to_vec();
        for db in b {
            if let Some(da) = a.iter().find(|d| d.name == db.name) {
                if da.len != db.len {
                    if !self.aligned(&da.name, &db.name) {
                        let detail = format!(
                            "{} has {} points along it, {} has {}",
                            self.who(da),
                            da.len,
                            self.who(db),
                            db.len
                        );
                        self.mismatch(&da.name.clone(), detail, false);
                    }
                } else if da.src.file != db.src.file
                    && !self.aligned(&da.name, &db.name)
                    && self.env.same_coords(&da.src, &db.src) == Some(false)
                {
                    let detail = format!(
                        "the coordinates of {} and {} differ",
                        self.who(da),
                        self.who(db)
                    );
                    self.mismatch(&da.name.clone(), detail, true);
                }
                continue;
            }
            if geo(db.kind)
                && let Some(da) = a
                    .iter()
                    .find(|d| same_kind(d.kind, db.kind) && !b.iter().any(|x| x.name == d.name))
            {
                let same = da.len == db.len && self.env.same_coords(&da.src, &db.src) == Some(true);
                if !same && !self.aligned(&da.name, &db.name) {
                    let detail = if da.len == db.len {
                        format!(
                            "{} calls it {}, {} calls it {}",
                            self.who(da),
                            da.name,
                            self.who(db),
                            db.name
                        )
                    } else {
                        format!(
                            "{} has {} points along {}, {} has {} along {}",
                            self.who(da),
                            da.len,
                            da.name,
                            self.who(db),
                            db.len,
                            db.name
                        )
                    };
                    self.mismatch(&da.name.clone(), detail, da.len == db.len);
                }
                continue;
            }
            out.push(db.clone());
        }
        out
    }

    fn leaf(&mut self, info: VarInfo, span: Span) -> Result<(Ir, Ty), ExprError> {
        if !info.numeric {
            return Err(ExprError::at(
                format!("{} is not numeric", info.short()),
                span,
            ));
        }
        if info.file.is_none() && !self.inputs.contains(&info.path) {
            self.inputs.push(info.path.clone());
        }
        self.names
            .insert(span, (info.file.clone(), info.path.clone()));
        let i = match self
            .leaves
            .iter()
            .position(|l| l.file == info.file && l.path == info.path)
        {
            Some(i) => i,
            None => {
                self.leaves.push(LeafRef {
                    file: info.file.clone(),
                    path: info.path.clone(),
                    dims: info.dims.clone(),
                    drop: info.drop.clone(),
                });
                self.infos.push(info.clone());
                self.leaves.len() - 1
            }
        };
        let dims = info
            .dims
            .iter()
            .zip(&info.drop)
            .filter(|(_, d)| !**d)
            .map(|(d, _)| d.clone())
            .collect();
        let units = match info.units.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(u) => Units::parse(u),
        };
        Ok((
            Ir::Leaf(i),
            Ty {
                dims,
                units,
                signed: false,
            },
        ))
    }

    fn var(&mut self, file: Option<&str>, name: &str, span: Span) -> Result<(Ir, Ty), ExprError> {
        let info = self
            .env
            .var(file, name)
            .map_err(|e| ExprError::at(e, span))?;
        self.leaf(info, span)
    }

    fn value(&mut self, ex: &Ex) -> Result<(Ir, Ty), ExprError> {
        let span = ex.span;
        match &ex.k {
            K::Num(v) => Ok((Ir::Num(*v), Ty::scalar())),
            K::Str(s) => Err(ExprError::at(
                format!("\"{s}\" is text; variables of another file are written \"file\":name"),
                span,
            )),
            K::Name(n) => match self.env.var(None, n) {
                Ok(info) => self.leaf(info, span),
                Err(e) => match n.as_str() {
                    "pi" => Ok((Ir::Num(std::f64::consts::PI), Ty::scalar())),
                    "nan" | "NaN" => Ok((Ir::Num(f64::NAN), Ty::scalar())),
                    "inf" => Ok((Ir::Num(f64::INFINITY), Ty::scalar())),
                    _ if FUNCS.contains(&n.as_str()) => {
                        Err(ExprError::at(format!("{n} is a function: {n}(…)"), span))
                    }
                    _ => Err(ExprError::at(e, span)),
                },
            },
            K::Quoted(n) => self.var(None, n, span),
            K::File(f, n) => self.var(Some(f), n, span),
            K::Local(_, def) => self.value(def),
            K::Neg(a) => {
                let (ia, mut ta) = self.value(a)?;
                ta.signed = true;
                Ok((fold(F::Neg, vec![ia]), ta))
            }
            K::Not(a) => {
                let (ia, ta) = self.value(a)?;
                Ok((
                    fold(F::Not, vec![ia]),
                    Ty {
                        dims: ta.dims,
                        units: Some(Units::one()),
                        signed: false,
                    },
                ))
            }
            K::Bin(op, a, b) => self.binary(*op, a, b, span),
            K::Call(name, args) => self.call(name, args, span),
        }
    }

    fn binary(&mut self, op: BinOp, a: &Ex, b: &Ex, span: Span) -> Result<(Ir, Ty), ExprError> {
        let (ia, ta) = self.value(a)?;
        let (ib, tb) = self.value(b)?;
        let dims = self.merge(&ta.dims, &tb.dims);
        let one = Some(Units::one());
        let (f, units, signed) = match op {
            BinOp::Add | BinOp::Sub => {
                let units = match (&ta.units, &tb.units) {
                    (Some(x), Some(y)) if x.is_one() => Some(y.clone()),
                    (Some(x), Some(y)) if y.is_one() => Some(x.clone()),
                    (Some(x), Some(y)) if x != y => {
                        self.notes.push(format!(
                            "{} combines {x} and {y}; the result is labelled {x}",
                            if op == BinOp::Add { "+" } else { "−" }
                        ));
                        Some(x.clone())
                    }
                    (Some(x), _) => Some(x.clone()),
                    _ => None,
                };
                if op == BinOp::Add {
                    (F::Add, units, ta.signed || tb.signed)
                } else {
                    (F::Sub, units, true)
                }
            }
            BinOp::Mul | BinOp::Div => {
                let units = match (&ta.units, &tb.units) {
                    (Some(x), Some(y)) => Some(x.clone().combine(&if op == BinOp::Mul {
                        y.clone()
                    } else {
                        y.clone().inverse()
                    })),
                    _ => None,
                };
                let f = if op == BinOp::Mul { F::Mul } else { F::Div };
                (f, units, ta.signed || tb.signed)
            }
            BinOp::Mod => (F::Mod, ta.units.clone(), false),
            BinOp::Pow => {
                let units = match (&ta.units, &ib) {
                    (Some(u), _) if u.is_one() => one.clone(),
                    (Some(u), Ir::Num(p)) => pow_units(u, *p),
                    _ => None,
                };
                if units.is_none() && ta.units.is_some() {
                    self.notes.push(
                        "the units of a power with a non-constant or odd fractional exponent are unknown"
                            .into(),
                    );
                }
                (F::Pow, units, ta.signed)
            }
            BinOp::Eq => (F::Eq, one, false),
            BinOp::Ne => (F::Ne, one, false),
            BinOp::Lt => (F::Lt, one, false),
            BinOp::Le => (F::Le, one, false),
            BinOp::Gt => (F::Gt, one, false),
            BinOp::Ge => (F::Ge, one, false),
            BinOp::And => (F::And, one, false),
            BinOp::Or => (F::Or, one, false),
        };
        let _ = span;
        Ok((
            fold(f, vec![ia, ib]),
            Ty {
                dims,
                units,
                signed,
            },
        ))
    }

    /// The name given as a dimension argument, as a dimension of `ty`.
    fn dim_arg(&self, ex: &Ex, ty: &Ty, what: &str) -> Result<String, ExprError> {
        let name = match &ex.k {
            K::Name(n) | K::Quoted(n) | K::Str(n) | K::Local(n, _) => n.clone(),
            _ => {
                return Err(ExprError::at(
                    format!("{what}: expected a dimension name"),
                    ex.span,
                ));
            }
        };
        // x, y, z and t: the dimensions chosen for them (a choice wins over a
        // dimension of that name), else a dimension of that name, else guessed.
        let map = self.env.axis_map();
        let role = super::Role::ALL
            .iter()
            .position(|r| r.letter().eq_ignore_ascii_case(&name));
        let chosen =
            role.is_some_and(|r| !matches!(map.get(super::Role::ALL[r]), super::Pick::Auto));
        if !chosen && let Some(d) = ty.dims.iter().find(|d| d.name == name) {
            return Ok(d.name.clone());
        }
        let found = role.and_then(|r| {
            let dims: Vec<(&str, AxisKind, usize)> = ty
                .dims
                .iter()
                .map(|d| (d.name.as_str(), d.kind, d.len))
                .collect();
            map.resolve(&dims)[r].map(|i| &ty.dims[i])
        });
        found.map(|d| d.name.clone()).ok_or_else(|| {
            ExprError::at(
                format!(
                    "no dimension {name} here (the dimensions are {})",
                    if ty.dims.is_empty() {
                        "none".to_string()
                    } else {
                        ty.dims
                            .iter()
                            .map(|d| d.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                ),
                ex.span,
            )
        })
    }

    /// A variable holding the value of `ex`: itself if it is one, else a
    /// helper defined from its text.
    fn as_var(&mut self, ex: &Ex) -> Result<(VarInfo, Ty), ExprError> {
        // Leaves read only by the helper are not the result's.
        let saved = self.leaves.len();
        let (ir, ty) = self.value(ex)?;
        if let Ir::Leaf(i) = ir
            && self.leaves[i].file.is_none()
            && !self.leaves[i].drop.iter().any(|d| *d)
        {
            let info = self.infos[i].clone();
            self.leaves.truncate(saved);
            self.infos.truncate(saved);
            return Ok((info, ty));
        }
        self.leaves.truncate(saved);
        self.infos.truncate(saved);
        if ty.dims.is_empty() {
            return Err(ExprError::at(
                "this needs a field, not a single number",
                ex.span,
            ));
        }
        let src = print(ex, &self.names);
        let like = VarInfo {
            file: None,
            path: String::new(),
            dims: ty.dims.clone(),
            drop: vec![false; ty.dims.len()],
            units: ty.units.as_ref().map(|u| u.to_string()),
            numeric: true,
        };
        let info = self
            .env
            .materialize(&src, &like)
            .map_err(|e| ExprError::at(e, ex.span))?;
        Ok((info, ty))
    }

    fn helper(&mut self, h: Helper, span: Span, signed: bool) -> Result<(Ir, Ty), ExprError> {
        let info = self.env.helper(&h).map_err(|e| ExprError::at(e, span))?;
        let (ir, mut ty) = self.leaf(info, span)?;
        ty.signed = signed;
        // Helpers are internal: keep the call's text, not a path, if this
        // span is printed for an enclosing helper.
        self.names.remove(&span);
        Ok((ir, ty))
    }

    fn call(
        &mut self,
        name: &str,
        args: &[(Option<String>, Ex)],
        span: Span,
    ) -> Result<(Ir, Ty), ExprError> {
        let pos: Vec<&Ex> = args
            .iter()
            .filter(|a| a.0.is_none())
            .map(|a| &a.1)
            .collect();
        let kw = |k: &str| {
            args.iter()
                .find(|a| a.0.as_deref() == Some(k))
                .map(|a| &a.1)
        };
        for (k, e) in args {
            if let Some(k) = k
                && !matches!(k.as_str(), "dim" | "from" | "to" | "n")
            {
                return Err(ExprError::at(
                    format!("{name} takes no argument {k}"),
                    e.span,
                ));
            }
        }
        let arity = |n: usize| -> Result<(), ExprError> {
            if pos.len() == n && args.len() == n {
                Ok(())
            } else {
                Err(ExprError::at(
                    format!("{name} takes {n} argument{}", if n == 1 { "" } else { "s" }),
                    span,
                ))
            }
        };
        let elementwise = |f: F| -> Option<F> { Some(f) };
        let f1 = match name {
            "abs" => elementwise(F::Abs),
            "sqrt" => elementwise(F::Sqrt),
            "exp" => elementwise(F::Exp),
            "log" => elementwise(F::Log),
            "log10" => elementwise(F::Log10),
            "log2" => elementwise(F::Log2),
            "sin" => elementwise(F::Sin),
            "cos" => elementwise(F::Cos),
            "tan" => elementwise(F::Tan),
            "asin" => elementwise(F::Asin),
            "acos" => elementwise(F::Acos),
            "atan" => elementwise(F::Atan),
            "sinh" => elementwise(F::Sinh),
            "cosh" => elementwise(F::Cosh),
            "tanh" => elementwise(F::Tanh),
            "floor" => elementwise(F::Floor),
            "ceil" => elementwise(F::Ceil),
            "round" => elementwise(F::Round),
            "sign" => elementwise(F::Sign),
            "isnan" => elementwise(F::IsNan),
            "rad" => elementwise(F::Scale(std::f64::consts::PI / 180.0)),
            "deg" => elementwise(F::Scale(180.0 / std::f64::consts::PI)),
            _ => None,
        };
        if let Some(f) = f1 {
            arity(1)?;
            let (mut ia, ta) = self.value(pos[0])?;
            let trig = matches!(f, F::Sin | F::Cos | F::Tan);
            if trig && ta.units.as_ref().is_some_and(Units::is_degrees) {
                ia = fold(F::Scale(std::f64::consts::PI / 180.0), vec![ia]);
                self.notes.push(format!(
                    "{name} takes its argument in degrees, as its units say"
                ));
            }
            let units = match f {
                F::Abs | F::Floor | F::Ceil | F::Round => ta.units.clone(),
                F::Sqrt => ta.units.as_ref().and_then(|u| u.root(2)),
                F::Scale(s) if s > 1.0 => Some(Units::symbol("degree", 1)),
                _ => Some(Units::one()),
            };
            let signed = matches!(
                f,
                F::Sin
                    | F::Tan
                    | F::Asin
                    | F::Atan
                    | F::Sinh
                    | F::Tanh
                    | F::Sign
                    | F::Log
                    | F::Log10
                    | F::Log2
            ) || (ta.signed
                && matches!(f, F::Floor | F::Ceil | F::Round | F::Scale(_)));
            return Ok((
                fold(f, vec![ia]),
                Ty {
                    dims: ta.dims,
                    units,
                    signed,
                },
            ));
        }
        let dim_given = |this: &Self, ty: &Ty| -> Option<Result<String, ExprError>> {
            if let Some(e) = kw("dim") {
                return Some(this.dim_arg(e, ty, name));
            }
            pos.get(1).map(|e| this.dim_arg(e, ty, name))
        };
        match name {
            "atan2" | "hypot" | "minimum" | "maximum" | "fillnan" | "min" | "max" => {
                if matches!(name, "min" | "max") {
                    // A reduction when the second argument names a dimension.
                    let reduce = kw("dim").is_some()
                        || pos.get(1).is_some_and(|e| {
                            matches!(&e.k, K::Name(_) | K::Quoted(_) | K::Str(_) | K::Local(..))
                                && {
                                    let (_, ty) = match self.value_quiet(pos[0]) {
                                        Some(t) => t,
                                        None => return false,
                                    };
                                    self.dim_arg(e, &ty, name).is_ok()
                                        && !matches!(&e.k, K::Local(..))
                                }
                        });
                    if reduce {
                        let kind = if name == "min" {
                            Reduction::Min
                        } else {
                            Reduction::Max
                        };
                        return self.reduce(name, Some(kind), &pos, &kw, span, false);
                    }
                }
                arity(2)?;
                let (ia, ta) = self.value(pos[0])?;
                let (ib, tb) = self.value(pos[1])?;
                let dims = self.merge(&ta.dims, &tb.dims);
                let (f, units) = match name {
                    "atan2" => (F::Atan2, Some(Units::one())),
                    "hypot" => (F::Hypot, ta.units.clone()),
                    "minimum" | "min" => (F::Min, ta.units.clone()),
                    "maximum" | "max" => (F::Max, ta.units.clone()),
                    _ => (F::FillNan, ta.units.clone()),
                };
                Ok((
                    fold(f, vec![ia, ib]),
                    Ty {
                        dims,
                        units,
                        signed: ta.signed || name == "atan2",
                    },
                ))
            }
            "clip" | "where" => {
                arity(3)?;
                let (ia, ta) = self.value(pos[0])?;
                let (ib, tb) = self.value(pos[1])?;
                let (ic, tc) = self.value(pos[2])?;
                let d = self.merge(&ta.dims, &tb.dims);
                let dims = self.merge(&d, &tc.dims);
                let (f, units, signed) = if name == "clip" {
                    (F::Clip, ta.units.clone(), ta.signed)
                } else {
                    // The units of the branch that is not a bare number.
                    let u = if matches!(ib, Ir::Num(_)) {
                        tc.units.clone()
                    } else {
                        tb.units.clone()
                    };
                    (F::Where, u, tb.signed || tc.signed)
                };
                Ok((
                    fold(f, vec![ia, ib, ic]),
                    Ty {
                        dims,
                        units,
                        signed,
                    },
                ))
            }
            "ddx" | "ddy" | "gradmag" | "laplacian" => {
                arity(1)?;
                let (var, _) = self.as_var(pos[0])?;
                match name {
                    "ddx" | "ddy" => self.helper(
                        Helper::Grad {
                            var,
                            y: name == "ddy",
                        },
                        span,
                        true,
                    ),
                    "gradmag" => self.helper(Helper::GradMag { var }, span, false),
                    _ => {
                        let u = self.env.helper(&Helper::Grad {
                            var: var.clone(),
                            y: false,
                        });
                        let v = self.env.helper(&Helper::Grad { var, y: true });
                        // Without an x or a y dimension: the other term alone.
                        let (u, v) = match (u, v) {
                            (Ok(u), Ok(v)) => (u, v),
                            (Ok(u), Err(_)) => (u.clone(), u),
                            (Err(_), Ok(v)) => (v.clone(), v),
                            (Err(e), Err(_)) => return Err(ExprError::at(e, span)),
                        };
                        self.helper(Helper::Div { u, v }, span, true)
                    }
                }
            }
            "ddz" | "ddt" | "d" | "deriv" => {
                let (var, ty) = if pos.is_empty() {
                    return Err(ExprError::at(format!("{name}(f…): f is missing"), span));
                } else {
                    self.as_var(pos[0])?
                };
                let (dim, order) = if matches!(name, "ddz" | "ddt") {
                    if pos.len() != 1 {
                        return Err(ExprError::at(format!("{name} takes 1 argument"), span));
                    }
                    let want = if name == "ddz" { "z" } else { "t" };
                    let e = Ex {
                        k: K::Name(want.into()),
                        span,
                    };
                    let dim = self.dim_arg(&e, &ty, name).map_err(|_| {
                        ExprError::at(
                            format!(
                                "no {} dimension here",
                                if name == "ddz" { "vertical" } else { "time" }
                            ),
                            span,
                        )
                    })?;
                    (dim, 1u8)
                } else {
                    let dim = match dim_given(self, &ty) {
                        Some(d) => d?,
                        None => {
                            return Err(ExprError::at(
                                format!("{name}(f, dim[, n]): the dimension is missing"),
                                span,
                            ));
                        }
                    };
                    let n_ex = kw("n").or(pos.get(2).copied());
                    let order = match n_ex {
                        None => 1,
                        Some(e) => match self.value(e)?.0 {
                            Ir::Num(n) if n.fract() == 0.0 && (1.0..=8.0).contains(&n) => n as u8,
                            _ => {
                                return Err(ExprError::at(
                                    "the order must be a whole number from 1 to 8",
                                    e.span,
                                ));
                            }
                        },
                    };
                    (dim, order)
                };
                if let Some(d) = ty.dims.iter().find(|d| d.name == dim)
                    && d.len < 2
                {
                    return Err(ExprError::at(
                        format!("{dim} has one point: there is no derivative along it"),
                        span,
                    ));
                }
                self.helper(Helper::Deriv { var, dim, order }, span, true)
            }
            "div" | "vort" => {
                arity(2)?;
                let (u, tu) = self.as_var(pos[0])?;
                let (v, tv) = self.as_var(pos[1])?;
                self.merge(&tu.dims, &tv.dims);
                let h = if name == "div" {
                    Helper::Div { u, v }
                } else {
                    Helper::Vort { u, v }
                };
                self.helper(h, span, true)
            }
            "curl" => {
                arity(4)?;
                let (u, tu) = self.as_var(pos[0])?;
                let (v, tv) = self.as_var(pos[1])?;
                let (w, tw) = self.as_var(pos[2])?;
                let d = self.merge(&tu.dims, &tv.dims);
                self.merge(&d, &tw.dims);
                let component = match &pos[3].k {
                    K::Name(c) | K::Str(c) if c == "x" => Component::X,
                    K::Name(c) | K::Str(c) if c == "y" => Component::Y,
                    K::Name(c) | K::Str(c) if c == "z" => Component::Z,
                    _ => {
                        return Err(ExprError::at("the component is x, y or z", pos[3].span));
                    }
                };
                self.helper(Helper::Curl { u, v, w, component }, span, true)
            }
            "mean" | "sum" | "std" | "var" | "median" | "integrate" | "anom" => {
                let kind = match name {
                    "mean" | "anom" => None,
                    "sum" => Some(Reduction::Sum),
                    "std" => Some(Reduction::Std),
                    "var" => Some(Reduction::Var),
                    "median" => Some(Reduction::Median),
                    _ => Some(Reduction::Integral),
                };
                self.reduce(name, kind, &pos, &kw, span, name == "anom")
            }
            _ => Err(ExprError::at(format!("no function {name}"), span)),
        }
    }

    /// Type of `ex` without recording anything (to decide what a call
    /// means).
    fn value_quiet(&mut self, ex: &Ex) -> Option<(Ir, Ty)> {
        let saved = (
            self.leaves.len(),
            self.infos.len(),
            self.mismatches.len(),
            self.notes.len(),
            self.inputs.len(),
        );
        let names = self.names.clone();
        let r = self.value(ex).ok();
        self.leaves.truncate(saved.0);
        self.infos.truncate(saved.1);
        self.mismatches.truncate(saved.2);
        self.notes.truncate(saved.3);
        self.inputs.truncate(saved.4);
        self.names = names;
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn reduce<'e>(
        &mut self,
        name: &str,
        kind: Option<Reduction>,
        pos: &[&'e Ex],
        kw: &dyn Fn(&str) -> Option<&'e Ex>,
        span: Span,
        anom: bool,
    ) -> Result<(Ir, Ty), ExprError> {
        let Some(f) = pos.first() else {
            return Err(ExprError::at(
                format!("{name}(f, dim[, from, to]): f is missing"),
                span,
            ));
        };
        let (var, ty) = self.as_var(f)?;
        let dim_ex = kw("dim").or(pos.get(1).copied()).ok_or_else(|| {
            ExprError::at(
                format!("{name}(f, dim[, from, to]): the dimension is missing"),
                span,
            )
        })?;
        let dim = self.dim_arg(dim_ex, &ty, name)?;
        let kind_of = ty.dims.iter().find(|d| d.name == dim).map(|d| d.kind);
        let bound = |this: &mut Self, e: Option<&Ex>| -> Result<Option<Bound>, ExprError> {
            let Some(e) = e else { return Ok(None) };
            if let K::Str(s) = &e.k {
                if kind_of != Some(AxisKind::Time) {
                    return Err(ExprError::at(
                        format!("dates are for time; give {dim} values as numbers"),
                        e.span,
                    ));
                }
                return Ok(Some(Bound::Date(s.clone())));
            }
            match this.value(e)?.0 {
                Ir::Num(v) => Ok(Some(Bound::Value(v))),
                _ => Err(ExprError::at(
                    "a range end is a number (a coordinate value) or a date in quotes",
                    e.span,
                )),
            }
        };
        let from = bound(self, kw("from").or(pos.get(2).copied()))?;
        let to = bound(self, kw("to").or(pos.get(3).copied()))?;
        if pos.len() > 4 {
            return Err(ExprError::at(
                format!("{name} takes at most 4 arguments (f, dim, from, to)"),
                span,
            ));
        }
        let range = match (from, to) {
            (None, None) => None,
            (Some(a), Some(b)) => Some((a, b)),
            _ => {
                return Err(ExprError::at(
                    "give both ends of the range (from and to)",
                    span,
                ));
            }
        };
        let units_in = ty.units.clone();
        let (ir, mut t) = self.helper(
            Helper::Reduce {
                var,
                dim,
                kind,
                range,
            },
            span,
            ty.signed && kind.is_none(),
        )?;
        if !anom {
            return Ok((ir, t));
        }
        let (fi, ft) = self.value(f)?;
        let dims = self.merge(&ft.dims, &t.dims);
        t.units = units_in;
        Ok((
            fold(F::Sub, vec![fi, ir]),
            Ty {
                dims,
                units: t.units,
                signed: true,
            },
        ))
    }
}

/// `f(args)`, computed now if every argument is a number.
fn fold(f: F, args: Vec<Ir>) -> Ir {
    if args.iter().all(|a| matches!(a, Ir::Num(_))) {
        let v: Vec<f64> = args
            .iter()
            .map(|a| match a {
                Ir::Num(x) => *x,
                _ => unreachable!(),
            })
            .collect();
        return Ir::Num(apply(f, &v));
    }
    Ir::Call(f, args)
}

fn pow_units(u: &Units, p: f64) -> Option<Units> {
    for n in 1..=4 {
        let k = p * n as f64;
        if (k - k.round()).abs() < 1e-9 {
            return u.root(n).map(|r| r.pow(k.round() as i32));
        }
    }
    None
}

/// Check `src` and work out what it needs: leaves, helpers (defined through
/// `env`), the result's dimensions and units.
pub fn compile<E: Env>(src: &str, env: &mut E, align: &[AlignDim]) -> Result<Compiled, ExprError> {
    let prog = parse(src)?;
    let mut ck = Ck {
        env,
        align,
        leaves: vec![],
        infos: vec![],
        names: HashMap::new(),
        mismatches: vec![],
        notes: vec![],
        inputs: vec![],
    };
    let (ir, ty) = ck.value(&prog.result)?;
    if !ck.mismatches.is_empty() {
        return Err(ExprError {
            msg: "the inputs are on different grids".into(),
            span: None,
            mismatches: ck.mismatches,
        });
    }
    if ck.leaves.is_empty() {
        return Err(ExprError::new(
            "the expression uses no variable, so it has no grid",
        ));
    }
    // The result lives on the grid of the variable of this file with the
    // most dimensions (the first such).
    let rank = |l: &LeafRef| l.drop.iter().filter(|d| !**d).count();
    let reference = (0..ck.leaves.len())
        .filter(|&i| ck.leaves[i].file.is_none())
        .max_by_key(|&i| (rank(&ck.leaves[i]), std::cmp::Reverse(i)))
        .ok_or_else(|| {
            ExprError::new("the expression needs a variable of this file, whose grid it is on")
        })?;
    let r = &ck.leaves[reference];
    let mut dims: Vec<DimT> = Vec::new();
    let mut used = vec![false; ty.dims.len()];
    for (d, _) in r.dims.iter().zip(&r.drop).filter(|(_, dr)| !**dr) {
        let m = ty.dims.iter().position(|m| m.name == d.name).or_else(|| {
            ty.dims.iter().position(|m| {
                geo(m.kind) && same_kind(m.kind, d.kind) && ck.aligned(&m.name, &d.name)
            })
        });
        if let Some(m) = m {
            used[m] = true;
        }
        dims.push(d.clone());
    }
    for (m, u) in ty.dims.iter().zip(&used) {
        if !*u && !dims.iter().any(|d| d.name == m.name) {
            dims.push(m.clone());
        }
    }
    Ok(Compiled {
        ir,
        leaves: ck.leaves,
        dims,
        reference,
        units: ty.units.map(|u| u.to_string()),
        signed: ty.signed,
        notes: ck.notes,
        name: prog.name,
        inputs: ck.inputs,
    })
}

// ---- checking against metadata only ----

/// An [`Env`] over metadata, for checking an expression as it is typed:
/// helpers are not defined, and units of time derivatives are left
/// unknown.
pub struct MetaEnv<'a> {
    pub meta: &'a DatasetMeta,
    /// Metadata of another open file, by path.
    pub other: &'a dyn Fn(&str) -> Option<Arc<DatasetMeta>>,
    /// The dimensions x, y, z and t stand for.
    pub axes: super::AxisMap,
    fake: usize,
}

impl<'a> MetaEnv<'a> {
    pub fn new(
        meta: &'a DatasetMeta,
        other: &'a dyn Fn(&str) -> Option<Arc<DatasetMeta>>,
    ) -> MetaEnv<'a> {
        MetaEnv {
            meta,
            other,
            axes: Default::default(),
            fake: 0,
        }
    }

    fn fake(&mut self, mut like: VarInfo) -> VarInfo {
        self.fake += 1;
        like.path = format!("/__firstlook_check_{}", self.fake);
        like.file = None;
        for (i, d) in like.dims.iter_mut().enumerate() {
            d.src = DimSrc {
                file: None,
                var: like.path.clone(),
                index: i,
            };
        }
        like
    }
}

impl Env for MetaEnv<'_> {
    fn axis_map(&self) -> super::AxisMap {
        self.axes.clone()
    }

    fn var(&mut self, file: Option<&str>, name: &str) -> Result<VarInfo, String> {
        match file {
            None => Ok(VarInfo::of(self.meta, find_var(self.meta, name)?, None)),
            Some(f) => {
                let m = (self.other)(f).ok_or_else(|| {
                    format!("{f} is not open, so this is checked when the variable is created")
                })?;
                let v = find_var(&m, name)?;
                Ok(VarInfo::of(&m, v, Some(f)))
            }
        }
    }

    fn same_coords(&mut self, a: &DimSrc, b: &DimSrc) -> Option<bool> {
        (a == b).then_some(true)
    }

    fn materialize(&mut self, _src: &str, like: &VarInfo) -> Result<VarInfo, String> {
        Ok(self.fake(like.clone()))
    }

    fn helper(&mut self, h: &Helper) -> Result<VarInfo, String> {
        let per_m = Units::symbol("m", -1);
        let times = |u: &Option<String>, per: Option<&Units>| -> Option<String> {
            let base = u.as_deref().and_then(Units::parse)?;
            Some(base.combine(per?).to_string())
        };
        let mut out = match h {
            Helper::Deriv { var, dim, order } => {
                let mut v = var.clone();
                let d = var.dims.iter().find(|d| d.name == *dim);
                let geo_h = d.is_some_and(|d| {
                    matches!(
                        d.kind,
                        AxisKind::Longitude
                            | AxisKind::Latitude
                            | AxisKind::ProjX
                            | AxisKind::ProjY
                    )
                });
                v.units = if geo_h {
                    times(&var.units, Some(&per_m.clone().pow(*order as i32)))
                } else {
                    None
                };
                v
            }
            Helper::Grad { var, .. } | Helper::GradMag { var } => {
                let mut v = var.clone();
                v.units = times(&var.units, Some(&per_m));
                v
            }
            Helper::Div { u, .. } | Helper::Vort { u, .. } => {
                let mut v = u.clone();
                v.units = times(&u.units, Some(&per_m));
                v
            }
            Helper::Curl { u, component, .. } => {
                let mut v = u.clone();
                v.units = if *component == Component::Z {
                    times(&u.units, Some(&per_m))
                } else {
                    None
                };
                v
            }
            Helper::Reduce { var, dim, kind, .. } => {
                let mut v = var.clone();
                if let Some(i) = v.dims.iter().position(|d| d.name == *dim) {
                    v.drop[i] = true;
                }
                v.units = match kind {
                    Some(Reduction::Integral) => None,
                    Some(Reduction::Var) => v
                        .units
                        .as_deref()
                        .and_then(Units::parse)
                        .map(|u| u.pow(2).to_string()),
                    _ => v.units,
                };
                v
            }
        };
        let drop = out.drop.clone();
        out = self.fake(out);
        out.drop = drop;
        Ok(out)
    }
}

/// What an expression gives, for showing while it is typed.
#[derive(Debug, Clone)]
pub struct Summary {
    pub dims: Vec<(String, usize)>,
    pub units: Option<String>,
    pub notes: Vec<String>,
    pub name: Option<String>,
}

/// Check `src` against metadata (`other` gives other open files').
pub fn check_meta(
    src: &str,
    meta: &DatasetMeta,
    other: &dyn Fn(&str) -> Option<Arc<DatasetMeta>>,
    align: &[AlignDim],
    axes: &super::AxisMap,
) -> Result<Summary, ExprError> {
    let mut env = MetaEnv::new(meta, other);
    env.axes = axes.clone();
    let c = compile(src, &mut env, align)?;
    Ok(Summary {
        dims: c.dims.iter().map(|d| (d.name.clone(), d.len)).collect(),
        units: c.units,
        notes: c.notes,
        name: c.name,
    })
}

/// The interpolation (or nearest-point) table that brings values at
/// `from` positions to `to` positions: per target, `(i0, i1, w)` meaning
/// `(1 − w)·v[i0] + w·v[i1]`, `None` outside the source. `period` wraps
/// (longitude); positions may be ascending or descending.
pub fn align_table(
    from: &[f64],
    to: &[f64],
    period: Option<f64>,
    how: AlignHow,
) -> Vec<Option<(usize, usize, f64)>> {
    let n = from.len();
    if n == 0 {
        return vec![None; to.len()];
    }
    if how == AlignHow::Index {
        return (0..to.len())
            .map(|i| (i < n).then_some((i, i, 0.0)))
            .collect();
    }
    // Sorted ascending: (position, original index).
    let mut s: Vec<(f64, usize)> = from.iter().copied().zip(0..).collect();
    s.sort_by(|a, b| a.0.total_cmp(&b.0));
    let lo = s[0].0;
    let hi = s[n - 1].0;
    let half = if n > 1 {
        (hi - lo) / (n - 1) as f64 / 2.0
    } else {
        0.5
    };
    to.iter()
        .map(|&t0| {
            let mut t = t0;
            if let Some(p) = period {
                let p = p.abs();
                // Bring t into [lo, lo + p).
                t = lo + (t - lo).rem_euclid(p);
                if t > hi {
                    // Between the last point and the first one wrapped round.
                    let (a, b) = (s[n - 1], s[0]);
                    let w = (t - a.0) / (b.0 + p - a.0);
                    return Some(pick(a.1, b.1, w, how));
                }
            }
            if t < lo - half || t > hi + half || t.is_nan() {
                return None;
            }
            if t <= lo {
                return Some((s[0].1, s[0].1, 0.0));
            }
            if t >= hi {
                return Some((s[n - 1].1, s[n - 1].1, 0.0));
            }
            let k = s.partition_point(|x| x.0 <= t);
            let (a, b) = (s[k - 1], s[k]);
            let w = if b.0 > a.0 {
                (t - a.0) / (b.0 - a.0)
            } else {
                0.0
            };
            Some(pick(a.1, b.1, w, how))
        })
        .collect()
}

fn pick(a: usize, b: usize, w: f64, how: AlignHow) -> (usize, usize, f64) {
    match how {
        AlignHow::Nearest => {
            let i = if w < 0.5 { a } else { b };
            (i, i, 0.0)
        }
        _ => (a, b, w),
    }
}

/// Parse a date bound: `1991`, `1991-06`, `1991-06-15`, with an optional
/// time; returns its start and the start of the next year, month or day.
pub fn date_bounds(
    s: &str,
) -> Option<(crate::cf::time::CalDateTime, crate::cf::time::CalDateTime)> {
    use crate::cf::time::CalDateTime;
    let s = s.trim();
    let (date, time) = match s.split_once([' ', 'T']) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let neg = date.starts_with('-');
    let parts: Vec<&str> = date.trim_start_matches('-').split('-').collect();
    let y: i64 = parts.first()?.parse().ok()?;
    let y = if neg { -y } else { y };
    let m: Option<u32> = parts
        .get(1)
        .map(|p| p.parse().ok())
        .unwrap_or(Some(0))?
        .into();
    let m = m.filter(|m| *m > 0);
    let d: Option<u32> = match parts.get(2) {
        Some(p) => Some(p.parse().ok()?),
        None => None,
    };
    if m.is_some_and(|m| m > 12) || d.is_some_and(|d| d == 0 || d > 31) || parts.len() > 3 {
        return None;
    }
    let mut a = CalDateTime::date(y, m.unwrap_or(1), d.unwrap_or(1));
    if let Some(t) = time {
        let hm: Vec<&str> = t.split(':').collect();
        a.hour = hm.first()?.parse().ok()?;
        a.minute = hm.get(1).map(|x| x.parse().ok()).unwrap_or(Some(0))?;
        a.second = hm.get(2).map(|x| x.parse().ok()).unwrap_or(Some(0.0))?;
        // A time names an instant.
        return Some((a, a));
    }
    let b = match (m, d) {
        (None, _) => CalDateTime::date(y + 1, 1, 1),
        (Some(12), None) => CalDateTime::date(y + 1, 1, 1),
        (Some(m), None) => CalDateTime::date(y, m + 1, 1),
        // The next day: day 32 of a month is normalised by the calendar's
        // encoder (day numbers count on).
        (Some(m), Some(d)) => CalDateTime::date(y, m, d + 1),
    };
    Some((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AttrValue, Attribute, DType, Dimension, Group, Storage};

    fn var(path: &str, dims: &[(&str, usize)], units: Option<&str>) -> Variable {
        let mut attrs = vec![];
        if let Some(u) = units {
            attrs.push(Attribute {
                name: "units".into(),
                value: AttrValue::Str(u.into()),
            });
        }
        Variable {
            name: path.rsplit('/').next().unwrap().into(),
            path: path.into(),
            dims: dims
                .iter()
                .map(|(n, l)| Dimension {
                    name: n.to_string(),
                    len: *l,
                    unlimited: false,
                })
                .collect(),
            dtype: DType::F32,
            attrs,
            storage: Storage::default(),
        }
    }

    fn meta(vars: Vec<Variable>) -> DatasetMeta {
        DatasetMeta {
            title: "t".into(),
            format: "x".into(),
            root: Group {
                name: "/".into(),
                path: "/".into(),
                variables: vars,
                ..Default::default()
            },
        }
    }

    fn sample() -> DatasetMeta {
        meta(vec![
            var("/u", &[("time", 3), ("lat", 4), ("lon", 5)], Some("m s-1")),
            var("/v", &[("time", 3), ("lat", 4), ("lon", 5)], Some("m s-1")),
            var("/tas", &[("time", 3), ("lat", 4), ("lon", 5)], Some("K")),
            var("/fine", &[("lat", 8), ("lon", 10)], Some("K")),
            var("/lat", &[("lat", 4)], Some("degrees_north")),
            var("/lon", &[("lon", 5)], Some("degrees_east")),
            var("/time", &[("time", 3)], Some("days since 2000-01-01")),
        ])
    }

    fn check(src: &str) -> Result<Summary, ExprError> {
        let m = sample();
        check_meta(src, &m, &|_| None, &[], &Default::default())
    }

    #[test]
    fn parses_and_types() {
        let s = check("sqrt(u**2 + v**2)").unwrap();
        assert_eq!(s.units.as_deref(), Some("m s-1"));
        assert_eq!(
            s.dims,
            vec![("time".into(), 3), ("lat".into(), 4), ("lon".into(), 5)]
        );
        let s = check("speed = sqrt(u**2 + v**2)\nspeed * 2").unwrap();
        assert_eq!(s.units.as_deref(), Some("m s-1"));
        let s = check("speed = hypot(u, v)").unwrap();
        assert_eq!(s.name.as_deref(), Some("speed"));
        // Reductions drop their dimension; broadcasting puts it back.
        let s = check("mean(tas, time)").unwrap();
        assert_eq!(s.dims, vec![("lat".into(), 4), ("lon".into(), 5)]);
        let s = check("tas - mean(tas, t)").unwrap();
        assert_eq!(s.dims.len(), 3);
        // Coordinates broadcast by name, in the reference's order.
        let s = check("tas * cos(lat)").unwrap();
        assert_eq!(s.dims[1], ("lat".into(), 4));
        assert!(s.notes.iter().any(|n| n.contains("degrees")));
        assert_eq!(check("u * u").unwrap().units.as_deref(), Some("m2 s-2"));
        assert_eq!(
            check("u / tas").unwrap().units.as_deref(),
            Some("m s-1 K-1")
        );
        assert_eq!(check("tas > 280").unwrap().units.as_deref(), Some("1"));
        assert_eq!(check("ddx(tas)").unwrap().units.as_deref(), Some("K m-1"));
        assert_eq!(check("vort(u, v)").unwrap().units.as_deref(), Some("s-1"));
        check("where(tas > 280, tas, nan)").unwrap();
        check("max(tas, time) - min(tas, time)").unwrap();
        check("maximum(u, v)").unwrap();
        check("laplacian(u*v)").unwrap();
        check("mean(tas, time, \"2000\", \"2000-01-02\")").unwrap();
        check("mean(tas, lat, -30, 30)").unwrap();
        check("# comment\na = u  # trailing\n\nb = v; a + b").unwrap();
        check("(u +\n v) / 2").unwrap();
    }

    #[test]
    fn errors_point_at_the_problem() {
        let src = "u + w";
        let e = check(src).unwrap_err();
        assert_eq!(e.span, Some((4, 5)));
        assert!(e.describe(src).contains("column 5"), "{}", e.describe(src));
        assert!(check("u ^ 2").unwrap_err().msg.contains("**"));
        assert!(
            check("mean(tas, depth)")
                .unwrap_err()
                .msg
                .contains("no dimension depth")
        );
        assert!(check("ddz(tas)").unwrap_err().msg.contains("vertical"));
        assert!(check("2 + 2").unwrap_err().msg.contains("no variable"));
        assert!(check("sqrt(u, v)").unwrap_err().msg.contains("1 argument"));
        assert!(check("u +").is_err());
        assert!(check("(u").is_err());
        assert!(check("sin").unwrap_err().msg.contains("function"));
        let e = check("a = u\nb = v\na +* b").unwrap_err();
        assert!(e.describe("a = u\nb = v\na +* b").starts_with("line 3"));
    }

    #[test]
    fn mismatches_round_trip() {
        let e = check("tas[0] ").unwrap_err();
        assert!(e.msg.contains('['));
        let e = check("mean(tas, time) - fine").unwrap_err();
        assert_eq!(e.mismatches.len(), 2);
        assert!(!e.mismatches[0].same_len);
        let text = e.describe("");
        let (shown, back) = parse_mismatch(&format!("agent: {text}")).unwrap();
        assert!(shown.contains("different grids"));
        assert!(!shown.contains(MARK));
        assert_eq!(back, e.mismatches);
        // With an alignment for each, it checks.
        let m = sample();
        let align: Vec<AlignDim> = e
            .mismatches
            .iter()
            .map(|x| AlignDim {
                dim: x.dim.clone(),
                how: AlignHow::Linear,
            })
            .collect();
        // On the grid of the first operand.
        let s = check_meta(
            "mean(tas, time) - fine",
            &m,
            &|_| None,
            &align,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(s.dims, vec![("lat".into(), 4), ("lon".into(), 5)]);
        let s = check_meta(
            "fine - mean(tas, time)",
            &m,
            &|_| None,
            &align,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(s.dims, vec![("lat".into(), 8), ("lon".into(), 10)]);
    }

    #[test]
    fn evaluates() {
        let m = sample();
        let mut env = MetaEnv::new(&m, &|_| None);
        let c = compile("where(u > 0, -u**2, 2**-1) % 3", &mut env, &[]).unwrap();
        let u = vec![1.0, -2.0, f64::NAN];
        let out = eval(&c.ir, vec![u], 3);
        assert_eq!(out[0], (-1.0f64).rem_euclid(3.0));
        assert_eq!(out[1], 0.5);
        assert!(out[2].is_nan());
    }

    #[test]
    fn tables() {
        let t = align_table(&[0.0, 1.0, 2.0], &[0.5, 2.0, 5.0], None, AlignHow::Linear);
        assert_eq!(t[0], Some((0, 1, 0.5)));
        assert_eq!(t[1], Some((2, 2, 0.0)));
        assert_eq!(t[2], None);
        // Descending source, nearest.
        let t = align_table(&[2.0, 1.0, 0.0], &[0.4], None, AlignHow::Nearest);
        assert_eq!(t[0], Some((2, 2, 0.0)));
        // Periodic: 330° sits halfway between the last point (300°) and
        // 0° + 360°; so does −30°.
        let t = align_table(
            &[0.0, 100.0, 200.0, 300.0],
            &[330.0, -30.0],
            Some(360.0),
            AlignHow::Linear,
        );
        assert_eq!(t[0], Some((3, 0, 0.5)));
        assert_eq!(t[1], Some((3, 0, 0.5)));
        assert!(date_bounds("1991").is_some());
        assert!(date_bounds("1991-13").is_none());
    }
}
