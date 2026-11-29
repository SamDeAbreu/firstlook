//! Math in figure text, as in matplotlib: anything between `$…$` in an
//! axis label, title, colorbar label, legend entry or free text is set as
//! math (`\$` is a dollar sign). The dialect is matplotlib's mathtext:
//! sub- and superscripts, Greek letters, `\frac`, `\sqrt`, accents,
//! `\mathrm`/`\mathbf`/`\mathit`/`\text`, spacing commands and common
//! symbols (`\partial`, `\nabla`, `\cdot`, `\times`, `\circ`, `\pm`,
//! `\leq`, `\infty`, arrows, …), with letters in italic.
//!
//! Layout makes boxes of glyph runs and rules around a baseline; drawing
//! turns them into ordinary text and line shapes, so math stays vector in
//! PDF and SVG and rotates with the y-axis labels. The same strings go
//! unchanged into the Python export.

use super::FontKind;
use egui::{Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke, Vec2, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    Roman,
    Italic,
    Bold,
}

pub fn font(kind: FontKind, face: Face, size: f32) -> FontId {
    let base = match kind {
        FontKind::Sans => "fig-sans",
        FontKind::Serif => "fig-serif",
    };
    let name = match face {
        Face::Roman => base.to_string(),
        Face::Italic => format!("{base}-italic"),
        Face::Bold => format!("{base}-bold"),
    };
    FontId::new(size, FontFamily::Name(name.into()))
}

// ---------------------------------------------------------------- parsing

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentKind {
    Hat,
    Bar,
    Tilde,
    Dot,
    DDot,
    Vec,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// Plain text outside `$…$`.
    Text(String),
    /// A letter: italic unless a font command says otherwise.
    Var(String),
    /// Upright text: digits, punctuation, function names, symbols.
    Ord(String),
    /// A binary operator or relation: spaced on both sides.
    Op(String),
    Group(Vec<Node>),
    Styled(Face, Vec<Node>),
    Scripts {
        base: Box<Node>,
        sup: Option<Box<Node>>,
        sub: Option<Box<Node>>,
    },
    Frac(Box<Node>, Box<Node>),
    Sqrt(Box<Node>),
    Accent(AccentKind, Box<Node>),
    /// Space in em.
    Space(f32),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Cmd(String),
    Char(char),
    Open,
    Close,
    Sup,
    Sub,
}

fn tokens(s: &str) -> Vec<Tok> {
    let mut out = vec![];
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                let mut name = String::new();
                while let Some(&n) = it.peek() {
                    if n.is_ascii_alphabetic() {
                        name.push(n);
                        it.next();
                    } else {
                        break;
                    }
                }
                if name.is_empty()
                    && let Some(n) = it.next()
                {
                    name.push(n);
                }
                out.push(Tok::Cmd(name));
            }
            '{' => out.push(Tok::Open),
            '}' => out.push(Tok::Close),
            '^' => out.push(Tok::Sup),
            '_' => out.push(Tok::Sub),
            c if c.is_whitespace() => {}
            c => out.push(Tok::Char(c)),
        }
    }
    out
}

/// Named symbols: (name, glyph, operator?).
const SYMBOLS: &[(&str, &str, bool)] = &[
    ("partial", "∂", false),
    ("nabla", "∇", false),
    ("infty", "∞", false),
    ("cdot", "·", true),
    ("times", "×", true),
    ("div", "÷", true),
    ("circ", "∘", false),
    ("degree", "°", false),
    ("pm", "±", true),
    ("mp", "∓", true),
    ("leq", "≤", true),
    ("le", "≤", true),
    ("geq", "≥", true),
    ("ge", "≥", true),
    ("neq", "≠", true),
    ("ne", "≠", true),
    ("approx", "≈", true),
    ("sim", "∼", true),
    ("simeq", "≃", true),
    ("equiv", "≡", true),
    ("propto", "∝", true),
    ("ll", "≪", true),
    ("gg", "≫", true),
    ("to", "→", true),
    ("rightarrow", "→", true),
    ("leftarrow", "←", true),
    ("Rightarrow", "⇒", true),
    ("leftrightarrow", "↔", true),
    ("uparrow", "↑", false),
    ("downarrow", "↓", false),
    ("in", "∈", true),
    ("perp", "⊥", true),
    ("parallel", "∥", true),
    ("int", "∫", false),
    ("oint", "∮", false),
    ("sum", "∑", false),
    ("prod", "∏", false),
    ("prime", "′", false),
    ("ldots", "…", false),
    ("cdots", "⋯", false),
    ("langle", "⟨", false),
    ("rangle", "⟩", false),
    ("hbar", "ℏ", false),
    ("ell", "ℓ", false),
    ("AA", "Å", false),
    ("dagger", "†", false),
    ("star", "⋆", true),
    ("ast", "∗", true),
    ("prime", "′", false),
];

const GREEK: &[(&str, &str)] = &[
    ("alpha", "α"),
    ("beta", "β"),
    ("gamma", "γ"),
    ("delta", "δ"),
    ("epsilon", "ϵ"),
    ("varepsilon", "ε"),
    ("zeta", "ζ"),
    ("eta", "η"),
    ("theta", "θ"),
    ("vartheta", "ϑ"),
    ("iota", "ι"),
    ("kappa", "κ"),
    ("lambda", "λ"),
    ("mu", "μ"),
    ("nu", "ν"),
    ("xi", "ξ"),
    ("pi", "π"),
    ("rho", "ρ"),
    ("sigma", "σ"),
    ("varsigma", "ς"),
    ("tau", "τ"),
    ("upsilon", "υ"),
    ("phi", "ϕ"),
    ("varphi", "φ"),
    ("chi", "χ"),
    ("psi", "ψ"),
    ("omega", "ω"),
];

const GREEK_UPPER: &[(&str, &str)] = &[
    ("Gamma", "Γ"),
    ("Delta", "Δ"),
    ("Theta", "Θ"),
    ("Lambda", "Λ"),
    ("Xi", "Ξ"),
    ("Pi", "Π"),
    ("Sigma", "Σ"),
    ("Upsilon", "Υ"),
    ("Phi", "Φ"),
    ("Psi", "Ψ"),
    ("Omega", "Ω"),
];

const FUNCTIONS: &[&str] = &[
    "sin", "cos", "tan", "cot", "sec", "csc", "arcsin", "arccos", "arctan", "sinh", "cosh", "tanh",
    "log", "ln", "lg", "exp", "max", "min", "sup", "inf", "lim", "det", "dim", "arg", "deg", "mod",
    "Re", "Im",
];

struct Parser {
    toks: Vec<Tok>,
    i: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i)
    }

    fn list(&mut self) -> Vec<Node> {
        let mut out = vec![];
        loop {
            let base = match self.peek() {
                None | Some(Tok::Close) => break,
                Some(Tok::Sup | Tok::Sub) => Node::Group(vec![]),
                _ => match self.atom() {
                    Some(n) => n,
                    None => continue,
                },
            };
            let (mut sup, mut sub) = (None, None);
            loop {
                match self.peek() {
                    Some(Tok::Sup) => {
                        self.i += 1;
                        sup = Some(Box::new(self.arg()));
                    }
                    Some(Tok::Sub) => {
                        self.i += 1;
                        sub = Some(Box::new(self.arg()));
                    }
                    _ => break,
                }
            }
            out.push(if sup.is_some() || sub.is_some() {
                Node::Scripts {
                    base: Box::new(base),
                    sup,
                    sub,
                }
            } else {
                base
            });
        }
        out
    }

    /// One argument: a group or a single atom.
    fn arg(&mut self) -> Node {
        match self.peek() {
            None | Some(Tok::Close) => Node::Group(vec![]),
            _ => self.atom().unwrap_or(Node::Group(vec![])),
        }
    }

    fn atom(&mut self) -> Option<Node> {
        let t = self.toks.get(self.i)?.clone();
        self.i += 1;
        Some(match t {
            Tok::Open => {
                let l = self.list();
                if self.peek() == Some(&Tok::Close) {
                    self.i += 1;
                }
                Node::Group(l)
            }
            Tok::Close | Tok::Sup | Tok::Sub => return None,
            Tok::Char(c) => match c {
                c if c.is_alphabetic() => Node::Var(c.to_string()),
                '-' => Node::Op("−".into()),
                '+' | '=' | '<' | '>' => Node::Op(c.to_string()),
                '*' => Node::Op("∗".into()),
                '\'' => Node::Ord("′".into()),
                c => Node::Ord(c.to_string()),
            },
            Tok::Cmd(name) => self.command(&name),
        })
    }

    fn command(&mut self, name: &str) -> Node {
        let styled = |p: &mut Parser, face| Node::Styled(face, vec![p.arg()]);
        match name {
            "frac" | "dfrac" | "tfrac" => {
                let n = self.arg();
                let d = self.arg();
                Node::Frac(Box::new(n), Box::new(d))
            }
            "sqrt" => {
                // An optional [n] index is read and left out.
                if self.peek() == Some(&Tok::Char('[')) {
                    while let Some(t) = self.toks.get(self.i) {
                        self.i += 1;
                        if *t == Tok::Char(']') {
                            break;
                        }
                    }
                }
                Node::Sqrt(Box::new(self.arg()))
            }
            "mathrm" | "text" | "textrm" | "rm" | "operatorname" | "mathregular" => {
                styled(self, Face::Roman)
            }
            "mathbf" | "textbf" | "bf" | "boldsymbol" => styled(self, Face::Bold),
            "mathit" | "textit" | "it" => styled(self, Face::Italic),
            "hat" | "widehat" => Node::Accent(AccentKind::Hat, Box::new(self.arg())),
            "bar" | "overline" => Node::Accent(AccentKind::Bar, Box::new(self.arg())),
            "tilde" | "widetilde" => Node::Accent(AccentKind::Tilde, Box::new(self.arg())),
            "dot" => Node::Accent(AccentKind::Dot, Box::new(self.arg())),
            "ddot" => Node::Accent(AccentKind::DDot, Box::new(self.arg())),
            "vec" => Node::Accent(AccentKind::Vec, Box::new(self.arg())),
            "," => Node::Space(0.17),
            ":" | ">" => Node::Space(0.22),
            ";" => Node::Space(0.28),
            " " => Node::Space(0.33),
            "quad" => Node::Space(1.0),
            "qquad" => Node::Space(2.0),
            "!" => Node::Space(-0.17),
            "left" | "right" | "big" | "Big" | "bigg" | "Bigg" | "displaystyle" => {
                Node::Group(vec![])
            }
            "{" | "}" | "$" | "%" | "&" | "_" | "#" | "|" => Node::Ord(name.to_string()),
            "\\" => Node::Space(0.5),
            n => {
                if let Some((_, g)) = GREEK.iter().find(|(k, _)| *k == n) {
                    Node::Var(g.to_string())
                } else if let Some((_, g)) = GREEK_UPPER.iter().find(|(k, _)| *k == n) {
                    Node::Ord(g.to_string())
                } else if let Some((_, g, op)) = SYMBOLS.iter().find(|(k, _, _)| *k == n) {
                    if *op {
                        Node::Op(g.to_string())
                    } else {
                        Node::Ord(g.to_string())
                    }
                } else if FUNCTIONS.contains(&n) {
                    Node::Ord(n.to_string())
                } else {
                    // Unknown: shown as typed, so the mistake is visible.
                    Node::Ord(format!("\\{n}"))
                }
            }
        }
    }
}

/// Parse math (the text between dollars).
pub fn parse_math(s: &str) -> Vec<Node> {
    let mut p = Parser {
        toks: tokens(s),
        i: 0,
    };
    let mut out = p.list();
    // Stray closing braces: skip them and go on.
    while p.i < p.toks.len() {
        p.i += 1;
        out.extend(p.list());
    }
    out
}

/// Split text into plain runs and `$…$` math. An unclosed `$` is plain.
pub fn parse_rich(s: &str) -> Vec<Node> {
    let mut out = vec![];
    let mut plain = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && chars.get(i + 1) == Some(&'$') {
            plain.push('$');
            i += 2;
            continue;
        }
        if c == '$' {
            // Find the closing dollar (not escaped).
            let mut j = i + 1;
            while j < chars.len() && !(chars[j] == '$' && chars[j - 1] != '\\') {
                j += 1;
            }
            if j < chars.len() {
                if !plain.is_empty() {
                    out.push(Node::Text(std::mem::take(&mut plain)));
                }
                let math: String = chars[i + 1..j].iter().collect();
                out.push(Node::Group(parse_math(&math)));
                i = j + 1;
                continue;
            }
        }
        plain.push(c);
        i += 1;
    }
    if !plain.is_empty() {
        out.push(Node::Text(plain));
    }
    out
}

/// Whether `s` has any math in it.
pub fn has_math(s: &str) -> bool {
    parse_rich(s).iter().any(|n| !matches!(n, Node::Text(_)))
}

// ----------------------------------------------------------------- layout

/// Glyph metrics: width, ascent and descent of a run.
pub trait Measure {
    fn run(&self, s: &str, font: &FontId) -> (f32, f32, f32);
}

impl Measure for Painter {
    fn run(&self, s: &str, font: &FontId) -> (f32, f32, f32) {
        let g = self.layout_no_wrap(s.to_string(), font.clone(), Color32::BLACK);
        let size = g.size();
        let asc = g
            .rows
            .first()
            .and_then(|r| r.row.glyphs.first())
            .map(|gl| gl.pos.y)
            .unwrap_or(font.size * 0.8);
        (size.x, asc, (size.y - asc).max(0.0))
    }
}

#[derive(Debug, Clone)]
pub enum Item {
    /// A run of glyphs; `pos` is its top-left, relative to the baseline
    /// origin (y down).
    Run {
        s: String,
        font: FontId,
        pos: Vec2,
    },
    Line {
        pts: Vec<Vec2>,
        width: f32,
    },
    Dot {
        c: Vec2,
        r: f32,
    },
}

/// A laid-out box: width, ascent, descent, and what to draw.
#[derive(Debug, Clone, Default)]
pub struct LBox {
    pub w: f32,
    pub asc: f32,
    pub desc: f32,
    pub items: Vec<Item>,
}

impl LBox {
    fn shifted(mut self, d: Vec2) -> LBox {
        for it in &mut self.items {
            match it {
                Item::Run { pos, .. } => *pos += d,
                Item::Line { pts, .. } => pts.iter_mut().for_each(|p| *p += d),
                Item::Dot { c, .. } => *c += d,
            }
        }
        self
    }

    /// Append `b` on the same baseline.
    fn push(&mut self, b: LBox) {
        let w = self.w;
        self.asc = self.asc.max(b.asc);
        self.desc = self.desc.max(b.desc);
        self.w += b.w;
        self.items.extend(b.shifted(vec2(w, 0.0)).items);
    }

    /// Place `b` with its baseline `dy` below this one's, at `dx`.
    fn overlay(&mut self, b: LBox, dx: f32, dy: f32) {
        self.asc = self.asc.max(b.asc - dy);
        self.desc = self.desc.max(b.desc + dy);
        self.w = self.w.max(dx + b.w);
        self.items.extend(b.shifted(vec2(dx, dy)).items);
    }
}

struct Layout<'a> {
    kind: FontKind,
    m: &'a dyn Measure,
}

impl Layout<'_> {
    fn run(&self, s: &str, face: Face, size: f32) -> LBox {
        let font = font(self.kind, face, size);
        let (w, asc, desc) = self.m.run(s, &font);
        LBox {
            w,
            asc,
            desc,
            items: vec![Item::Run {
                s: s.to_string(),
                font,
                pos: vec2(0.0, -asc),
            }],
        }
    }

    fn list(&self, nodes: &[Node], size: f32, face: Option<Face>, script: bool) -> LBox {
        let mut b = LBox::default();
        for n in nodes {
            b.push(self.node(n, size, face, script));
        }
        b
    }

    fn node(&self, n: &Node, size: f32, face: Option<Face>, script: bool) -> LBox {
        match n {
            Node::Text(s) => self.run(s, face.unwrap_or(Face::Roman), size),
            Node::Var(s) => self.run(s, face.unwrap_or(Face::Italic), size),
            Node::Ord(s) => self.run(
                s,
                if face == Some(Face::Bold) {
                    Face::Bold
                } else {
                    Face::Roman
                },
                size,
            ),
            Node::Op(s) => {
                let mut b = self.run(
                    s,
                    if face == Some(Face::Bold) {
                        Face::Bold
                    } else {
                        Face::Roman
                    },
                    size,
                );
                if !script {
                    let pad = 0.22 * size;
                    b = b.shifted(vec2(pad, 0.0));
                    b.w += 2.0 * pad;
                }
                b
            }
            Node::Group(v) => self.list(v, size, face, script),
            Node::Styled(f, v) => self.list(v, size, Some(*f), script),
            Node::Space(em) => LBox {
                w: em * size,
                ..Default::default()
            },
            Node::Scripts { base, sup, sub } => {
                let mut b = self.node(base, size, face, script);
                let s = size * 0.7;
                let x = b.w + 0.04 * size;
                // By the letter's height, not an accent's above it.
                let base_asc = b.asc.clamp(0.5 * size, 0.8 * size);
                if let Some(sp) = sup {
                    let sb = self.node(sp, s, face, true);
                    // Raise so the script sits on the base's upper part.
                    let up = (base_asc - 0.45 * sb.asc).max(0.38 * size);
                    b.overlay(sb, x, -up);
                }
                if let Some(sbn) = sub {
                    let sb = self.node(sbn, s, face, true);
                    let down = (0.2 * size).max(b.desc - 0.1 * size + 0.5 * sb.asc * 0.4);
                    b.overlay(sb, x, down);
                }
                b
            }
            Node::Frac(num, den) => {
                let s = if script { size * 0.85 } else { size * 0.8 };
                let n = self.node(num, s, face, true);
                let d = self.node(den, s, face, true);
                let t = 0.055 * size;
                let axis = -0.28 * size;
                let gap = 0.12 * size;
                let w = n.w.max(d.w) + 0.2 * size;
                let mut b = LBox {
                    w,
                    ..Default::default()
                };
                let (nw, dw) = (n.w, d.w);
                let nd = n.desc;
                let da = d.asc;
                b.overlay(n, (w - nw) / 2.0, axis - t / 2.0 - gap - nd);
                b.overlay(d, (w - dw) / 2.0, axis + t / 2.0 + gap + da);
                b.items.push(Item::Line {
                    pts: vec![vec2(0.05 * size, axis), vec2(w - 0.05 * size, axis)],
                    width: t,
                });
                b
            }
            Node::Sqrt(body) => {
                let inner = self.node(body, size, face, script);
                let t = 0.055 * size;
                let top = -(inner.asc.max(0.7 * size) + 0.12 * size);
                let bottom = inner.desc.max(0.1 * size);
                let lead = 0.55 * size;
                let w = lead + inner.w + 0.12 * size;
                let mut b = LBox {
                    w,
                    asc: -top + t,
                    desc: bottom,
                    items: vec![],
                };
                b.items.push(Item::Line {
                    pts: vec![
                        vec2(0.02 * size, -0.3 * size),
                        vec2(0.14 * size, -0.37 * size),
                        vec2(0.3 * size, bottom),
                        vec2(0.5 * size, top),
                        vec2(w, top),
                    ],
                    width: t,
                });
                b.overlay(inner, lead, 0.0);
                b
            }
            Node::Accent(kind, body) => {
                let mut b = self.node(body, size, face, script);
                let a = b.asc.max(0.5 * size);
                let t = 0.05 * size;
                let (x0, x1) = (0.0, b.w);
                let cx = b.w / 2.0;
                let hw = (b.w * 0.45).min(0.3 * size);
                let y = -(a + 0.12 * size);
                let item = match kind {
                    AccentKind::Bar => Item::Line {
                        pts: vec![vec2(x0, y), vec2(x1, y)],
                        width: t,
                    },
                    AccentKind::Hat => Item::Line {
                        pts: vec![
                            vec2(cx - hw, y + 0.05 * size),
                            vec2(cx, y - 0.1 * size),
                            vec2(cx + hw, y + 0.05 * size),
                        ],
                        width: t,
                    },
                    AccentKind::Tilde => Item::Line {
                        pts: vec![
                            vec2(cx - hw, y),
                            vec2(cx - hw / 3.0, y - 0.06 * size),
                            vec2(cx + hw / 3.0, y + 0.02 * size),
                            vec2(cx + hw, y - 0.05 * size),
                        ],
                        width: t,
                    },
                    AccentKind::Dot => Item::Dot {
                        c: vec2(cx, y),
                        r: 0.06 * size,
                    },
                    AccentKind::DDot => {
                        b.items.push(Item::Dot {
                            c: vec2(cx - 0.12 * size, y),
                            r: 0.06 * size,
                        });
                        Item::Dot {
                            c: vec2(cx + 0.12 * size, y),
                            r: 0.06 * size,
                        }
                    }
                    AccentKind::Vec => {
                        let (l, r) = (cx - hw.max(0.2 * size), cx + hw.max(0.2 * size));
                        b.items.push(Item::Line {
                            pts: vec![
                                vec2(r - 0.12 * size, y - 0.08 * size),
                                vec2(r, y),
                                vec2(r - 0.12 * size, y + 0.08 * size),
                            ],
                            width: t,
                        });
                        Item::Line {
                            pts: vec![vec2(l, y), vec2(r, y)],
                            width: t,
                        }
                    }
                };
                b.items.push(item);
                b.asc = b.asc.max(-y + 0.12 * size);
                b
            }
        }
    }
}

/// Lay out one line of rich text.
pub fn layout_line(m: &dyn Measure, text: &str, kind: FontKind, size: f32, bold: bool) -> LBox {
    let l = Layout { kind, m };
    let face = bold.then_some(Face::Bold);
    let mut b = l.list(&parse_rich(text), size, face, false);
    // An empty line still has a height.
    b.asc = b.asc.max(0.75 * size);
    b.desc = b.desc.max(0.22 * size);
    b
}

/// The size of rich text (lines stacked).
pub fn measure(painter: &Painter, text: &str, kind: FontKind, size: f32, bold: bool) -> Vec2 {
    let lines: Vec<LBox> = text
        .split('\n')
        .map(|t| layout_line(painter, t, kind, size, bold))
        .collect();
    vec2(
        lines.iter().map(|b| b.w).fold(0.0, f32::max),
        lines.iter().map(|b| b.asc + b.desc).sum::<f32>()
            + 0.15 * size * (lines.len().saturating_sub(1)) as f32,
    )
}

/// Draw rich text at `pos`, anchored like `Painter::text`, rotated by
/// `angle` (radians) around `pos`. Returns its unrotated bounds.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    painter: &Painter,
    pos: Pos2,
    anchor: Align2,
    text: &str,
    kind: FontKind,
    size: f32,
    bold: bool,
    color: Color32,
    angle: f32,
) -> Rect {
    let lines: Vec<LBox> = text
        .split('\n')
        .map(|t| layout_line(painter, t, kind, size, bold))
        .collect();
    let lead = 0.15 * size;
    let w = lines.iter().map(|b| b.w).fold(0.0, f32::max);
    let h = lines.iter().map(|b| b.asc + b.desc).sum::<f32>()
        + lead * (lines.len().saturating_sub(1)) as f32;
    let fx = match anchor.x() {
        egui::Align::Min => 0.0,
        egui::Align::Center => 0.5,
        egui::Align::Max => 1.0,
    };
    let fy = match anchor.y() {
        egui::Align::Min => 0.0,
        egui::Align::Center => 0.5,
        egui::Align::Max => 1.0,
    };
    let off = vec2(-w * fx, -h * fy);
    let rot = egui::emath::Rot2::from_angle(angle);
    let at = |v: Vec2| pos + rot * v;
    let mut top = 0.0;
    for b in lines {
        let origin = off + vec2((w - b.w) * fx, top + b.asc);
        top += b.asc + b.desc + lead;
        for it in b.items {
            match it {
                Item::Run { s, font, pos } => {
                    let g = painter.layout_no_wrap(s, font, color);
                    painter.add(
                        egui::epaint::TextShape::new(at(origin + pos), g, color).with_angle(angle),
                    );
                }
                Item::Line { pts, width } => {
                    let pts: Vec<Pos2> = pts.into_iter().map(|p| at(origin + p)).collect();
                    painter.add(Shape::line(pts, Stroke::new(width, color)));
                }
                Item::Dot { c, r } => {
                    painter.circle_filled(at(origin + c), r, color);
                }
            }
        }
    }
    Rect::from_min_size(pos + off, vec2(w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every glyph 0.5 em wide, ascent 0.75, descent 0.25.
    struct Fixed;
    impl Measure for Fixed {
        fn run(&self, s: &str, f: &FontId) -> (f32, f32, f32) {
            (
                s.chars().count() as f32 * 0.5 * f.size,
                0.75 * f.size,
                0.25 * f.size,
            )
        }
    }

    fn runs(b: &LBox) -> Vec<(String, String, f32, f32)> {
        b.items
            .iter()
            .filter_map(|i| match i {
                Item::Run { s, font, pos } => Some((
                    s.clone(),
                    match &font.family {
                        FontFamily::Name(n) => n.to_string(),
                        _ => String::new(),
                    },
                    font.size,
                    pos.y,
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn plain_and_math_runs() {
        let n = parse_rich(r"SST anomaly [$^\circ$C] \$5");
        assert_eq!(n.len(), 3);
        assert_eq!(n[0], Node::Text("SST anomaly [".into()));
        assert_eq!(n[2], Node::Text("C] $5".into()));
        assert!(!has_math("cost: $5"));
        assert!(has_math("$x$"));
    }

    #[test]
    fn letters_are_italic_and_symbols_upright() {
        let b = layout_line(
            &Fixed,
            r"$\partial T/\partial x$",
            FontKind::Sans,
            10.0,
            false,
        );
        let r = runs(&b);
        let faces: Vec<(&str, &str)> = r.iter().map(|x| (x.0.as_str(), x.1.as_str())).collect();
        assert_eq!(
            faces,
            vec![
                ("∂", "fig-sans"),
                ("T", "fig-sans-italic"),
                ("/", "fig-sans"),
                ("∂", "fig-sans"),
                ("x", "fig-sans-italic"),
            ]
        );
        // \mathrm keeps letters upright; Greek lower case is italic.
        let r = runs(&layout_line(
            &Fixed,
            r"$\mathrm{d}\alpha$",
            FontKind::Serif,
            10.0,
            false,
        ));
        assert_eq!(r[0].1, "fig-serif");
        assert_eq!(
            (r[1].0.as_str(), r[1].1.as_str()),
            ("α", "fig-serif-italic")
        );
    }

    #[test]
    fn scripts_are_smaller_and_shifted() {
        let b = layout_line(&Fixed, r"K m$^{-1}$ $x_i$", FontKind::Sans, 10.0, false);
        let r = runs(&b);
        let minus = r.iter().find(|x| x.0 == "−").unwrap();
        assert!((minus.2 - 7.0).abs() < 1e-4);
        assert!(
            minus.3 < -0.75 * 7.0 - 1.0,
            "superscript raised: {}",
            minus.3
        );
        let i = r.iter().find(|x| x.0 == "i").unwrap();
        assert!(i.3 > -0.75 * 7.0, "subscript lowered: {}", i.3);
        assert!(b.asc > 7.5 && b.desc > 2.5);
    }

    #[test]
    fn fractions_stack_with_a_bar() {
        let b = layout_line(&Fixed, r"$\frac{a}{bcd}$", FontKind::Sans, 10.0, false);
        // Width of the wider part plus padding; one rule.
        assert!((b.w - (3.0 * 0.5 * 8.0 + 2.0)).abs() < 1e-3);
        assert_eq!(
            b.items
                .iter()
                .filter(|i| matches!(i, Item::Line { .. }))
                .count(),
            1
        );
        let r = runs(&b);
        assert!(r[0].3 < r[1].3, "numerator above denominator");
    }

    #[test]
    fn operators_are_spaced_but_not_in_scripts() {
        let a = layout_line(&Fixed, "$a+b$", FontKind::Sans, 10.0, false).w;
        let b = layout_line(&Fixed, "$x^{a+b}$", FontKind::Sans, 10.0, false).w;
        assert!((a - (3.0 * 5.0 + 2.0 * 2.2)).abs() < 1e-3);
        assert!((b - (5.0 + 0.4 + 3.0 * 3.5)).abs() < 1e-3);
    }

    #[test]
    fn mistakes_are_shown_not_lost() {
        // Unknown commands appear as typed; an unclosed $ is plain text.
        let r = runs(&layout_line(
            &Fixed,
            r"$\foo x$",
            FontKind::Sans,
            10.0,
            false,
        ));
        assert_eq!(r[0].0, r"\foo");
        assert_eq!(parse_rich("5$ only"), vec![Node::Text("5$ only".into())]);
        // Unbalanced braces do not lose text.
        let r = runs(&layout_line(&Fixed, "$a}b{c$", FontKind::Sans, 10.0, false));
        assert_eq!(r.iter().map(|x| x.0.as_str()).collect::<String>(), "abc");
    }

    #[test]
    fn accents_and_roots_add_height() {
        let plain = layout_line(&Fixed, "$x$", FontKind::Sans, 10.0, false);
        for s in [
            r"$\hat{x}$",
            r"$\bar{x}$",
            r"$\vec{x}$",
            r"$\sqrt{x}$",
            r"$\dot{x}$",
        ] {
            let b = layout_line(&Fixed, s, FontKind::Sans, 10.0, false);
            assert!(b.asc > plain.asc, "{s}");
        }
    }
}
