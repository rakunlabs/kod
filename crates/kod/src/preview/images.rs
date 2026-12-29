//! Puts images into the lines of the text, next to each other as on a web page. What draws
//! Markdown gives each a paragraph of its own, and shows none in links and headings.

use std::fmt::Write;
use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rune::{Cursor, El, InlineAlign, InlineBox, Tx, el};
use rune_kit::{InlineBoxItem, InlineDecorations, InlineTextCtx};

use super::html::{CENTER, Length, Look, split_look};
use crate::app::App;

/// What the links that stand for images lead to, before the index of the image.
const MARK: &str = "#kod-image-";

#[derive(Debug, PartialEq)]
pub struct Picture {
    pub source: String,
    look: Look,
    name: String,
    /// Where a click leads.
    pub link: Option<String>,
}

/// The index of the image that a link stands for.
pub fn index(link: &str) -> Option<usize> {
    link.strip_prefix(MARK)?.parse().ok()
}

/// A link around images, while it is read.
struct Around {
    range: Range<usize>,
    link: String,
    /// Where what is in it ends.
    end: usize,
    /// The images in it, and what they become.
    images: Vec<(Range<usize>, String)>,
}

/// Makes a link of each image, which is what [`draw`] finds again.
pub fn take(text: &str) -> (String, Vec<Picture>) {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH
        | Options::ENABLE_GFM;
    let mut pictures: Vec<Picture> = Vec::new();
    let mut changes: Vec<(Range<usize>, String)> = Vec::new();
    let mut around: Option<Around> = None;
    // Images can be in the names of others.
    let mut depth = 0;
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        if let Some(around) = &mut around
            && !matches!(event, Event::End(TagEnd::Link))
        {
            around.end = around.end.max(range.end);
        }
        match event {
            Event::Start(Tag::Link { dest_url, .. }) => {
                around = Some(Around {
                    end: range.start + 1,
                    range,
                    link: dest_url.into_string(),
                    images: Vec::new(),
                });
            }
            Event::End(TagEnd::Link) => {
                if let Some(around) = around.take().filter(|own| !own.images.is_empty()) {
                    changes.push((around.range.clone(), split_link(text, around)));
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                depth += 1;
                if depth > 1 {
                    continue;
                }
                let (source, look) = split_look(&dest_url);
                pictures.push(Picture {
                    source: source.to_owned(),
                    look,
                    name: String::new(),
                    link: around.as_ref().map(|around| around.link.clone()),
                });
            }
            Event::End(TagEnd::Image) => {
                depth -= 1;
                let index = pictures.len() - 1;
                if depth > 0 {
                    continue;
                }
                let picture = &mut pictures[index];
                if picture.name.trim().is_empty() {
                    picture.name = "Image".into();
                }
                let mut mark = String::from("[");
                for c in picture.name.chars() {
                    if c.is_ascii_punctuation() {
                        mark.push('\\');
                    }
                    mark.push(c);
                }
                write!(mark, "]({MARK}{index})").ok();
                match &mut around {
                    Some(around) => around.images.push((range, mark)),
                    None => changes.push((range, mark)),
                }
            }
            Event::Text(part) | Event::Code(part) if depth > 0 => {
                if let Some(picture) = pictures.last_mut() {
                    picture.name.push_str(&part);
                }
            }
            Event::SoftBreak | Event::HardBreak if depth > 0 => {
                if let Some(picture) = pictures.last_mut() {
                    picture.name.push(' ');
                }
            }
            _ => {}
        }
    }
    (replace(text, changes), pictures)
}

/// Links can't be in links, so the text between the images gets links of its own.
fn split_link(text: &str, around: Around) -> String {
    let Around {
        range,
        link,
        end,
        images,
    } = around;
    let mut out = String::new();
    let mut at = range.start + 1;
    let between = |out: &mut String, part: &str| {
        if part.trim().is_empty() {
            out.push_str(part);
        } else {
            let bare = part.trim();
            let start = part.len() - part.trim_start().len();
            let (before, after) = (&part[..start], &part[start + bare.len()..]);
            write!(out, "{before}[{bare}](<{link}>){after}").ok();
        }
    };
    for (image, mark) in images {
        between(&mut out, &text[at..image.start]);
        out.push_str(&mark);
        at = image.end;
    }
    between(&mut out, &text[at..end.max(at)]);
    out
}

fn replace(text: &str, changes: Vec<(Range<usize>, String)>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (old, new) in changes {
        out.push_str(&text[at..old.start]);
        out.push_str(&new);
        at = old.end;
    }
    out.push_str(&text[at..]);
    out
}

/// The size of an image in a line that is `room` wide.
fn size(natural: [f32; 2], look: &Look, room: f32) -> [f32; 2] {
    let ratio = natural[1] / natural[0].max(1.0);
    let points = |length: Length| match length {
        Length::Points(points) => points,
        Length::Part(part) => part * room,
    };
    let height = look.height.and_then(|height| match height {
        Length::Points(points) => Some(points),
        Length::Part(_) => None,
    });
    let [width, height] = match (look.width.map(points), height) {
        (Some(width), Some(height)) => [width, height],
        (Some(width), None) => [width, width * ratio],
        (None, Some(height)) => [height / ratio.max(f32::EPSILON), height],
        (None, None) => natural,
    };
    let scale = (room / width.max(1.0)).min(1.0);
    [width * scale, height * scale]
}

/// Where the lines of a centered paragraph start, and the space before them. `images` are the
/// places of the images, and how wide they are.
fn center(
    text: &str,
    images: &[(Range<usize>, f32)],
    room: f32,
    measure: impl Fn(&str) -> f32,
) -> Vec<(usize, f32)> {
    let mut lines: Vec<(usize, f32)> = Vec::new();
    // Where the word that is being read starts, and its width.
    let (mut word, mut wide) = (0, 0.0);
    let (mut line, mut used, mut space) = (0, 0.0, 0.0);
    let mut at = 0;
    while at <= text.len() {
        if let Some((range, width)) = images.iter().find(|(range, _)| range.start == at) {
            wide += width;
            at = range.end;
            continue;
        }
        let next = text[at..].chars().next();
        if let Some(c) = next.filter(|c| !matches!(c, ' ' | '\n')) {
            let rest = &text[at..];
            let image = images.iter().map(|(range, _)| range.start);
            let limit = image.filter(|start| *start > at).min();
            let limit = limit.unwrap_or(text.len()) - at;
            let end = rest[..limit].find([' ', '\n']).unwrap_or(limit);
            wide += measure(&rest[..end.max(c.len_utf8())]);
            at += end.max(c.len_utf8());
            continue;
        }
        if used > 0.0 && used + space + wide > room {
            lines.push((line, used));
            (line, used) = (word, wide);
        } else {
            used += space + wide;
        }
        space = measure(" ");
        at += 1;
        (word, wide) = (at, 0.0);
        if next != Some(' ') {
            lines.push((line, used));
            (line, used, space) = (at, 0.0, 0.0);
        }
    }
    let spaces = lines
        .into_iter()
        .map(|(at, used)| (at, ((room - used) / 2.0).floor()));
    spaces.filter(|(_, space)| *space > 0.0).collect()
}

/// Draws the images of a paragraph that are ready in place of their names, and centers it.
pub fn draw(
    ctx: &InlineTextCtx,
    text: &str,
    pictures: &[Picture],
    room: f32,
    load: impl Fn(&str) -> Option<rune::Image>,
    follow: impl Fn(&mut App, &str, &mut Tx) + Clone + 'static,
) -> InlineDecorations {
    let mut out = InlineDecorations::new();
    let mut places = Vec::new();
    for (start, end, link) in ctx.links() {
        let Some((index, picture)) = index(link).and_then(|at| Some((at, pictures.get(at)?)))
        else {
            continue;
        };
        let Some(image) = load(&picture.source).filter(|image| image.error().is_none()) else {
            continue;
        };
        let Some(natural) = image.intrinsic_size() else {
            continue;
        };
        let [width, height] = size(natural, &picture.look, room);
        let align = match picture.look.align.as_str() {
            "top" | "texttop" => InlineAlign::TextTop,
            "middle" | "absmiddle" | "center" => InlineAlign::Middle,
            _ => InlineAlign::Baseline,
        };
        let mut shown = El::pixels(el(), image.pixels())
            .key(format!("image-{index}"))
            .role("image")
            .label(picture.name.clone())
            .size(width, height);
        if let Some(link) = picture.link.clone() {
            let follow = follow.clone();
            shown = shown
                .role("link")
                .cursor(Cursor::Pointer)
                .on_press(move |app: &mut App, tx: &mut Tx| follow(app, &link, tx));
        }
        places.push((*start..*end, width));
        let slot = InlineBox::new(width, height).align(align);
        let item = InlineBoxItem::replace(*start..*end, slot, shown);
        out.push_inline_box(item.a11y_exclude_replaced(true));
    }
    if text.starts_with(CENTER) {
        let measure = |part: &str| rune::text::measure(part, &[], ctx.font(), None).0;
        // Lines must not get longer than the room, or they break elsewhere.
        for (at, space) in center(text, &places, room - 2.0, measure) {
            let slot = InlineBox::new(space, 1.0).keep_with_next(true);
            let space = el().key(format!("space-{at}")).a11y_hidden();
            out.push_inline_box(InlineBoxItem::at(at, slot, space));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_become_links() {
        let (text, pictures) = take("a ![b *c*](d.png \"e\") `![x](y)`\n\n![][r]\n\n[r]: f.svg\n");
        assert_eq!(
            text,
            "a [b c](#kod-image-0) `![x](y)`\n\n[Image](#kod-image-1)\n\n[r]: f.svg\n"
        );
        let sources: Vec<_> = pictures.iter().map(|own| own.source.as_str()).collect();
        assert_eq!(sources, ["d.png", "f.svg"]);
        assert_eq!(index("#kod-image-1"), Some(1));
    }

    #[test]
    fn images_in_links_keep_the_link() {
        let (text, pictures) = take("[![A-b](a)](x)\n[![C](c)](<y>)\n[d ![E](e) f](z)");
        assert_eq!(
            text,
            "[A\\-b](#kod-image-0)\n[C](#kod-image-1)\n[d](<z>) [E](#kod-image-2) [f](<z>)"
        );
        let links = pictures.iter().map(|own| own.link.as_deref().unwrap());
        assert_eq!(links.collect::<Vec<_>>(), ["x", "y", "z"]);
    }

    #[test]
    fn lines_are_centered() {
        let measure = |part: &str| part.chars().count() as f32;
        let of = |text, images: &[_], room| center(text, images, room, measure);
        assert_eq!(of("ab cd", &[], 9.0), [(0, 2.0)]);
        assert_eq!(of("ab cd ef", &[], 6.0), [(6, 2.0)]);
        assert_eq!(of("ab\nc", &[], 6.0), [(0, 2.0), (3, 2.0)]);
        // The name of an image doesn't count.
        assert_eq!(of("a b c", &[(0..3, 4.0)], 10.0), [(0, 2.0)]);
    }

    #[test]
    fn sizes_keep_the_ratio() {
        let of = |look: &str| size([200.0, 100.0], &split_look(look).1, 400.0);
        assert_eq!(of("a"), [200.0, 100.0]);
        assert_eq!(of("a#kod-look=40,,"), [40.0, 20.0]);
        assert_eq!(of("a#kod-look=,20,"), [40.0, 20.0]);
        assert_eq!(of("a#kod-look=50%,,"), [200.0, 100.0]);
        assert_eq!(of("a#kod-look=800,,"), [400.0, 200.0]);
    }
}
