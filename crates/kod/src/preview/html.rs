//! Turns the HTML that is common in Markdown files, and `:names:` of emoji, into Markdown. What
//! draws Markdown leaves other HTML out.

use std::fmt::Write;

/// Starts each paragraph and heading that is to be centered. It can't be seen.
pub const CENTER: char = '\u{2063}';

/// The attributes of an image go behind its address, where nothing else is after `#`.
const LOOK: &str = "#kod-look=";

/// How an image is to be drawn, from the attributes `width`, `height` and `align`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub align: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    Points(f32),
    /// Of the room that there is.
    Part(f32),
}

impl Length {
    fn read(text: &str) -> Option<Self> {
        let length = match text.strip_suffix('%') {
            Some(part) => Self::Part(part.parse::<f32>().ok()? / 100.0),
            None => Self::Points(text.trim_end_matches("px").parse().ok()?),
        };
        let (Self::Points(size) | Self::Part(size)) = length;
        (size.is_finite() && size > 0.0).then_some(length)
    }
}

/// The address of an image without its attributes, and those.
pub fn split_look(link: &str) -> (&str, Look) {
    let Some((link, look)) = link.rsplit_once(LOOK) else {
        return (link, Look::default());
    };
    let mut parts = look.split(',');
    let mut next = || parts.next().unwrap_or_default();
    let look = Look {
        width: Length::read(next()),
        height: Length::read(next()),
        align: next().to_owned(),
    };
    (link, look)
}

struct Tag<'a> {
    name: String,
    closes: bool,
    attributes: Vec<(String, &'a str)>,
    len: usize,
}

impl Tag<'_> {
    fn get(&self, name: &str) -> Option<&str> {
        let mut all = self.attributes.iter();
        all.find(|(own, _)| own == name).map(|(_, value)| *value)
    }
}

/// Reads the tag that `text` starts with.
fn tag(text: &str) -> Option<Tag<'_>> {
    let bytes = text.as_bytes();
    let closes = bytes.get(1) == Some(&b'/');
    let start = 1 + usize::from(closes);
    let word = |from: usize| {
        let rest = bytes[from..].iter();
        from + rest
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
            .count()
    };
    let blank = |from: usize| {
        let rest = bytes[from..].iter();
        from + rest.take_while(|b| b.is_ascii_whitespace()).count()
    };
    if !bytes.get(start)?.is_ascii_alphabetic() {
        return None;
    }
    let mut at = word(start);
    let name = text[start..at].to_ascii_lowercase();
    let mut attributes = Vec::new();
    loop {
        at = blank(at);
        match bytes.get(at)? {
            b'>' => {
                return Some(Tag {
                    name,
                    closes,
                    attributes,
                    len: at + 1,
                });
            }
            b'/' => {
                at += 1;
                continue;
            }
            _ => {}
        }
        let end = word(at);
        if end == at {
            return None;
        }
        let key = text[at..end].to_ascii_lowercase();
        at = blank(end);
        let mut value = "";
        if bytes.get(at) == Some(&b'=') {
            at = blank(at + 1);
            let quote = *bytes.get(at)?;
            if matches!(quote, b'"' | b'\'') {
                let len = text[at + 1..].find(char::from(quote))?;
                value = &text[at + 1..at + 1 + len];
                at += len + 2;
            } else {
                let ends = |c: char| c.is_ascii_whitespace() || c == '>';
                let len = text[at..].find(ends)?;
                value = &text[at..at + len];
                at += len;
            }
        }
        attributes.push((key, value));
    }
}

/// The sign and the length of the fence that a line starts with.
fn fence(line: &str) -> Option<(char, usize)> {
    let line = line.trim_start_matches([' ', '\t', '>']);
    let sign = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = line.chars().take_while(|c| *c == sign).count();
    let info = &line[len..];
    (len >= 3 && !(sign == '`' && info.contains('`'))).then_some((sign, len))
}

/// The length of the code that `text` starts with, with its marks.
fn code_span(text: &str) -> Option<usize> {
    let marks = text.bytes().take_while(|b| *b == b'`').count();
    let paragraph = text.find("\n\n").unwrap_or(text.len());
    let mut at = marks;
    while at < paragraph {
        at += text[at..paragraph].find('`')?;
        let run = text[at..].bytes().take_while(|b| *b == b'`').count();
        at += run;
        if run == marks {
            return Some(at);
        }
    }
    None
}

/// What collects the text of something that has to be known as a whole.
enum Part {
    /// Its level, and whether it is centered.
    Heading(usize, bool),
    Link(Option<String>),
    Cell,
}

#[derive(Default)]
struct Writer {
    out: String,
    /// The parts that are open, with what was written before them.
    parts: Vec<(Part, String)>,
    /// The elements such as `div` that are open, and whether what is in them is centered. The
    /// indentation in them means nothing.
    blocks: Vec<bool>,
    /// Whether nothing of the paragraph is written yet.
    fresh: bool,
    /// Whether each open list has numbers.
    lists: Vec<bool>,
    tables: Vec<Vec<Vec<String>>>,
    /// The image of a `picture` for the colors of the window.
    picture: Option<String>,
}

impl Writer {
    fn open(&mut self, part: Part) {
        self.parts.push((part, std::mem::take(&mut self.out)));
    }

    /// Whether line breaks would end what is being written.
    fn in_line(&self) -> bool {
        let mut parts = self.parts.iter();
        parts.any(|(part, _)| !matches!(part, Part::Link(_)))
    }

    /// Whether what is in `tag` is centered.
    fn centers(&self, tag: &Tag) -> bool {
        match tag.get("align") {
            Some(align) => align.eq_ignore_ascii_case("center"),
            None => tag.name == "center" || self.blocks.last() == Some(&true),
        }
    }

    /// Marks the paragraph that starts with `rest`, if it is centered.
    fn begin(&mut self, rest: &str) {
        // The mark goes behind the signs of a heading.
        if !self.fresh || rest.starts_with('#') || self.in_line() {
            return;
        }
        self.fresh = false;
        let others = ["- ", "* ", "+ ", "|", ">"];
        let is_text = !others.iter().any(|sign| rest.starts_with(sign));
        if is_text && self.lists.is_empty() && self.blocks.last() == Some(&true) {
            self.out.push(CENTER);
        }
    }

    fn paragraph(&mut self) {
        self.fresh = true;
        if self.in_line() {
            self.out.push(' ');
        } else if !self.out.is_empty() && !self.out.ends_with("\n\n") {
            self.out.push_str("\n\n");
        }
    }

    /// Ends the last part, if it is of the kind.
    fn close(&mut self, is_kind: impl Fn(&Part) -> bool) {
        if !self.parts.last().is_some_and(|(part, _)| is_kind(part)) {
            return;
        }
        let Some((part, before)) = self.parts.pop() else {
            return;
        };
        let inside = std::mem::replace(&mut self.out, before);
        match part {
            Part::Heading(level, centered) => {
                self.paragraph();
                let title = inside.split_whitespace().collect::<Vec<_>>().join(" ");
                if !title.is_empty() {
                    let marks = "#".repeat(level);
                    let center = if centered {
                        CENTER.to_string()
                    } else {
                        String::new()
                    };
                    write!(self.out, "{marks} {center}{title}").ok();
                }
                self.paragraph();
            }
            Part::Link(Some(link)) => {
                write!(self.out, "[{}](<{link}>)", inside.trim()).ok();
            }
            Part::Link(None) => self.out.push_str(&inside),
            Part::Cell => {
                let text = inside.split_whitespace().collect::<Vec<_>>().join(" ");
                if let Some(row) = self.tables.last_mut().and_then(|table| table.last_mut()) {
                    row.push(text.replace('|', "\\|"));
                }
            }
        }
    }

    fn end_table(&mut self) {
        let Some(mut rows) = self.tables.pop() else {
            return;
        };
        rows.retain(|row| !row.is_empty());
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        if width == 0 {
            return;
        }
        self.paragraph();
        for (index, row) in rows.iter_mut().enumerate() {
            row.resize(width, String::new());
            writeln!(self.out, "| {} |", row.join(" | ")).ok();
            if index == 0 {
                writeln!(self.out, "|{}", " --- |".repeat(width)).ok();
            }
        }
        self.out.push('\n');
    }

    fn image(&mut self, tag: &Tag) {
        let chosen = self.picture.clone();
        let Some(link) = chosen.or(tag.get("src").map(str::to_owned)) else {
            return;
        };
        let alt = tag.get("alt").unwrap_or_default().replace(['[', ']'], "");
        let look = ["width", "height", "align"].map(|name| {
            let value = tag.get(name).unwrap_or_default().trim();
            let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'%');
            if value.bytes().all(plain) { value } else { "" }
        });
        let look = match look {
            ["", "", ""] => String::new(),
            look => format!("{LOOK}{}", look.join(",")),
        };
        write!(self.out, "![{alt}](<{link}{look}>)").ok();
    }

    /// Writes what a tag stands for. Returns whether it is known.
    fn tag(&mut self, tag: &Tag, dark: bool) -> bool {
        let opens = !tag.closes;
        match tag.name.as_str() {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if opens {
                    let level = usize::from(tag.name.as_bytes()[1] - b'0');
                    self.open(Part::Heading(level, self.centers(tag)));
                } else {
                    self.close(|part| matches!(part, Part::Heading(..)));
                }
            }
            "a" if opens => self.open(Part::Link(tag.get("href").map(str::to_owned))),
            "a" => self.close(|part| matches!(part, Part::Link(_))),
            "p" | "div" | "center" | "section" | "figure" | "figcaption" => {
                if opens || !self.blocks.is_empty() {
                    self.paragraph();
                }
                if opens {
                    self.blocks.push(self.centers(tag));
                } else {
                    self.blocks.pop();
                }
            }
            "hr" => {
                self.paragraph();
                self.out.push_str("---");
                self.paragraph();
            }
            "br" if self.in_line() => self.out.push(' '),
            "br" => self.out.push_str("<br>"),
            "b" | "strong" => self.out.push_str("**"),
            "i" | "em" => self.out.push('*'),
            "s" | "del" | "strike" => self.out.push_str("~~"),
            "code" | "kbd" | "samp" | "tt" => self.out.push('`'),
            "img" => self.image(tag),
            "picture" => self.picture = None,
            "source" => {
                let scheme = if dark { "dark" } else { "light" };
                let media = tag.get("media").unwrap_or_default();
                if media.contains("prefers-color-scheme") && media.contains(scheme) {
                    let first = tag
                        .get("srcset")
                        .and_then(|all| all.split([' ', ',']).next());
                    self.picture = first.map(str::to_owned);
                }
            }
            "ul" | "ol" => {
                if self.lists.is_empty() {
                    self.paragraph();
                }
                if opens {
                    self.lists.push(tag.name == "ol");
                } else {
                    self.lists.pop();
                }
            }
            "li" if opens && !self.in_line() => {
                let depth = self.lists.len().saturating_sub(1);
                let mark = match self.lists.last() {
                    Some(true) => "1. ",
                    _ => "- ",
                };
                write!(self.out, "\n{}{mark}", "   ".repeat(depth)).ok();
            }
            "li" => {}
            "table" if opens => self.tables.push(Vec::new()),
            "table" => self.end_table(),
            "tr" => {
                if let Some(table) = self.tables.last_mut().filter(|_| opens) {
                    table.push(Vec::new());
                }
            }
            "td" | "th" if self.tables.is_empty() => {}
            "td" | "th" => {
                if opens {
                    self.open(Part::Cell);
                } else {
                    self.close(|part| matches!(part, Part::Cell));
                }
            }
            "thead" | "tbody" | "tfoot" | "colgroup" | "col" | "span" | "sub" | "sup" | "font"
            | "u" | "ins" | "small" | "big" | "mark" | "abbr" => {}
            _ => return false,
        }
        true
    }
}

/// The emoji that `text` starts with the name of, and the length of the name.
fn emoji(text: &str) -> Option<(&'static str, usize)> {
    let end = 1 + text[1..].find(':')?;
    let name = &text[1..end];
    let is_name = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-');
    if name.is_empty() || !name.bytes().all(is_name) {
        return None;
    }
    Some((emojis::get_by_shortcode(name)?.as_str(), end + 1))
}

/// `dark` is for images that come in two versions.
pub fn to_markdown(text: &str, dark: bool) -> String {
    let mut to = Writer::default();
    let mut at = 0;
    let (mut line_start, mut after_blank) = (true, true);
    while at < text.len() {
        let rest = &text[at..];
        if line_start {
            line_start = false;
            let len = rest.find('\n').map_or(rest.len(), |end| end + 1);
            let line = &rest[..len];
            if let Some((sign, marks)) = fence(line) {
                let mut end = len;
                for line in rest[len..].split_inclusive('\n') {
                    end += line.len();
                    let closes = fence(line).is_some_and(|own| own.0 == sign && own.1 >= marks);
                    let bare = line.trim_start_matches([' ', '\t', '>']).trim_end();
                    if closes && bare.chars().all(|c| c == sign) {
                        break;
                    }
                }
                to.out.push_str(&rest[..end]);
                at += end;
                (line_start, after_blank) = (true, false);
                continue;
            }
            let blank = line.trim().is_empty();
            let nested = !to.blocks.is_empty() || !to.parts.is_empty() || !to.tables.is_empty();
            let nested = nested || !to.lists.is_empty();
            let indented = line.starts_with("    ") || line.starts_with('\t');
            if indented && !blank && !nested && after_blank {
                to.out.push_str(line);
                at += len;
                line_start = true;
                continue;
            }
            after_blank = blank;
            if nested {
                let trimmed = rest.trim_start_matches([' ', '\t']);
                if trimmed.len() < rest.len() {
                    at += rest.len() - trimmed.len();
                    continue;
                }
            }
        }
        let Some(next) = rest.chars().next() else {
            break;
        };
        if !next.is_whitespace() && next != '<' {
            to.begin(rest);
        }
        match next {
            '\\' => {
                let len = 1 + rest[1..].chars().next().map_or(0, char::len_utf8);
                if !rest[..len].ends_with('\n') {
                    to.out.push_str(&rest[..len]);
                    at += len;
                    continue;
                }
            }
            '`' => {
                let run = rest.bytes().take_while(|b| *b == b'`').count();
                let len = code_span(rest).unwrap_or(run);
                to.out.push_str(&rest[..len]);
                at += len;
                continue;
            }
            '<' if rest.starts_with("<!--") => {
                at += rest.find("-->").map_or(rest.len(), |end| end + 3);
                continue;
            }
            '<' => {
                if let Some(tag) = tag(rest) {
                    let len = tag.len;
                    if tag.name == "pre" && !tag.closes {
                        let inside = &rest[len..];
                        let end = inside.find("</pre>").unwrap_or(inside.len());
                        to.paragraph();
                        writeln!(to.out, "```\n{}\n```\n", plain(&inside[..end])).ok();
                        at += (len + end + "</pre>".len()).min(rest.len());
                        continue;
                    }
                    let inline = [
                        "a", "img", "b", "strong", "i", "em", "code", "kbd", "s", "del",
                    ];
                    if !tag.closes && inline.contains(&tag.name.as_str()) {
                        to.begin(rest);
                    }
                    if to.tag(&tag, dark) {
                        at += len;
                        continue;
                    }
                }
            }
            ':' => {
                if let Some((emoji, len)) = emoji(rest) {
                    to.out.push_str(emoji);
                    at += len;
                    continue;
                }
            }
            '\n' => {
                line_start = true;
                to.fresh |= after_blank;
                if to.in_line() {
                    to.out.push(' ');
                } else if !to.out.ends_with("\n\n") {
                    to.out.push('\n');
                }
                at += 1;
                continue;
            }
            _ => {}
        }
        to.out.push(next);
        at += next.len_utf8();
    }
    // What was never closed is still text.
    while let Some((_, before)) = to.parts.pop() {
        to.out.insert_str(0, &before);
    }
    to.out
}

/// The text of HTML without its tags.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let len = tag(rest).map_or(1, |tag| tag.len);
        if len == 1 {
            out.push('<');
        }
        rest = &rest[len..];
    }
    out.push_str(rest);
    let out = out.replace("&lt;", "<").replace("&gt;", ">");
    let out = out.replace("&quot;", "\"").replace("&amp;", "&");
    out.trim_matches('\n').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> String {
        to_markdown(text, true).trim().to_owned()
    }

    #[test]
    fn markdown_stays_as_it_is() {
        for text in [
            "# A\n\na **b** `<b>x</b>` c\n- d\n  - e",
            "```html\n<p>:rocket:</p>\n```\nx",
            "a\n\n    <b>code</b>\n\nb",
            "a < b, c<d and 10:30:20 \\<b> <https://x.org>",
            "$a<b$ and ``a ` <i>``",
            "<details>\n<summary>A</summary>\n\nb\n\n</details>",
        ] {
            assert_eq!(of(text), text);
        }
    }

    #[test]
    fn html_becomes_markdown() {
        assert_eq!(of("a <b>b</b> <kbd>C</kbd><!-- d -->"), "a **b** `C`");
        assert_eq!(
            of("<div align=center>\n    <p>a</p>\n</div>\nb"),
            "\u{2063}a\n\nb"
        );
        assert_eq!(of("<a href='x'>y</a> <a name=z></a>"), "[y](<x>)");
        assert_eq!(of("<ul>\n  <li>a</li>\n  <li>b</li>\n</ul>"), "- a\n\n- b");
        assert_eq!(of("<pre>a &lt; <b>b</b></pre>"), "```\na < b\n```");
        assert_eq!(of(":rocket: :no-such-emoji:"), "🚀 :no-such-emoji:");
        let table = "<table>\n<tr><th>a</th><th>b</th></tr>\n<tr><td>c|d</td></tr>\n</table>";
        assert_eq!(of(table), "| a | b |\n| --- | --- |\n| c\\|d |  |");
    }

    #[test]
    fn a_picture_goes_by_the_colors() {
        let text = "<h1>\n  <picture>\n    <source media=\"(prefers-color-scheme: dark)\" srcset=\"d.svg\">\n    <img src=\"l.svg\" alt=\"\" width=\"40\">\n  </picture>\n  kod\n</h1>";
        assert_eq!(of(text), "# ![](<d.svg#kod-look=40,,>) kod");
        let light = to_markdown(text, false);
        assert!(light.starts_with("# ![](<l.svg#kod-look=40,,>)"), "{light}");
        let look = Look {
            width: Some(Length::Points(40.0)),
            height: Some(Length::Part(0.5)),
            align: "top".into(),
        };
        assert_eq!(split_look("d.svg#kod-look=40px,50%,top"), ("d.svg", look));
        let badge = "<a href=\"https://a.b\"><img src=\"https://c.d/e.svg\" alt=\"CI\"></a>";
        assert_eq!(of(badge), "[![CI](<https://c.d/e.svg>)](<https://a.b>)");
        assert_eq!(
            of("<a href=\"x\"><img src=\"e.png\"></a>"),
            "[![](<e.png>)](<x>)"
        );
    }

    #[test]
    fn centered_text_is_marked() {
        let centered = |text: &str| of(text).replace(CENTER, "^");
        assert_eq!(centered("<h1 align=\"center\">a</h1>\n\nb"), "# ^a\n\nb");
        let page = "<div align=\"center\">\n\n# a\n\n<a href=\"x\"><img src=\"y\"></a>\n\n- b\n\nc\nd\n\n</div>\n\ne";
        assert_eq!(
            centered(page),
            "# ^a\n\n^[![](<y>)](<x>)\n\n- b\n\n^c\nd\n\ne"
        );
    }

    #[test]
    fn what_is_not_closed_is_still_shown() {
        for text in ["<h1>a", "<a href=x>a", "<table><tr><td>a", "a <b", "<", ":"] {
            assert!(of(text).contains(text.chars().last().unwrap()), "{text}");
        }
    }
}
