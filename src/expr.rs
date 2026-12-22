//! A small expression language for computed columns, row filters and custom
//! fit models: `A*exp(-x/tau) + y0`, `` `J (mA/cm2)` * V ``, `x > 1 && x < 2`.
//! `and`, `or`, `not` and chains such as `1 < x < 2` mean what they do in Python.
//!
//! Names are bound to slots when the expression is compiled, so evaluating it
//! for every row of a column (or every iteration of a fit) does no lookups.

use crate::error::{NgError, Result, choices_hint};
use crate::num;

#[derive(Debug, Clone)]
enum Node {
    Num(f64),
    Var(usize),
    Neg(Box<Node>),
    Not(Box<Node>),
    Bin(Op, Box<Node>, Box<Node>),
    Call(Func, Vec<Node>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Func {
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Sinh,
    Cosh,
    Tanh,
    Exp,
    Ln,
    Log10,
    Log2,
    Sqrt,
    Cbrt,
    Abs,
    Sign,
    Floor,
    Ceil,
    Round,
    Min,
    Max,
    Pow,
    Erf,
    Erfc,
    Step,
    If,
    IsNan,
}

/// (name, function, min args, max args, one-line description)
const FUNCS: &[(&str, Func, usize, usize, &str)] = &[
    ("sin", Func::Sin, 1, 1, "sine (radians)"),
    ("cos", Func::Cos, 1, 1, "cosine (radians)"),
    ("tan", Func::Tan, 1, 1, "tangent (radians)"),
    ("asin", Func::Asin, 1, 1, "inverse sine"),
    ("acos", Func::Acos, 1, 1, "inverse cosine"),
    ("atan", Func::Atan, 1, 1, "inverse tangent"),
    ("atan2", Func::Atan2, 2, 2, "atan2(y, x)"),
    ("sinh", Func::Sinh, 1, 1, "hyperbolic sine"),
    ("cosh", Func::Cosh, 1, 1, "hyperbolic cosine"),
    ("tanh", Func::Tanh, 1, 1, "hyperbolic tangent"),
    ("exp", Func::Exp, 1, 1, "e^x"),
    ("ln", Func::Ln, 1, 1, "natural logarithm"),
    ("log", Func::Ln, 1, 1, "natural logarithm (same as ln)"),
    ("log10", Func::Log10, 1, 1, "base-10 logarithm"),
    ("log2", Func::Log2, 1, 1, "base-2 logarithm"),
    ("sqrt", Func::Sqrt, 1, 1, "square root"),
    ("cbrt", Func::Cbrt, 1, 1, "cube root"),
    ("abs", Func::Abs, 1, 1, "absolute value"),
    ("sign", Func::Sign, 1, 1, "-1, 0 or 1"),
    ("floor", Func::Floor, 1, 1, "round down"),
    ("ceil", Func::Ceil, 1, 1, "round up"),
    ("round", Func::Round, 1, 1, "round to nearest"),
    ("min", Func::Min, 2, 8, "smallest argument"),
    ("max", Func::Max, 2, 8, "largest argument"),
    ("pow", Func::Pow, 2, 2, "pow(a, b) = a^b"),
    ("erf", Func::Erf, 1, 1, "error function"),
    ("erfc", Func::Erfc, 1, 1, "complementary error function"),
    ("step", Func::Step, 1, 1, "1 where x >= 0, else 0"),
    ("heaviside", Func::Step, 1, 1, "same as step"),
    ("if", Func::If, 3, 3, "if(cond, a, b)"),
    ("where", Func::If, 3, 3, "same as if"),
    ("isnan", Func::IsNan, 1, 1, "1 where the value is missing"),
];

const CONSTS: &[(&str, f64)] = &[
    ("pi", std::f64::consts::PI),
    ("e", std::f64::consts::E),
    ("inf", f64::INFINITY),
    ("nan", f64::NAN),
];

pub fn function_help() -> Vec<(&'static str, &'static str)> {
    FUNCS.iter().map(|f| (f.0, f.4)).collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Sym(&'static str),
}

fn tokenize(src: &str) -> Result<Vec<(Tok, usize)>> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    let err = |pos: usize, msg: &str| {
        NgError::new("expr", format!("{msg} at character {} in `{src}`", pos + 1))
    };
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if c.is_ascii_digit() || (c == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit()) {
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '+' || chars[j] == '-') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                    i = j;
                }
            }
            let s: String = chars[start..i].iter().collect();
            let v: f64 = s.parse().map_err(|_| err(start, &format!("bad number '{s}'")))?;
            out.push((Tok::Num(v), start));
        } else if c.is_alphabetic() || c == '_' {
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            out.push((
                match word.as_str() {
                    "and" => Tok::Sym("&&"),
                    "or" => Tok::Sym("||"),
                    "not" => Tok::Sym("not"),
                    _ => Tok::Ident(word),
                },
                start,
            ));
        } else if c == '`' {
            i += 1;
            let s = i;
            while i < chars.len() && chars[i] != '`' {
                i += 1;
            }
            if i >= chars.len() {
                return Err(err(start, "unclosed backtick"));
            }
            out.push((Tok::Ident(chars[s..i].iter().collect()), start));
            i += 1;
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            let sym: &'static str = match two.as_str() {
                "**" => "^",
                "<=" => "<=",
                ">=" => ">=",
                "==" => "==",
                "!=" => "!=",
                "&&" => "&&",
                "||" => "||",
                _ => "",
            };
            if !sym.is_empty() {
                out.push((Tok::Sym(sym), start));
                i += 2;
                continue;
            }
            let sym: &'static str = match c {
                '+' => "+",
                '-' | '−' => "-",
                '*' | '×' | '·' => "*",
                '/' => "/",
                '%' => "%",
                '^' => "^",
                '(' => "(",
                ')' => ")",
                ',' => ",",
                '<' => "<",
                '>' => ">",
                '!' => "!",
                _ => return Err(err(start, &format!("unexpected character '{c}'"))),
            };
            out.push((Tok::Sym(sym), start));
            i += 1;
        }
    }
    Ok(out)
}

struct Parser<'a> {
    src: &'a str,
    toks: Vec<(Tok, usize)>,
    pos: usize,
    /// Resolves a name to a slot. `None` means "not a variable here".
    resolve: &'a mut dyn FnMut(&str) -> Option<usize>,
    names_hint: &'a [String],
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|t| &t.0)
    }
    fn at(&self) -> usize {
        self.toks.get(self.pos).map(|t| t.1).unwrap_or(self.src.chars().count())
    }
    fn eat(&mut self, s: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Sym(x)) if *x == s) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn fail<T>(&self, msg: impl Into<String>) -> Result<T> {
        Err(NgError::new(
            "expr",
            format!("{} at character {} in `{}`", msg.into(), self.at() + 1, self.src),
        ))
    }

    fn or(&mut self) -> Result<Node> {
        let mut l = self.and()?;
        while self.eat("||") {
            let r = self.and()?;
            l = Node::Bin(Op::Or, Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn and(&mut self) -> Result<Node> {
        let mut l = self.not()?;
        while self.eat("&&") {
            let r = self.not()?;
            l = Node::Bin(Op::And, Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    /// The word `not` covers the whole comparison after it; `!` only the next value.
    fn not(&mut self) -> Result<Node> {
        if self.eat("not") {
            return Ok(Node::Not(Box::new(self.not()?)));
        }
        self.cmp()
    }
    fn cmp(&mut self) -> Result<Node> {
        let mut l = self.add()?;
        let mut all: Option<Node> = None;
        while let Some(op) = self.comparison() {
            let r = self.add()?;
            let one = Node::Bin(op, Box::new(l), Box::new(r.clone()));
            all = Some(match all {
                Some(a) => Node::Bin(Op::And, Box::new(a), Box::new(one)),
                None => one,
            });
            l = r;
        }
        Ok(all.unwrap_or(l))
    }
    fn comparison(&mut self) -> Option<Op> {
        let ops = [("<=", Op::Le), (">=", Op::Ge), ("==", Op::Eq), ("!=", Op::Ne), ("<", Op::Lt), (">", Op::Gt)];
        ops.into_iter().find(|(s, _)| self.eat(s)).map(|(_, op)| op)
    }
    fn add(&mut self) -> Result<Node> {
        let mut l = self.mul()?;
        loop {
            let op = if self.eat("+") {
                Op::Add
            } else if self.eat("-") {
                Op::Sub
            } else {
                break;
            };
            let r = self.mul()?;
            l = Node::Bin(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn mul(&mut self) -> Result<Node> {
        let mut l = self.unary()?;
        loop {
            let op = if self.eat("*") {
                Op::Mul
            } else if self.eat("/") {
                Op::Div
            } else if self.eat("%") {
                Op::Rem
            } else {
                break;
            };
            let r = self.unary()?;
            l = Node::Bin(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<Node> {
        if self.eat("-") {
            return Ok(Node::Neg(Box::new(self.unary()?)));
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("!") {
            return Ok(Node::Not(Box::new(self.unary()?)));
        }
        self.pow()
    }
    fn pow(&mut self) -> Result<Node> {
        let base = self.primary()?;
        if self.eat("^") {
            // Right associative, and the exponent may carry its own sign.
            let exp = self.unary()?;
            return Ok(Node::Bin(Op::Pow, Box::new(base), Box::new(exp)));
        }
        Ok(base)
    }
    fn primary(&mut self) -> Result<Node> {
        match self.peek().cloned() {
            Some(Tok::Num(v)) => {
                self.pos += 1;
                Ok(Node::Num(v))
            }
            Some(Tok::Ident(name)) => {
                self.pos += 1;
                if self.eat("(") {
                    let Some(f) = FUNCS.iter().find(|f| f.0 == name.to_lowercase()) else {
                        let names: Vec<String> = FUNCS.iter().map(|f| f.0.to_string()).collect();
                        return Err(NgError::new(
                            "expr",
                            format!("unknown function '{name}' in `{}`", self.src),
                        )
                        .hint(choices_hint(&name, "functions", &names)));
                    };
                    let mut args = Vec::new();
                    if !self.eat(")") {
                        loop {
                            args.push(self.or()?);
                            if self.eat(")") {
                                break;
                            }
                            if !self.eat(",") {
                                return self.fail("expected ',' or ')'");
                            }
                        }
                    }
                    if args.len() < f.2 || args.len() > f.3 {
                        return self.fail(format!(
                            "function '{}' takes {} argument(s), got {}",
                            f.0,
                            if f.2 == f.3 { f.2.to_string() } else { format!("{}–{}", f.2, f.3) },
                            args.len()
                        ));
                    }
                    return Ok(Node::Call(f.1, args));
                }
                if let Some(slot) = (self.resolve)(&name) {
                    return Ok(Node::Var(slot));
                }
                if let Some(c) = CONSTS.iter().find(|c| c.0 == name) {
                    return Ok(Node::Num(c.1));
                }
                Err(NgError::new("expr", format!("unknown name '{name}' in `{}`", self.src))
                    .hint(choices_hint(&name, "names", self.names_hint)))
            }
            Some(Tok::Sym("(")) => {
                self.pos += 1;
                let n = self.or()?;
                if !self.eat(")") {
                    return self.fail("expected ')'");
                }
                Ok(n)
            }
            Some(_) => self.fail("unexpected token"),
            None => self.fail("unexpected end of expression"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Expr {
    root: Node,
    pub source: String,
}

impl Expr {
    /// Compile `src`; every free name must be one of `names` (slot = index) or a constant.
    pub fn compile(src: &str, names: &[String]) -> Result<Expr> {
        let mut resolve = |n: &str| {
            names
                .iter()
                .position(|x| x == n)
                .or_else(|| unique_ci(names, n))
        };
        Self::compile_with(src, &mut resolve, names)
    }

    fn compile_with(
        src: &str,
        resolve: &mut dyn FnMut(&str) -> Option<usize>,
        names_hint: &[String],
    ) -> Result<Expr> {
        let toks = tokenize(src)?;
        if toks.is_empty() {
            return Err(NgError::new("expr", "empty expression"));
        }
        let mut p = Parser { src, toks, pos: 0, resolve, names_hint };
        let root = p.or()?;
        if p.pos != p.toks.len() {
            return p.fail("unexpected token");
        }
        Ok(Expr { root, source: src.to_string() })
    }

    /// Free names of `src` in order of first use, constants and functions left out.
    pub fn free_names(src: &str) -> Result<Vec<String>> {
        let mut seen: Vec<String> = Vec::new();
        let mut resolve = |n: &str| {
            if CONSTS.iter().any(|c| c.0 == n) {
                return None;
            }
            if let Some(i) = seen.iter().position(|x| x == n) {
                return Some(i);
            }
            seen.push(n.to_string());
            Some(seen.len() - 1)
        };
        Self::compile_with(src, &mut resolve, &[])?;
        Ok(seen)
    }

    pub fn eval(&self, vars: &[f64]) -> f64 {
        eval(&self.root, vars)
    }
}

fn unique_ci(names: &[String], n: &str) -> Option<usize> {
    let l = n.to_lowercase();
    let mut hit = None;
    for (i, x) in names.iter().enumerate() {
        if x.to_lowercase() == l {
            if hit.is_some() {
                return None;
            }
            hit = Some(i);
        }
    }
    hit
}

fn b(v: bool) -> f64 {
    if v { 1.0 } else { 0.0 }
}

fn eval(n: &Node, v: &[f64]) -> f64 {
    match n {
        Node::Num(x) => *x,
        Node::Var(i) => v[*i],
        Node::Neg(a) => -eval(a, v),
        Node::Not(a) => b(eval(a, v) == 0.0),
        Node::Bin(op, l, r) => {
            let a = eval(l, v);
            let c = eval(r, v);
            match op {
                Op::Add => a + c,
                Op::Sub => a - c,
                Op::Mul => a * c,
                Op::Div => a / c,
                Op::Rem => a % c,
                Op::Pow => a.powf(c),
                Op::Lt => b(a < c),
                Op::Le => b(a <= c),
                Op::Gt => b(a > c),
                Op::Ge => b(a >= c),
                Op::Eq => b(a == c),
                Op::Ne => b(a != c),
                Op::And => b(a != 0.0 && c != 0.0),
                Op::Or => b(a != 0.0 || c != 0.0),
            }
        }
        Node::Call(f, args) => {
            let a = eval(&args[0], v);
            match f {
                Func::Sin => a.sin(),
                Func::Cos => a.cos(),
                Func::Tan => a.tan(),
                Func::Asin => a.asin(),
                Func::Acos => a.acos(),
                Func::Atan => a.atan(),
                Func::Atan2 => a.atan2(eval(&args[1], v)),
                Func::Sinh => a.sinh(),
                Func::Cosh => a.cosh(),
                Func::Tanh => a.tanh(),
                Func::Exp => a.exp(),
                Func::Ln => a.ln(),
                Func::Log10 => a.log10(),
                Func::Log2 => a.log2(),
                Func::Sqrt => a.sqrt(),
                Func::Cbrt => a.cbrt(),
                Func::Abs => a.abs(),
                Func::Sign => {
                    if a > 0.0 {
                        1.0
                    } else if a < 0.0 {
                        -1.0
                    } else {
                        a
                    }
                }
                Func::Floor => a.floor(),
                Func::Ceil => a.ceil(),
                Func::Round => a.round(),
                Func::Min => args[1..].iter().fold(a, |m, x| m.min(eval(x, v))),
                Func::Max => args[1..].iter().fold(a, |m, x| m.max(eval(x, v))),
                Func::Pow => a.powf(eval(&args[1], v)),
                Func::Erf => num::erf(a),
                Func::Erfc => num::erfc(a),
                Func::Step => b(a >= 0.0),
                Func::If => {
                    if a != 0.0 {
                        eval(&args[1], v)
                    } else {
                        eval(&args[2], v)
                    }
                }
                Func::IsNan => b(a.is_nan()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(src: &str, names: &[&str], vals: &[f64]) -> f64 {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        Expr::compile(src, &names).unwrap().eval(vals)
    }

    #[test]
    fn precedence() {
        assert_eq!(ev("1+2*3", &[], &[]), 7.0);
        assert_eq!(ev("-2^2", &[], &[]), -4.0);
        assert_eq!(ev("2^-1", &[], &[]), 0.5);
        assert_eq!(ev("2^3^2", &[], &[]), 512.0);
        assert_eq!(ev("(1+2)*3", &[], &[]), 9.0);
        assert_eq!(ev("2**3", &[], &[]), 8.0);
        assert_eq!(ev("1e3 + 2.5E-1", &[], &[]), 1000.25);
    }

    #[test]
    fn words_and_chains() {
        let f = |src: &str, x: f64| ev(src, &["x", "nord", "or"], &[x, 7.0, 9.0]);
        for x in [-3.0, -2.0, 0.0, 2.0, 3.0] {
            assert_eq!(f("x > -2 and x <= 2", x), f("x > -2 && x <= 2", x));
            assert_eq!(f("-2 < x <= 2", x), f("x > -2 && x <= 2", x));
            assert_eq!(f("x < -2 or x > 2", x), f("x < -2 || x > 2", x));
            assert_eq!(f("not x > 0", x), f("x <= 0", x));
            assert_eq!(f("not x > 0 and x > -3", x), f("x <= 0 && x > -3", x));
            assert_eq!(f("not (x > 0 or x < -2)", x), f("x <= 0 && x >= -2", x));
        }
        // Longer words are names, and backticks make any word a name.
        assert_eq!((f("nord", 0.0), f("`or` + 1", 0.0)), (7.0, 10.0));
        assert!(Expr::compile("x and", &["x".to_string()]).is_err());
        assert_eq!(Expr::free_names("a < x and x < b").unwrap(), ["a", "x", "b"]);
    }

    #[test]
    fn names_and_functions() {
        assert!((ev("A*exp(-x/tau)", &["x", "A", "tau"], &[2.0, 3.0, 2.0]) - 3.0 * (-1.0f64).exp()).abs() < 1e-15);
        assert_eq!(ev("`J (mA/cm2)` * V", &["J (mA/cm2)", "V"], &[2.0, 4.0]), 8.0);
        assert_eq!(ev("x > 1 && x < 3", &["x"], &[2.0]), 1.0);
        assert_eq!(ev("if(x > 1, 10, 20)", &["x"], &[0.0]), 20.0);
        assert!((ev("2*pi", &[], &[]) - std::f64::consts::TAU).abs() < 1e-15);
        // A variable named `e` wins over the constant.
        assert_eq!(ev("e*2", &["e"], &[5.0]), 10.0);
    }

    #[test]
    fn errors_point_at_the_problem() {
        let e = Expr::compile("a*tua", &["a".into(), "tau".into()]).unwrap_err();
        assert!(e.hint.unwrap().contains("did you mean 'tau'"));
        assert!(Expr::compile("sin(1,2)", &[]).is_err());
        assert!(Expr::compile("1 +", &[]).is_err());
        assert!(Expr::compile("foo(1)", &[]).is_err());
    }

    #[test]
    fn free_names_skip_constants() {
        let n = Expr::free_names("y0 + A*exp(-x/tau) + pi").unwrap();
        assert_eq!(n, vec!["y0", "A", "x", "tau"]);
    }
}
