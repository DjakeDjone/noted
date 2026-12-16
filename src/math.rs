//! `$…$` math, shown as Unicode text: `\alpha^2 \le \frac{x}{2}` becomes `α² ≤ x/2`.
// shortcut: no real typesetting (stacked fractions, big operators with limits, matrices); swap in a TeX
// layout engine if notes need more than inline formulas.

/// Turns TeX math into plain Unicode, as near as text gets.
pub fn unicode(tex: &str) -> String {
    let mut out = String::new();
    let mut chars = tex.chars().peekable();
    convert(&mut chars, &mut out, false);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// Converts until the end, or until the `}` that closes a group when `group` is set.
fn convert(chars: &mut Chars, out: &mut String, group: bool) {
    while let Some(c) = chars.next() {
        match c {
            '}' if group => return,
            '{' => convert(chars, out, true),
            '^' | '_' => {
                let mut arg = String::new();
                argument(chars, &mut arg);
                let map = if c == '^' { SUPERSCRIPTS } else { SUBSCRIPTS };
                let small: Option<String> = arg.chars().map(|c| lookup(map, c)).collect();
                match small {
                    _ if arg.is_empty() => out.push(c),
                    Some(small) => out.push_str(&small),
                    None if arg.chars().count() == 1 => out.extend([c].into_iter().chain(arg.chars())),
                    None => out.push_str(&format!("{c}({arg})")),
                }
            }
            '\\' => command(chars, out),
            '~' => out.push(' '),
            c => out.push(c),
        }
    }
}

/// One argument: a group, a command or a single character.
fn argument(chars: &mut Chars, out: &mut String) {
    while chars.next_if(|c| *c == ' ').is_some() {}
    match chars.next() {
        Some('{') => convert(chars, out, true),
        Some('\\') => command(chars, out),
        Some(c) => out.push(c),
        None => {}
    }
}

fn command(chars: &mut Chars, out: &mut String) {
    let mut name = String::new();
    while let Some(c) = chars.next_if(char::is_ascii_alphabetic) {
        name.push(c);
    }
    if name.is_empty() {
        // `\{`, `\,`, `\\` and the like.
        match chars.next() {
            Some(',' | ';' | ':' | ' ') => out.push(' '),
            Some('\\') => out.push_str("  "),
            Some('!') | None => {}
            Some(c) => out.push(c),
        }
        return;
    }
    let mut arg = || {
        let mut arg = String::new();
        argument(chars, &mut arg);
        arg
    };
    let wrap = |text: String| if text.chars().count() > 1 { format!("({text})") } else { text };
    match name.as_str() {
        "frac" | "dfrac" | "tfrac" => {
            let (top, bottom) = (arg(), arg());
            out.push_str(&format!("{}/{}", wrap(top), wrap(bottom)));
        }
        "sqrt" => {
            let inner = arg();
            out.push('√');
            out.push_str(&wrap(inner));
        }
        "mathbb" => {
            let inner = arg();
            out.extend(inner.chars().map(|c| lookup(DOUBLE_STRUCK, c).unwrap_or(c)));
        }
        "text" | "mathrm" | "mathbf" | "mathit" | "mathsf" | "mathtt" | "mathcal" | "operatorname" | "textbf" | "textit" | "boldsymbol" => {
            let inner = arg();
            out.push_str(&inner);
        }
        "left" | "right" | "big" | "Big" | "bigg" | "Bigg" | "displaystyle" | "limits" => {}
        "quad" | "qquad" => out.push_str("  "),
        name => match COMMANDS.iter().find(|(command, _)| *command == name) {
            Some((_, symbol)) => out.push_str(symbol),
            None if FUNCTIONS.contains(&name) => {
                out.push_str(name);
                out.push(' ');
            }
            None => {
                out.push('\\');
                out.push_str(name);
            }
        },
    }
}

fn lookup(map: &[(char, char)], c: char) -> Option<char> {
    map.iter().find(|(from, _)| *from == c).map(|(_, to)| *to)
}

const FUNCTIONS: &[&str] = &["sin", "cos", "tan", "cot", "sec", "csc", "log", "ln", "exp", "lim", "max", "min", "sup", "inf", "det", "gcd", "arg", "deg", "dim", "ker", "mod", "arcsin", "arccos", "arctan", "sinh", "cosh", "tanh"];

const COMMANDS: &[(&str, &str)] = &[
    ("alpha", "α"), ("beta", "β"), ("gamma", "γ"), ("delta", "δ"), ("epsilon", "ε"), ("varepsilon", "ε"),
    ("zeta", "ζ"), ("eta", "η"), ("theta", "θ"), ("vartheta", "ϑ"), ("iota", "ι"), ("kappa", "κ"),
    ("lambda", "λ"), ("mu", "μ"), ("nu", "ν"), ("xi", "ξ"), ("pi", "π"), ("varpi", "ϖ"), ("rho", "ρ"),
    ("varrho", "ϱ"), ("sigma", "σ"), ("varsigma", "ς"), ("tau", "τ"), ("upsilon", "υ"), ("phi", "φ"),
    ("varphi", "φ"), ("chi", "χ"), ("psi", "ψ"), ("omega", "ω"), ("Gamma", "Γ"), ("Delta", "Δ"),
    ("Theta", "Θ"), ("Lambda", "Λ"), ("Xi", "Ξ"), ("Pi", "Π"), ("Sigma", "Σ"), ("Upsilon", "Υ"),
    ("Phi", "Φ"), ("Psi", "Ψ"), ("Omega", "Ω"),
    ("cdot", "·"), ("times", "×"), ("div", "÷"), ("pm", "±"), ("mp", "∓"), ("ast", "∗"), ("star", "⋆"),
    ("circ", "∘"), ("bullet", "•"), ("oplus", "⊕"), ("otimes", "⊗"),
    ("le", "≤"), ("leq", "≤"), ("ge", "≥"), ("geq", "≥"), ("ne", "≠"), ("neq", "≠"), ("approx", "≈"),
    ("equiv", "≡"), ("sim", "∼"), ("simeq", "≃"), ("cong", "≅"), ("propto", "∝"), ("ll", "≪"), ("gg", "≫"),
    ("in", "∈"), ("notin", "∉"), ("ni", "∋"), ("subset", "⊂"), ("subseteq", "⊆"), ("supset", "⊃"),
    ("supseteq", "⊇"), ("cup", "∪"), ("cap", "∩"), ("setminus", "∖"), ("emptyset", "∅"), ("varnothing", "∅"),
    ("forall", "∀"), ("exists", "∃"), ("nexists", "∄"), ("neg", "¬"), ("lnot", "¬"), ("land", "∧"),
    ("wedge", "∧"), ("lor", "∨"), ("vee", "∨"), ("top", "⊤"), ("bot", "⊥"), ("perp", "⊥"), ("parallel", "∥"),
    ("to", "→"), ("rightarrow", "→"), ("leftarrow", "←"), ("gets", "←"), ("leftrightarrow", "↔"),
    ("Rightarrow", "⇒"), ("implies", "⇒"), ("Leftarrow", "⇐"), ("Leftrightarrow", "⇔"), ("iff", "⇔"),
    ("mapsto", "↦"), ("uparrow", "↑"), ("downarrow", "↓"),
    ("infty", "∞"), ("partial", "∂"), ("nabla", "∇"), ("sum", "∑"), ("prod", "∏"), ("coprod", "∐"),
    ("int", "∫"), ("iint", "∬"), ("iiint", "∭"), ("oint", "∮"), ("angle", "∠"), ("triangle", "△"),
    ("ldots", "…"), ("dots", "…"), ("cdots", "⋯"), ("vdots", "⋮"), ("ddots", "⋱"), ("prime", "′"),
    ("hbar", "ℏ"), ("ell", "ℓ"), ("Re", "ℜ"), ("Im", "ℑ"), ("aleph", "ℵ"), ("degree", "°"),
    ("langle", "⟨"), ("rangle", "⟩"), ("lfloor", "⌊"), ("rfloor", "⌋"), ("lceil", "⌈"), ("rceil", "⌉"),
    ("vert", "|"), ("mid", "∣"), ("Vert", "‖"), ("lbrace", "{"), ("rbrace", "}"), ("backslash", "\\"),
    ("percent", "%"),
];

const SUPERSCRIPTS: &[(char, char)] = &[
    ('0', '⁰'), ('1', '¹'), ('2', '²'), ('3', '³'), ('4', '⁴'), ('5', '⁵'), ('6', '⁶'), ('7', '⁷'), ('8', '⁸'),
    ('9', '⁹'), ('+', '⁺'), ('-', '⁻'), ('=', '⁼'), ('(', '⁽'), (')', '⁾'), ('a', 'ᵃ'), ('b', 'ᵇ'), ('c', 'ᶜ'),
    ('d', 'ᵈ'), ('e', 'ᵉ'), ('f', 'ᶠ'), ('g', 'ᵍ'), ('h', 'ʰ'), ('i', 'ⁱ'), ('j', 'ʲ'), ('k', 'ᵏ'), ('l', 'ˡ'),
    ('m', 'ᵐ'), ('n', 'ⁿ'), ('o', 'ᵒ'), ('p', 'ᵖ'), ('r', 'ʳ'), ('s', 'ˢ'), ('t', 'ᵗ'), ('u', 'ᵘ'), ('v', 'ᵛ'),
    ('w', 'ʷ'), ('x', 'ˣ'), ('y', 'ʸ'), ('z', 'ᶻ'), ('T', 'ᵀ'), ('′', '′'), ('∗', '*'), ('*', '*'),
];

const SUBSCRIPTS: &[(char, char)] = &[
    ('0', '₀'), ('1', '₁'), ('2', '₂'), ('3', '₃'), ('4', '₄'), ('5', '₅'), ('6', '₆'), ('7', '₇'), ('8', '₈'),
    ('9', '₉'), ('+', '₊'), ('-', '₋'), ('=', '₌'), ('(', '₍'), (')', '₎'), ('a', 'ₐ'), ('e', 'ₑ'), ('h', 'ₕ'),
    ('i', 'ᵢ'), ('j', 'ⱼ'), ('k', 'ₖ'), ('l', 'ₗ'), ('m', 'ₘ'), ('n', 'ₙ'), ('o', 'ₒ'), ('p', 'ₚ'), ('r', 'ᵣ'),
    ('s', 'ₛ'), ('t', 'ₜ'), ('u', 'ᵤ'), ('v', 'ᵥ'), ('x', 'ₓ'),
];

const DOUBLE_STRUCK: &[(char, char)] =
    &[('N', 'ℕ'), ('Z', 'ℤ'), ('Q', 'ℚ'), ('R', 'ℝ'), ('C', 'ℂ'), ('P', 'ℙ'), ('H', 'ℍ'), ('E', '𝔼'), ('1', '𝟙')];

#[cfg(test)]
mod tests {
    use super::unicode;

    #[test]
    fn common_math_reads_as_text() {
        assert_eq!(unicode(r"\alpha^2 + \beta_{10} \le \frac{x}{2}"), "α² + β₁₀ ≤ x/2");
        assert_eq!(unicode(r"\frac{a+b}{c} = \sqrt{x^{n+1}}"), "(a+b)/c = √(xⁿ⁺¹)");
        assert_eq!(unicode(r"x \in \mathbb{R}, \sum_{i=1}^n i"), "x ∈ ℝ, ∑ᵢ₌₁ⁿ i");
        assert_eq!(unicode(r"\sin x \cdot e^{i\pi}"), "sin x · e^(iπ)");
        assert_eq!(unicode(r"\text{if } x_q \unknown"), "if x_q \\unknown");
        assert_eq!(unicode(r"\left( a \right)"), "( a )");
        assert_eq!(unicode("E = mc^2"), "E = mc²");
        assert_eq!(unicode(r"\{1\}"), "{1}");
        assert_eq!(unicode(r"x^"), "x^");
        assert_eq!(unicode(r"\frac{a"), "a/");
    }
}
