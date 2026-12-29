//! What the lines of a text are in, going by how far they are indented.

/// The indentation of every line of a text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Indents(Vec<Line>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Line {
    /// In columns. `None` for a blank line.
    columns: Option<u16>,
    /// It starts with a closing bracket or is only an opening one, so it belongs to a line above
    /// it.
    continues: bool,
}

impl Indents {
    /// A tab goes to the next multiple of `tab` columns.
    pub fn new(text: &str, tab: usize) -> Self {
        let lines = text.split('\n').map(|line| {
            let rest = line.trim_start_matches([' ', '\t']);
            let columns = columns(&line[..line.len() - rest.len()], tab);
            Line {
                columns: (!rest.trim_end().is_empty())
                    .then_some(columns.min(usize::from(u16::MAX)) as u16),
                continues: rest.starts_with([')', ']', '}']) || rest.trim_end() == "{",
            }
        });
        Self(lines.collect())
    }

    /// The lines that start what `line` is in, from the outside in.
    pub fn around(&self, line: usize) -> Vec<usize> {
        let below = self.0.get(line..).unwrap_or_default();
        let Some(mut inside) = below.iter().find_map(|line| line.columns) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (at, line) in self.0[..line].iter().enumerate().rev() {
            if inside == 0 {
                break;
            }
            let Some(columns) = line.columns.filter(|&columns| columns < inside) else {
                continue;
            };
            // `} else {` and `) -> T {` go on to where the statement starts.
            if line.continues {
                inside = columns + 1;
            } else {
                found.push(at);
                inside = columns;
            }
        }
        found.reverse();
        found
    }

    /// The lines to keep above the text when `top` is the first one in view: those that start
    /// what the text below them is in and are out of view themselves.
    pub fn stuck(&self, top: usize, most: usize) -> Vec<usize> {
        let mut stuck = Vec::new();
        while stuck.len() < most {
            let shown = top + stuck.len();
            let mut around = self.around(shown);
            if around.get(stuck.len()).is_none_or(|&line| line >= shown) {
                break;
            }
            around.truncate(stuck.len() + 1);
            stuck = around;
        }
        stuck
    }
}

/// How wide `indent` is, which is only spaces and tabs.
pub fn columns(indent: &str, tab: usize) -> usize {
    let tab = tab.max(1);
    indent.bytes().fold(0, |at, byte| match byte {
        b'\t' => (at / tab + 1) * tab,
        _ => at + 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "fn a(\n    b: B,\n) -> C {\n    if x {\n        y\n    } else {\n\n        z\n    }\n}\n\nfn d() {}\n";

    #[test]
    fn finds_what_a_line_is_in() {
        let indents = Indents::new(CODE, 4);
        assert_eq!(indents.around(0), [0; 0]);
        assert_eq!(indents.around(4), [0, 3]);
        assert_eq!(indents.around(7), [0, 3], "through the else");
        assert_eq!(indents.around(6), [0, 3], "a blank line");
        assert_eq!(indents.around(11), [0; 0]);
        assert_eq!(indents.around(99), [0; 0]);
        assert_eq!(Indents::new("int f()\n{\n  x;\n}", 4).around(2), [0]);
        assert_eq!(Indents::new("a\n\tb\n\t\tc", 4).around(2), [0, 1]);
    }

    #[test]
    fn keeps_only_lines_out_of_view() {
        let indents = Indents::new(CODE, 4);
        assert_eq!(indents.stuck(0, 5), [0; 0]);
        assert_eq!(indents.stuck(1, 5), [0]);
        assert_eq!(indents.stuck(6, 5), [0, 3]);
        assert_eq!(indents.stuck(6, 1), [0]);
        assert_eq!(indents.stuck(10, 5), [0; 0]);
    }
}
