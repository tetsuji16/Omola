//! A small HTML subset parser for Modelica `Documentation(info=...)` strings.
//!
//! It produces block-level structure (paragraphs, headings, lists, tables, images,
//! preformatted text) with styled inline runs. It is deliberately forgiving: unknown tags
//! are dropped but their text is kept, unclosed tags are closed at the end, and scripts or
//! styles are discarded. No network or script execution ever happens here.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub code: bool,
    pub sup: bool,
    pub sub: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text {
        text: String,
        style: Style,
        link: Option<String>,
    },
    LineBreak,
    Image(ImageRef),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImageRef {
    pub src: String,
    pub alt: String,
    /// The authored enclosing anchor, separate from the image source URI.
    pub link: Option<String>,
    pub width: Option<f32>,
    pub height: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Vec<Inline>),
    Heading(u8, Vec<Inline>),
    List {
        ordered: bool,
        items: Vec<Vec<Block>>,
    },
    Table(Vec<Vec<TableCell>>),
    Preformatted {
        text: String,
        link: Option<String>,
    },
    Rule,
    Quote(Vec<Block>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TableCell {
    pub header: bool,
    pub blocks: Vec<Block>,
}

// HTML collapsible whitespace is deliberately narrower than Unicode whitespace.
// NBSP, ideographic space, and other typographic spaces are authored content.
fn html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// Parse an HTML fragment (with or without `<html>`/`<body>`) into blocks.
pub fn parse(html: &str) -> Vec<Block> {
    // HTML input normalizes raw CRLF and CR to LF before tokenization.
    // Do this before entity decoding, so an explicit &#13; remains a CR.
    // The source viewer still receives the original annotation string.
    let normalized;
    let html = if html.contains('\r') {
        normalized = html.replace("\r\n", "\n").replace('\r', "\n");
        normalized.as_str()
    } else {
        html
    };
    let tokens = tokenize(html);
    let mut parser = Parser {
        tokens,
        pos: 0,
        anchors: Vec::new(),
        next_anchor_id: 0,
        block_scope: 0,
    };
    parser.blocks_until(&[])
}

/// Plain text of blocks (for search and copying).
#[cfg_attr(not(test), allow(dead_code))]
pub fn plain_text(blocks: &[Block]) -> String {
    let mut out = String::new();
    for block in blocks {
        match block {
            Block::Paragraph(inl) | Block::Heading(_, inl) => {
                inline_text(inl, &mut out);
                out.push('\n');
            }
            Block::List { items, .. } => {
                for item in items {
                    out.push_str("- ");
                    out.push_str(&plain_text(item));
                }
            }
            Block::Table(rows) => {
                for row in rows {
                    let cells: Vec<String> = row
                        .iter()
                        .map(|c| {
                            let mut content = plain_text(&c.blocks);
                            // Each nonempty block contributes a structural
                            // terminal LF. Remove only one for the cell
                            // separator; authored preformatted text stays.
                            if content.ends_with('\n') {
                                content.pop();
                            }
                            content
                        })
                        .collect();
                    out.push_str(&cells.join("\t"));
                    out.push('\n');
                }
            }
            Block::Preformatted { text, .. } => {
                out.push_str(text);
                out.push('\n');
            }
            Block::Rule => out.push_str("----\n"),
            Block::Quote(inner) => out.push_str(&plain_text(inner)),
        }
    }
    out
}

#[cfg_attr(not(test), allow(dead_code))]
fn inline_text(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text { text, .. } => out.push_str(text),
            Inline::LineBreak => out.push('\n'),
            Inline::Image(img) => out.push_str(&img.alt),
        }
    }
}

// ---------------------------------------------------------------------------------------
// Tokenizer

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Open {
        name: String,
        attrs: Vec<(String, String)>,
        self_closing: bool,
    },
    Close(String),
    Text(String),
}

fn tokenize(html: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let bytes = html.as_bytes();
    let mut i = 0;
    let mut text_start = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // Comments and doctype.
        if html[i..].starts_with("<!--") {
            push_text(&mut out, &html[text_start..i]);
            i = html[i..]
                .find("-->")
                .map(|e| i + e + 3)
                .unwrap_or(bytes.len());
            text_start = i;
            continue;
        }
        if html[i..].starts_with("<!") || html[i..].starts_with("<?") {
            push_text(&mut out, &html[text_start..i]);
            i = html[i..]
                .find('>')
                .map(|e| i + e + 1)
                .unwrap_or(bytes.len());
            text_start = i;
            continue;
        }
        let next = bytes.get(i + 1).copied().unwrap_or(b' ');
        if !(next.is_ascii_alphabetic() || next == b'/') {
            i += 1; // a literal '<'
            continue;
        }
        let Some(end) = find_tag_end(html, i) else {
            break;
        };
        push_text(&mut out, &html[text_start..i]);
        let inner = &html[i + 1..end];
        if let Some(name) = inner.strip_prefix('/') {
            out.push(Token::Close(tag_name(name)));
        } else {
            let name = tag_name(inner);
            let (attrs, self_closing) = parse_attrs(&inner[name.len().min(inner.len())..]);
            // Drop the content of script/style entirely.
            if name == "script" || name == "style" {
                let close = format!("</{name}");
                let lower = html[end..].to_ascii_lowercase();
                let skip = lower.find(&close).map(|e| end + e).unwrap_or(bytes.len());
                i = html[skip..]
                    .find('>')
                    .map(|e| skip + e + 1)
                    .unwrap_or(bytes.len());
                text_start = i;
                continue;
            }
            out.push(Token::Open {
                name,
                attrs,
                self_closing,
            });
        }
        i = end + 1;
        text_start = i;
    }
    push_text(&mut out, &html[text_start.min(html.len())..]);
    out
}

fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (offset, b) in html.as_bytes()[start..].iter().enumerate() {
        match (quote, *b) {
            (Some(q), c) if c == q => quote = None,
            (None, b'"' | b'\'') => quote = Some(*b),
            (None, b'>') => return Some(start + offset),
            _ => {}
        }
    }
    None
}

fn tag_name(s: &str) -> String {
    s.trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn parse_attrs(s: &str) -> (Vec<(String, String)>, bool) {
    let mut out = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i == chars.len() {
            break;
        }
        // A standalone slash may close the tag here, but a slash consumed in an
        // unquoted attribute value belongs to that value (e.g. href=https://host/).
        if chars[i] == '/' {
            if chars[i + 1..].iter().all(|c| c.is_whitespace()) {
                return (out, true);
            }
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !chars[i].is_whitespace() && !matches!(chars[i], '=' | '/') {
            i += 1;
        }
        let name: String = chars[start..i]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < chars.len() && chars[i] == '=' {
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
                let q = chars[i];
                i += 1;
                let vs = i;
                while i < chars.len() && chars[i] != q {
                    i += 1;
                }
                value = chars[vs..i].iter().collect();
                i += 1;
            } else {
                let vs = i;
                while i < chars.len() && !chars[i].is_whitespace() {
                    i += 1;
                }
                value = chars[vs..i].iter().collect();
            }
        }
        if !name.is_empty() {
            out.push((name, decode_entities(&value)));
        } else {
            i += 1;
        }
    }
    (out, false)
}

fn push_text(out: &mut Vec<Token>, raw: &str) {
    if !raw.is_empty() {
        out.push(Token::Text(decode_entities(raw)));
    }
}

/// Decode named and numeric character references.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        // Scan only for the ASCII delimiter within the existing byte limit.
        // Cutting the UTF-8 string at byte 12 can split a localized character.
        let semi = tail
            .as_bytes()
            .iter()
            .take(12)
            .position(|&byte| byte == b';');
        if let Some(semi) = semi {
            let name = &tail[1..semi];
            if let Some(c) = entity(name) {
                out.push_str(&c);
                rest = &tail[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<String> {
    if let Some(num) = name.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix(['x', 'X']) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse().ok()?
        };
        return char::from_u32(code).map(String::from);
    }
    let c = match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" | "#39" => "'",
        "nbsp" => "\u{a0}",
        "reg" => "®",
        "copy" => "©",
        "trade" => "™",
        "deg" => "°",
        "micro" => "µ",
        "middot" => "·",
        "times" => "×",
        "divide" => "÷",
        "plusmn" => "±",
        "minus" => "−",
        "ndash" => "–",
        "mdash" => "—",
        "hellip" => "…",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "bull" => "•",
        "rarr" => "→",
        "larr" => "←",
        "harr" => "↔",
        "uarr" => "↑",
        "darr" => "↓",
        "rArr" => "⇒",
        "le" => "≤",
        "ge" => "≥",
        "ne" => "≠",
        "asymp" => "≈",
        "infin" => "∞",
        "sum" => "∑",
        "int" => "∫",
        "part" => "∂",
        "radic" => "√",
        "sup2" => "²",
        "sup3" => "³",
        "frac12" => "½",
        "auml" => "ä",
        "ouml" => "ö",
        "uuml" => "ü",
        "Auml" => "Ä",
        "Ouml" => "Ö",
        "Uuml" => "Ü",
        "szlig" => "ß",
        "eacute" => "é",
        "egrave" => "è",
        "aacute" => "á",
        "agrave" => "à",
        "ccedil" => "ç",
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "Delta" => "Δ",
        "epsilon" => "ε",
        "eta" => "η",
        "theta" => "θ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "phi" => "φ",
        "omega" => "ω",
        "Omega" => "Ω",
        _ => return None,
    };
    Some(c.to_owned())
}

// ---------------------------------------------------------------------------------------
// Parser

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// Anchors belong to the token stream, not the paragraph being built.
    /// Child block parsers inherit them; locally unclosed anchors are
    /// discarded when the child exits, preventing malformed scope leakage.
    anchors: Vec<Anchor>,
    next_anchor_id: usize,
    block_scope: usize,
}

struct Anchor {
    id: usize,
    href: Option<String>,
    scope: usize,
}

const BLOCK_TAGS: &[&str] = &[
    "p",
    "div",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "ul",
    "ol",
    "li",
    "table",
    "tr",
    "td",
    "th",
    "pre",
    "hr",
    "blockquote",
    "dl",
    "dt",
    "dd",
    "center",
    "body",
    "html",
    "head",
    "thead",
    "tbody",
    "tfoot",
    "caption",
    "title",
];

fn is_block(name: &str) -> bool {
    BLOCK_TAGS.contains(&name)
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn anchor(&self) -> Option<&str> {
        self.anchors
            .last()
            .and_then(|anchor| anchor.href.as_deref())
    }

    fn open_anchor(&mut self, attrs: &[(String, String)], self_closing: bool) -> Option<usize> {
        if self_closing {
            return None;
        }
        let href = attrs
            .iter()
            .find(|(name, _)| name == "href")
            .map(|(_, value)| value.clone())
            .or_else(|| self.anchor().map(str::to_owned));
        let id = self.next_anchor_id;
        self.next_anchor_id += 1;
        self.anchors.push(Anchor {
            id,
            href,
            scope: self.block_scope,
        });
        Some(id)
    }

    fn remove_anchors(&mut self, ids: &[usize]) {
        self.anchors.retain(|anchor| !ids.contains(&anchor.id));
    }

    /// Parse blocks until a closing tag in `stop` (not consumed) or the end.
    fn blocks_until(&mut self, stop: &[&str]) -> Vec<Block> {
        self.block_scope += 1;
        let scope = self.block_scope;
        let mut blocks = Vec::new();
        let mut inline = InlineBuilder::default();
        while let Some(token) = self.peek().cloned() {
            match token {
                Token::Close(name) if stop.contains(&name.as_str()) => break,
                // A new list item / cell / row closes the current one implicitly.
                Token::Open { ref name, .. }
                    if stop.contains(&"li") && name == "li"
                        || stop.contains(&"td")
                            && (name == "td" || name == "th" || name == "tr")
                        || stop.contains(&"tr") && name == "tr"
                        || stop.contains(&"dd") && (name == "dt" || name == "dd") =>
                {
                    break;
                }
                Token::Text(text) => {
                    self.pos += 1;
                    inline.text(&text, self.anchor());
                }
                Token::Open {
                    name,
                    attrs,
                    self_closing,
                } => {
                    self.pos += 1;
                    match name.as_str() {
                        "br" => inline.line_break(),
                        "img" => inline.image(image_ref(&attrs), self.anchor()),
                        "a" => {
                            let id = self.open_anchor(&attrs, self_closing);
                            inline.open_inline(&name, self_closing, id);
                        }
                        "hr" => {
                            inline.flush(&mut blocks);
                            blocks.push(Block::Rule);
                        }
                        "head" | "title" if !self_closing => {
                            self.skip_until(&name);
                        }
                        "p" | "div" | "center" | "body" | "html" | "dt" | "dd" | "caption" => {
                            inline.flush(&mut blocks);
                            if !self_closing {
                                let inner = self.blocks_until(&[name.as_str()]);
                                self.consume_close(&name);
                                blocks.extend(inner);
                            }
                        }
                        "dl" | "thead" | "tbody" | "tfoot" => {
                            inline.flush(&mut blocks);
                            let inner = self.blocks_until(&[name.as_str()]);
                            self.consume_close(&name);
                            blocks.extend(inner);
                        }
                        "blockquote" => {
                            inline.flush(&mut blocks);
                            let inner = self.blocks_until(&["blockquote"]);
                            self.consume_close("blockquote");
                            blocks.push(Block::Quote(inner));
                        }
                        h if h.len() == 2
                            && h.starts_with('h')
                            && h.as_bytes()[1].is_ascii_digit() =>
                        {
                            inline.flush(&mut blocks);
                            let level = h.as_bytes()[1] - b'0';
                            let inner = self.blocks_until(&[h]);
                            self.consume_close(h);
                            let mut inlines = Vec::new();
                            for block in inner {
                                if let Block::Paragraph(mut i) = block {
                                    inlines.append(&mut i);
                                }
                            }
                            blocks.push(Block::Heading(level.clamp(1, 6), inlines));
                        }
                        "ul" | "ol" | "menu" | "dir" => {
                            inline.flush(&mut blocks);
                            let items = self.list_items(&name);
                            blocks.push(Block::List {
                                ordered: name == "ol",
                                items,
                            });
                        }
                        "li" => {
                            // A stray <li> outside a list: treat as a one-item list.
                            inline.flush(&mut blocks);
                            let item = self.blocks_until(&["li", "ul", "ol"]);
                            self.consume_close("li");
                            blocks.push(Block::List {
                                ordered: false,
                                items: vec![item],
                            });
                        }
                        "table" => {
                            inline.flush(&mut blocks);
                            let rows = self.table_rows();
                            if !rows.is_empty() {
                                blocks.push(Block::Table(rows));
                            }
                        }
                        "pre" => {
                            inline.flush(&mut blocks);
                            let text = self.raw_text_until("pre");
                            let text = text.strip_prefix('\n').unwrap_or(&text);
                            // The initial LF is the existing HTML preamble convention;
                            // all remaining characters are authored preformatted text.
                            blocks.push(Block::Preformatted {
                                text: text.to_owned(),
                                link: self.anchor().map(str::to_owned),
                            });
                        }
                        "tr" | "td" | "th" => {
                            // Table parts outside a table: keep their text.
                        }
                        other => inline.open_inline(other, self_closing, None),
                    }
                }
                Token::Close(name) => {
                    self.pos += 1;
                    if name == "a" {
                        // An explicit close consumes the currently active
                        // anchor, whether local or inherited. A stale local
                        // style frame may remain when a child closed its
                        // anchor; it must never consume another active href.
                        if let Some(anchor) = self.anchors.pop() {
                            let removed = inline.close_anchor(anchor.id);
                            self.remove_anchors(&removed);
                        }
                    } else if !is_block(&name) {
                        // Preserve the forgiving local style stack's
                        // truncation semantics, but remove exact anchor IDs
                        // rather than a depth/count that could target an outer link.
                        let removed = inline.close_inline(&name);
                        self.remove_anchors(&removed);
                    } else if name == "p" || name == "div" {
                        inline.flush(&mut blocks);
                    }
                }
            }
        }
        inline.flush(&mut blocks);
        // Do not let an unclosed anchor introduced within this block escape
        // into its siblings. An explicitly closed inherited anchor stays
        // closed, even if the input has malformed crossing tags.
        self.anchors.retain(|anchor| anchor.scope < scope);
        self.block_scope -= 1;
        blocks
    }

    fn consume_close(&mut self, name: &str) {
        if matches!(self.peek(), Some(Token::Close(n)) if n == name) {
            self.pos += 1;
        }
    }

    fn skip_until(&mut self, name: &str) {
        while let Some(token) = self.peek() {
            let done = matches!(token, Token::Close(n) if n == name);
            self.pos += 1;
            if done {
                break;
            }
        }
    }

    fn list_items(&mut self, list: &str) -> Vec<Vec<Block>> {
        let mut items = Vec::new();
        while let Some(token) = self.peek().cloned() {
            match token {
                Token::Close(name) if name == list => {
                    self.pos += 1;
                    break;
                }
                Token::Open { name, .. } if name == "li" => {
                    self.pos += 1;
                    let item = self.blocks_until(&["li", list]);
                    self.consume_close("li");
                    items.push(item);
                }
                Token::Text(t) if t.chars().all(html_space) => self.pos += 1,
                _ => {
                    // Content directly inside <ul>: make it an item.
                    let item = self.blocks_until(&["li", list]);
                    if item.is_empty() {
                        self.pos += 1;
                    } else {
                        items.push(item);
                    }
                }
            }
        }
        items
    }

    fn table_rows(&mut self) -> Vec<Vec<TableCell>> {
        let mut rows = Vec::new();
        while let Some(token) = self.peek().cloned() {
            match token {
                Token::Close(name) if name == "table" => {
                    self.pos += 1;
                    break;
                }
                Token::Open { name, .. } if name == "tr" => {
                    self.pos += 1;
                    let mut cells = Vec::new();
                    while let Some(t) = self.peek().cloned() {
                        match t {
                            Token::Open { name, .. } if name == "td" || name == "th" => {
                                self.pos += 1;
                                let blocks = self.blocks_until(&["td", "th", "tr", "table"]);
                                self.consume_close(&name);
                                cells.push(TableCell {
                                    header: name == "th",
                                    blocks,
                                });
                            }
                            Token::Close(n) if n == "tr" => {
                                self.pos += 1;
                                break;
                            }
                            Token::Open { name, .. } if name == "tr" => break,
                            Token::Close(n) if n == "table" => break,
                            _ => self.pos += 1,
                        }
                    }
                    rows.push(cells);
                }
                Token::Open { name, .. } if name == "td" || name == "th" => {
                    // Cells without <tr>.
                    self.tokens.insert(
                        self.pos,
                        Token::Open {
                            name: "tr".into(),
                            attrs: vec![],
                            self_closing: false,
                        },
                    );
                }
                _ => self.pos += 1,
            }
        }
        rows
    }

    fn raw_text_until(&mut self, name: &str) -> String {
        let mut out = String::new();
        while let Some(token) = self.peek().cloned() {
            self.pos += 1;
            match token {
                Token::Close(n) if n == name => break,
                Token::Text(t) => out.push_str(&t),
                Token::Open { name: n, .. } if n == "br" => out.push('\n'),
                _ => {}
            }
        }
        out
    }
}

fn image_ref(attrs: &[(String, String)]) -> ImageRef {
    let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let px = |k: &str| get(k).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok());
    ImageRef {
        src: get("src").unwrap_or_default(),
        alt: get("alt").unwrap_or_default(),
        link: None,
        width: px("width"),
        height: px("height"),
    }
}

#[derive(Default)]
struct InlineBuilder {
    inlines: Vec<Inline>,
    stack: Vec<InlineFrame>,
}

struct InlineFrame {
    name: String,
    style: Style,
    anchor_id: Option<usize>,
}

impl InlineBuilder {
    fn current(&self) -> Style {
        self.stack
            .last()
            .map(|frame| frame.style)
            .unwrap_or_default()
    }

    fn text(&mut self, raw: &str, href: Option<&str>) {
        // Collapse whitespace like a browser (outside <pre>).
        let mut collapsed = String::with_capacity(raw.len());
        let mut last_space = self.ends_with_space();
        for c in raw.chars() {
            if html_space(c) {
                if !last_space {
                    collapsed.push(' ');
                }
                last_space = true;
            } else {
                collapsed.push(c);
                last_space = false;
            }
        }
        if collapsed.is_empty() {
            return;
        }
        let style = self.current();
        let link = href.map(str::to_owned);
        if let Some(Inline::Text {
            text,
            style: s,
            link: l,
        }) = self.inlines.last_mut()
        {
            if *s == style && *l == link {
                text.push_str(&collapsed);
                return;
            }
        }
        self.inlines.push(Inline::Text {
            text: collapsed,
            style,
            link,
        });
    }

    fn ends_with_space(&self) -> bool {
        match self.inlines.last() {
            None | Some(Inline::LineBreak) => true,
            Some(Inline::Text { text, .. }) => text.ends_with(' '),
            Some(Inline::Image(_)) => false,
        }
    }

    fn line_break(&mut self) {
        if let Some(Inline::Text { text, .. }) = self.inlines.last_mut() {
            let trimmed = text.trim_end_matches(html_space).len();
            text.truncate(trimmed);
        }
        self.inlines.push(Inline::LineBreak);
    }

    fn image(&mut self, mut img: ImageRef, href: Option<&str>) {
        img.link = href.map(str::to_owned);
        self.inlines.push(Inline::Image(img));
    }

    fn open_inline(&mut self, name: &str, self_closing: bool, anchor_id: Option<usize>) {
        if self_closing {
            return;
        }
        let mut style = self.current();
        match name {
            "b" | "strong" => style.bold = true,
            "i" | "em" | "cite" | "var" | "dfn" => style.italic = true,
            "u" | "ins" => style.underline = true,
            "code" | "tt" | "kbd" | "samp" => style.code = true,
            "sup" => style.sup = true,
            "sub" => style.sub = true,
            _ => {}
        }
        self.stack.push(InlineFrame {
            name: name.to_owned(),
            style,
            anchor_id,
        });
    }

    fn truncate_inline(&mut self, pos: usize) -> Vec<usize> {
        let ids = self.stack[pos..]
            .iter()
            .filter_map(|frame| frame.anchor_id)
            .collect();
        self.stack.truncate(pos);
        ids
    }

    fn close_inline(&mut self, name: &str) -> Vec<usize> {
        match self.stack.iter().rposition(|frame| frame.name == name) {
            Some(pos) => self.truncate_inline(pos),
            None => Vec::new(),
        }
    }

    fn close_anchor(&mut self, id: usize) -> Vec<usize> {
        match self
            .stack
            .iter()
            .rposition(|frame| frame.anchor_id == Some(id))
        {
            Some(pos) => self.truncate_inline(pos),
            None => Vec::new(),
        }
    }

    /// Emit the accumulated inline run as a paragraph (trimmed) if it has content.
    fn flush(&mut self, blocks: &mut Vec<Block>) {
        let mut inlines = std::mem::take(&mut self.inlines);
        while matches!(inlines.last(), Some(Inline::LineBreak)) {
            inlines.pop();
        }
        if let Some(Inline::Text { text, .. }) = inlines.first_mut() {
            *text = text.trim_start_matches(html_space).to_owned();
        }
        if let Some(Inline::Text { text, .. }) = inlines.last_mut() {
            *text = text.trim_end_matches(html_space).to_owned();
        }
        inlines.retain(|i| !matches!(i, Inline::Text { text, .. } if text.is_empty()));
        if !inlines.is_empty() {
            blocks.push(Block::Paragraph(inlines));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pre(text: String) -> Block {
        Block::Preformatted { text, link: None }
    }

    fn text(t: &str) -> Inline {
        Inline::Text {
            text: t.into(),
            style: Style::default(),
            link: None,
        }
    }

    fn anchor_runs(blocks: &[Block], out: &mut Vec<(String, Option<String>)>) {
        for block in blocks {
            match block {
                Block::Paragraph(inlines) | Block::Heading(_, inlines) => {
                    for inline in inlines {
                        match inline {
                            Inline::Text { text, link, .. } => {
                                if !text.trim().is_empty() {
                                    out.push((text.trim().to_owned(), link.clone()));
                                }
                            }
                            Inline::Image(img) => out.push((img.alt.clone(), img.link.clone())),
                            Inline::LineBreak => {}
                        }
                    }
                }
                Block::Preformatted { text, link } => out.push((text.clone(), link.clone())),
                Block::List { items, .. } => {
                    for item in items {
                        anchor_runs(item, out);
                    }
                }
                Block::Table(rows) => {
                    for row in rows {
                        for cell in row {
                            anchor_runs(&cell.blocks, out);
                        }
                    }
                }
                Block::Quote(inner) => anchor_runs(inner, out),
                Block::Rule => {}
            }
        }
    }

    #[test]
    fn outer_anchor_reaches_supported_block_descendants_and_ends_before_siblings() {
        let html = r#"<a href="modelica://Demo.First">
            <div><h2>Heading</h2><p>Paragraph<img src="modelica://Demo/Resources/one.png" alt="Image"></p></div>
            <blockquote><div>Quote</div></blockquote>
            <ul><li>List</li></ul>
            <table><tr><td>Cell</td></tr></table>
            <pre>
  exact  </pre></a>
            <div>Plain sibling<img src="modelica://Demo/Resources/plain.png" alt="Plain image"></div>
            <div><a href="modelica://Demo.Second"><strong>Second</strong></a></div>"#;
        let mut actual = Vec::new();
        anchor_runs(&parse(html), &mut actual);
        let expected = [
            ("Heading", Some("modelica://Demo.First")),
            ("Paragraph", Some("modelica://Demo.First")),
            ("Image", Some("modelica://Demo.First")),
            ("Quote", Some("modelica://Demo.First")),
            ("List", Some("modelica://Demo.First")),
            ("Cell", Some("modelica://Demo.First")),
            ("  exact  ", Some("modelica://Demo.First")),
            ("Plain sibling", None),
            ("Plain image", None),
            ("Second", Some("modelica://Demo.Second")),
        ]
        .into_iter()
        .map(|(text, link)| (text.to_owned(), link.map(str::to_owned)))
        .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }

    #[test]
    fn malformed_inline_ancestor_close_preserves_previous_unlinked_sibling() {
        let parsed = parse(r#"<p><strong><a href="first">Inside</strong>Outside</p>"#);
        let mut actual = Vec::new();
        anchor_runs(&parsed, &mut actual);
        assert_eq!(
            actual,
            [
                ("Inside".into(), Some("first".into())),
                ("Outside".into(), None),
            ]
        );
    }

    #[test]
    fn closing_stale_parent_anchor_frame_cannot_pop_live_outer_anchor() {
        let html = r#"<a href="outer"><strong><a href="inner"><div>Inside</a></div></strong>After</a><p>Outside</p>"#;
        let mut actual = Vec::new();
        anchor_runs(&parse(html), &mut actual);
        assert_eq!(
            actual,
            [
                ("Inside".into(), Some("inner".into())),
                ("After".into(), Some("outer".into())),
                ("Outside".into(), None),
            ]
        );
        // A later explicit close must target the live outer anchor, not
        // the inner frame that was already closed by the child.
        let html = r#"<a href="outer"><a href="inner"><div>Inside</a></div></a>Outside"#;
        let mut actual = Vec::new();
        anchor_runs(&parse(html), &mut actual);
        assert_eq!(
            actual,
            [
                ("Inside".into(), Some("inner".into())),
                ("Outside".into(), None),
            ]
        );
    }

    #[test]
    fn unclosed_child_anchor_does_not_leak_across_block_or_restore_closed_outer_link() {
        // The forgiving parser is not an HTML5 tree repair engine. Preserve
        // its block lifetime for malformed inline markup, and never leak a
        // link introduced by an unclosed child into a later sibling.
        for (html, expected) in [
            (
                r#"<div><a href="first">Inside</div><p>Outside</p>"#,
                vec![("Inside", Some("first")), ("Outside", None)],
            ),
            (
                r#"<a href="outer"><div>Before</a><a href="local">Inside</div><p>Outside</p>"#,
                vec![
                    ("Before", Some("outer")),
                    ("Inside", Some("local")),
                    ("Outside", None),
                ],
            ),
            (
                r#"<a href="outer"><div>Before<a href="inner">Inside</div>After</a><p>Outside</p>"#,
                vec![
                    ("Before", Some("outer")),
                    ("Inside", Some("inner")),
                    ("After", Some("outer")),
                    ("Outside", None),
                ],
            ),
        ] {
            let mut actual = Vec::new();
            anchor_runs(&parse(html), &mut actual);
            assert_eq!(
                actual,
                expected
                    .into_iter()
                    .map(|(text, link)| (text.to_owned(), link.map(str::to_owned)))
                    .collect::<Vec<_>>(),
                "{html}"
            );
        }
    }

    #[test]
    fn anchors_are_preserved_on_images_without_leaking_to_adjacent_content() {
        let parsed = parse(
            r#"<p><a href="modelica://Demo.First"><strong><img src="modelica://Demo/Resources/a.png" alt="First" width="80" height="60"></strong></a>
            <img src="modelica://Demo/Resources/plain.png" alt="Plain">
            <a href="modelica://Demo.Second"><em><img src="modelica://Demo/Resources/b.png" alt="Second"></em></a></p>"#,
        );
        let Block::Paragraph(inlines) = &parsed[0] else {
            panic!("expected paragraph")
        };
        let images: Vec<_> = inlines
            .iter()
            .filter_map(|inline| match inline {
                Inline::Image(img) => Some(img),
                _ => None,
            })
            .collect();
        assert_eq!(images.len(), 3);
        assert_eq!(
            images
                .iter()
                .map(|img| img.link.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("modelica://Demo.First"),
                None,
                Some("modelica://Demo.Second")
            ]
        );
        assert_eq!(images[0].src, "modelica://Demo/Resources/a.png");
        assert_eq!(images[0].alt, "First");
        assert_eq!(
            (images[0].width, images[0].height),
            (Some(80.0), Some(60.0))
        );
        assert_eq!(plain_text(&parsed).trim(), "First Plain Second");
    }

    #[test]
    fn authored_unicode_spaces_survive_documentation_display() {
        assert_eq!(
            parse("<p>\u{a0}α\u{a0}</p>"),
            vec![Block::Paragraph(vec![text("\u{a0}α\u{a0}")])]
        );
        assert_eq!(
            parse("<p>&nbsp;α&nbsp;</p>"),
            vec![Block::Paragraph(vec![text("\u{a0}α\u{a0}")])]
        );
        assert_eq!(
            parse("<p>x&nbsp;<br>y</p>"),
            vec![Block::Paragraph(vec![
                text("x\u{a0}"),
                Inline::LineBreak,
                text("y")
            ])]
        );
        assert_eq!(
            parse("<p>　測定　値　</p>"),
            vec![Block::Paragraph(vec![text("　測定　値　")])]
        );
        assert_eq!(
            parse("<p><b>&nbsp;A&nbsp;</b><i>B&nbsp;</i></p>"),
            vec![Block::Paragraph(vec![
                Inline::Text {
                    text: "\u{a0}A\u{a0}".into(),
                    style: Style {
                        bold: true,
                        ..Style::default()
                    },
                    link: None
                },
                Inline::Text {
                    text: "B\u{a0}".into(),
                    style: Style {
                        italic: true,
                        ..Style::default()
                    },
                    link: None
                }
            ])]
        );
        assert_eq!(
            parse("<p>&nbsp;</p><p>　</p>"),
            vec![
                Block::Paragraph(vec![text("\u{a0}")]),
                Block::Paragraph(vec![text("　")])
            ]
        );
        assert_eq!(
            parse("<ul>&nbsp;</ul>"),
            vec![Block::List {
                ordered: false,
                items: vec![vec![Block::Paragraph(vec![text("\u{a0}")])]]
            }]
        );
        let table = parse("<table><tr><td>&nbsp;V&nbsp;</td><td>　値　</td></tr></table>");
        assert_eq!(plain_text(&table), "\u{a0}V\u{a0}\t　値　\n");
        for spacing in ['\u{2002}', '\u{2003}', '\u{2009}', '\u{202f}'] {
            let authored = format!("{spacing}V{spacing}m{spacing}");
            assert_eq!(
                parse(&format!("<p>{authored}</p>")),
                vec![Block::Paragraph(vec![text(&authored)])]
            );
        }
    }

    #[test]
    fn preformatted_documentation_preserves_authored_trailing_space_and_lines() {
        assert_eq!(
            parse("<pre>\n  a  \n  b  \n\n</pre>"),
            vec![pre("  a  \n  b  \n\n".into())]
        );
        assert_eq!(
            parse("<pre><code>V&nbsp;\n　</code></pre>"),
            vec![pre("V\u{a0}\n　".into())]
        );
        assert_eq!(parse("<pre>\n\n  a</pre>"), vec![pre("\n  a".into())]);
    }

    #[test]
    fn table_plain_text_removes_only_the_structural_separator() {
        let table = parse(
            "<table><tr><td><pre>  x  \n\n</pre></td><td> y </td></tr><tr><td></td><td>z</td></tr></table>",
        );
        assert_eq!(plain_text(&table), "  x  \n\n\ty\n\tz\n");
        let nested = parse(
            "<table><tr><td><blockquote><pre>\tV  \n</pre></blockquote></td><td>&nbsp;M&nbsp;</td></tr></table>",
        );
        assert_eq!(plain_text(&nested), "\tV  \n\t\u{a0}M\u{a0}\n");
        let mixed = parse(
            "<table><tr><td><p>A</p><pre> B  </pre></td><td><p>C</p><p>D</p></td></tr></table>",
        );
        assert_eq!(plain_text(&mixed), "A\n B  \tC\nD\n");
    }

    #[test]
    fn preformatted_html_normalizes_raw_platform_newlines_before_parsing() {
        assert_eq!(
            parse("<pre>\r\n  a  \r\n\r\n</pre>"),
            vec![pre("  a  \n\n".into())]
        );
        assert_eq!(parse("<pre>\r\r  a\r</pre>"), vec![pre("\n  a\n".into())]);
        assert_eq!(parse("<pre>&#13;A&#13;</pre>"), vec![pre("\rA\r".into())]);
    }

    #[test]
    fn ordinary_html_formatting_whitespace_still_collapses_and_trims() {
        assert_eq!(
            parse("<p>  x\t\r\n\x0c  y  </p>"),
            vec![Block::Paragraph(vec![text("x y")])]
        );
        assert_eq!(
            parse("<p> x <br>  y </p>"),
            vec![Block::Paragraph(vec![
                text("x"),
                Inline::LineBreak,
                text("y")
            ])]
        );
        assert_eq!(parse("<p>  \n\t  </p>"), Vec::new());
        assert_eq!(
            parse("<ul> \n<li>x</li> \n<li>y</li> \n</ul>"),
            vec![Block::List {
                ordered: false,
                items: vec![
                    vec![Block::Paragraph(vec![text("x")])],
                    vec![Block::Paragraph(vec![text("y")])]
                ]
            }]
        );
    }

    #[test]
    fn paragraphs_entities_and_bold() {
        let blocks =
            parse("<html><p>a &lt; b &reg;</p>\n<p>The <strong>Modelica</strong> lib</p></html>");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0], Block::Paragraph(vec![text("a < b ®")]));
        let Block::Paragraph(inl) = &blocks[1] else {
            panic!()
        };
        assert_eq!(inl.len(), 3);
        assert!(
            matches!(&inl[1], Inline::Text { text, style, .. } if text == "Modelica" && style.bold)
        );
    }

    #[test]
    fn links_lists_and_images() {
        let blocks = parse(
            "<div><img src=\"modelica://Modelica/a.svg\" width=\"250\"></div><ul><li> <a href=\"modelica://M.U\">Overview</a> text</li><li>two</ul>",
        );
        assert_eq!(
            blocks[0],
            Block::Paragraph(vec![Inline::Image(ImageRef {
                src: "modelica://Modelica/a.svg".into(),
                alt: String::new(),
                link: None,
                width: Some(250.0),
                height: None
            })])
        );
        let Block::List { ordered, items } = &blocks[1] else {
            panic!("{blocks:?}")
        };
        assert!(!ordered);
        assert_eq!(items.len(), 2);
        let Block::Paragraph(first) = &items[0][0] else {
            panic!()
        };
        assert!(
            matches!(&first[0], Inline::Text { text, link: Some(l), .. } if text == "Overview" && l == "modelica://M.U")
        );
        assert_eq!(first[1], text(" text"));
        assert_eq!(items[1], vec![Block::Paragraph(vec![text("two")])]);
    }

    #[test]
    fn line_breaks_pre_headings_tables() {
        let blocks = parse(
            "<h4>Title</h4><p>x<br>\ny</p><pre>\n  a\n  b</pre><table><tr><th>N</th><td>D</td></tr><tr><td>1<td>2</tr></table>",
        );
        assert_eq!(blocks[0], Block::Heading(4, vec![text("Title")]));
        assert_eq!(
            blocks[1],
            Block::Paragraph(vec![text("x"), Inline::LineBreak, text("y")])
        );
        assert_eq!(blocks[2], pre("  a\n  b".into()));
        let Block::Table(rows) = &blocks[3] else {
            panic!()
        };
        assert_eq!(rows.len(), 2);
        assert!(rows[0][0].header);
        assert_eq!(rows[1].len(), 2);
    }

    #[test]
    fn scripts_comments_and_broken_markup_are_safe() {
        let blocks = parse("<script>alert(1)</script><!-- c -->ok <b>bold <p>after");
        let txt = plain_text(&blocks);
        assert!(txt.contains("ok"));
        assert!(txt.contains("after"));
        assert!(!txt.contains("alert"));
        let _ = parse("<");
        let _ = parse("<a href=\"x");
        let _ = parse("a < b and c > d");
        assert_eq!(plain_text(&parse("a < b")).trim(), "a < b");
    }

    #[test]
    fn decodes_numeric_entities() {
        assert_eq!(decode_entities("&#169; &#x3A9; &bogus; &"), "© Ω &bogus; &");
    }
}

#[cfg(test)]
mod unicode_entity_regression {
    use super::*;

    #[test]
    fn literal_ampersands_before_unicode_never_cut_a_character() {
        for unicode in ['é', 'あ', '😀'] {
            for prefix in 0..12 {
                let input = format!("&{}{unicode}{unicode}{unicode}&amp;", "a".repeat(prefix));
                let expected = format!("&{}{unicode}{unicode}{unicode}&", "a".repeat(prefix));
                assert_eq!(decode_entities(&input), expected, "{input:?}");
            }
        }
        assert_eq!(decode_entities("測定&日本語あ"), "測定&日本語あ");
        assert_eq!(
            decode_entities("&abcdefghijklmnop; &日本語; &amp;"),
            "&abcdefghijklmnop; &日本語; &"
        );
        assert_eq!(
            decode_entities("A &amp; B &#x1F600; &unknown; &日本語あ &lt;"),
            "A & B 😀 &unknown; &日本語あ <"
        );
    }

    #[test]
    fn literal_unicode_ampersands_are_preserved_in_documentation_text_and_attributes() {
        let href = "https://example.test/?q=&日本語あ";
        let src = "modelica://P/Resources/図.png?x=&日本語あ";
        let blocks = parse(&format!(
            r#"<p><a href="{href}">A &日本語あ</a><img src="{src}" alt="&日本語あ"></p>"#
        ));
        let Block::Paragraph(inlines) = &blocks[0] else {
            panic!("expected paragraph")
        };
        assert!(inlines.iter().any(|i| matches!(i, Inline::Text{text,link:Some(link),..} if text=="A &日本語あ" && link==href)));
        assert!(inlines.iter().any(
            |i| matches!(i, Inline::Image(image) if image.src==src && image.alt=="&日本語あ")
        ));
    }
}

#[cfg(test)]
mod attribute_solidus_regression {
    use super::*;

    #[test]
    fn trailing_solidus_is_part_of_unquoted_url_not_the_tag() {
        let blocks = parse(
            "<p><a href=https://example.test/path/>link</a> <img src=modelica://P/Resources/image/> after</p>",
        );
        let Block::Paragraph(inlines) = &blocks[0] else {
            panic!("expected paragraph")
        };
        assert!(inlines.iter().any(|i|matches!(i,Inline::Text{text,link:Some(link),..} if text=="link" && link=="https://example.test/path/")));
        assert!(inlines.iter().any(
            |i| matches!(i,Inline::Image(image) if image.src=="modelica://P/Resources/image/")
        ));
        assert!(plain_text(&blocks).contains("after"));
    }

    #[test]
    fn standalone_solidus_is_still_a_self_closing_marker() {
        for (source, expected_src, expected_self_closing) in [
            ("<img src=path/>", "path/", false),
            ("<img src=path//>", "path//", false),
            ("<img src=path/ />", "path/", true),
            ("<img src='path/'/>", "path/", true),
            ("<img src=\"path/\" />", "path/", true),
            ("<img src=path />", "path", true),
        ] {
            let tokens = tokenize(source);
            let Token::Open {
                attrs,
                self_closing,
                ..
            } = &tokens[0]
            else {
                panic!("expected token")
            };
            assert_eq!(*self_closing, expected_self_closing, "{source}");
            assert!(
                attrs
                    .iter()
                    .any(|(key, value)| key == "src" && value == expected_src),
                "{source}: {attrs:?}"
            );
        }
        assert!(matches!(
            &tokenize("<br/>")[0],
            Token::Open {
                self_closing: true,
                ..
            }
        ));
        assert!(
            matches!(&tokenize("<img hidden/>")[0], Token::Open{self_closing:true,attrs,..} if attrs==&vec![("hidden".into(),String::new())])
        );
    }
}
