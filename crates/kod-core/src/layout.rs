//! How the space for the editors is divided: a pane, or two parts that are divided again.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

/// No part gets smaller than this share of the two.
const LEAST: f32 = 0.1;
/// The line between two parts.
const LINE: f32 = 1.0;
/// More than anyone opens. A damaged file could have any number.
pub const MAX_PANES: usize = 64;

/// The position, the width and the height.
pub type Rect = [f32; 4];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    Pane(usize),
    Split(Box<Split>),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Split {
    /// Whether the second part is under the first one, and not to the right of it.
    pub down: bool,
    /// What the first part has of the space.
    pub share: f32,
    pub parts: [Layout; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Up,
    Down,
}

impl Side {
    pub fn is_vertical(self) -> bool {
        matches!(self, Side::Up | Side::Down)
    }
}

/// The line between two parts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    /// Names the split: 1 is the outer one, and its parts are 2 and 3.
    pub split: u64,
    pub down: bool,
    pub rect: Rect,
    /// The length of the first part, and of both.
    pub first: f32,
    pub length: f32,
}

impl Split {
    /// The first part, the line and the second part.
    fn divide(&self, [x, y, width, height]: Rect) -> [Rect; 3] {
        let share = self.share.clamp(LEAST, 1.0 - LEAST);
        let length = if self.down { height } else { width };
        let first = (length * share).round();
        let rest = (length - first - LINE).max(0.0);
        if self.down {
            [
                [x, y, width, first],
                [x, y + first, width, LINE],
                [x, y + first + LINE, width, rest],
            ]
        } else {
            [
                [x, y, first, height],
                [x + first, y, LINE, height],
                [x + first + LINE, y, rest, height],
            ]
        }
    }
}

impl Layout {
    /// From the left to the right and from the top to the bottom.
    pub fn panes(&self) -> Vec<usize> {
        match self {
            Layout::Pane(pane) => vec![*pane],
            Layout::Split(split) => split.parts.iter().flat_map(Layout::panes).collect(),
        }
    }

    /// Divides a pane, so that `new` is at one side of it.
    pub fn split(&mut self, pane: usize, new: usize, side: Side) {
        match self {
            Layout::Pane(own) if *own == pane => {
                let mut parts = [Layout::Pane(pane), Layout::Pane(new)];
                if matches!(side, Side::Left | Side::Up) {
                    parts.reverse();
                }
                *self = Layout::Split(Box::new(Split {
                    down: side.is_vertical(),
                    share: 0.5,
                    parts,
                }));
            }
            Layout::Pane(_) => {}
            Layout::Split(split) => {
                for part in &mut split.parts {
                    part.split(pane, new, side);
                }
            }
        }
    }

    /// Gives the space of a pane to what it was divided from. Returns the pane next to it, or
    /// `None` for the only one, which stays.
    pub fn remove(&mut self, pane: usize) -> Option<usize> {
        let Layout::Split(split) = self else {
            return None;
        };
        let at = split
            .parts
            .iter()
            .position(|part| *part == Layout::Pane(pane));
        let Some(at) = at else {
            return split.parts.iter_mut().find_map(|part| part.remove(pane));
        };
        let rest = split.parts[1 - at].clone();
        let panes = rest.panes();
        *self = rest;
        let next = if at == 0 { panes.first() } else { panes.last() };
        next.copied()
    }

    pub fn rects(&self, area: Rect) -> Vec<(usize, Rect)> {
        match self {
            Layout::Pane(pane) => vec![(*pane, area)],
            Layout::Split(split) => {
                let [first, _, second] = split.divide(area);
                let mut rects = split.parts[0].rects(first);
                rects.extend(split.parts[1].rects(second));
                rects
            }
        }
    }

    pub fn lines(&self, area: Rect) -> Vec<Line> {
        let mut lines = Vec::new();
        self.add_lines(1, area, &mut lines);
        lines
    }

    fn add_lines(&self, name: u64, area: Rect, lines: &mut Vec<Line>) {
        if let Layout::Split(split) = self {
            let [first, line, second] = split.divide(area);
            let along = if split.down { 3 } else { 2 };
            lines.push(Line {
                split: name,
                down: split.down,
                rect: line,
                first: first[along],
                length: area[along],
            });
            split.parts[0].add_lines(name * 2, first, lines);
            split.parts[1].add_lines(name * 2 + 1, second, lines);
        }
    }

    /// Changes what the first part of a split has.
    pub fn set_share(&mut self, name: u64, share: f32) {
        let mut own = self;
        let depth = name.checked_ilog2().unwrap_or(0);
        for step in (0..depth).rev() {
            let Layout::Split(split) = own else { return };
            own = &mut split.parts[(name >> step & 1) as usize];
        }
        if let Layout::Split(split) = own {
            split.share = share.clamp(LEAST, 1.0 - LEAST);
        }
    }

    /// Counts the panes from 0.
    pub fn numbered(&self) -> Self {
        fn number(layout: &mut Layout, next: &mut usize) {
            match layout {
                Layout::Pane(pane) => {
                    *pane = *next;
                    *next += 1;
                }
                Layout::Split(split) => split.parts.iter_mut().for_each(|part| number(part, next)),
            }
        }
        let mut layout = self.clone();
        number(&mut layout, &mut 0);
        layout
    }

    /// Whether it can be used. One from a file may be damaged.
    pub fn is_valid(&self) -> bool {
        fn shares(layout: &Layout) -> bool {
            match layout {
                Layout::Pane(_) => true,
                Layout::Split(split) => split.share.is_finite() && split.parts.iter().all(shares),
            }
        }
        let panes = self.panes();
        let known: HashSet<_> = panes.iter().collect();
        known.len() == panes.len()
            && panes.len() <= MAX_PANES
            && panes.iter().all(|&pane| pane < panes.len())
            && shares(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0 | 1 over 2
    fn three() -> Layout {
        let mut layout = Layout::Pane(0);
        layout.split(0, 1, Side::Right);
        layout.split(1, 2, Side::Down);
        layout
    }

    #[test]
    fn divides_the_space() {
        let mut layout = three();
        assert_eq!(layout.panes(), [0, 1, 2]);
        let area = [10.0, 0.0, 201.0, 101.0];
        let rects = [
            (0, [10.0, 0.0, 101.0, 101.0]),
            (1, [112.0, 0.0, 99.0, 51.0]),
            (2, [112.0, 52.0, 99.0, 49.0]),
        ];
        assert_eq!(layout.rects(area), rects);
        let lines: Vec<_> = layout
            .lines(area)
            .iter()
            .map(|l| (l.split, l.down))
            .collect();
        assert_eq!(lines, [(1, false), (3, true)]);
        layout.set_share(3, 0.2);
        assert_eq!(layout.rects(area)[1].1[3], 20.0);
        layout.set_share(1, 9.0);
        assert_eq!(layout.rects(area)[0].1[2], 181.0);
        // There is no such split.
        layout.set_share(2, 0.5);
        layout.set_share(12, 0.5);
    }

    #[test]
    fn a_new_pane_can_be_at_each_side() {
        let of = |side| {
            let mut layout = Layout::Pane(0);
            layout.split(0, 1, side);
            layout.panes()
        };
        assert_eq!(of(Side::Left), [1, 0]);
        assert_eq!(of(Side::Up), [1, 0]);
        assert_eq!(of(Side::Down), [0, 1]);
    }

    #[test]
    fn the_space_of_a_closed_pane_is_used() {
        let mut layout = three();
        assert_eq!(layout.remove(0), Some(1));
        assert_eq!(layout.panes(), [1, 2]);
        assert_eq!(layout.remove(2), Some(1));
        assert_eq!(layout, Layout::Pane(1));
        assert_eq!(layout.remove(1), None);
        let mut layout = three();
        assert_eq!(layout.remove(2), Some(1));
        assert_eq!(layout.remove(1), Some(0));
    }

    #[test]
    fn finds_damaged_layouts() {
        let mut layout = three();
        layout.remove(0);
        assert!(!layout.is_valid());
        assert!(layout.numbered().is_valid() && three().is_valid());
        let twice = r#"{"split":{"down":true,"share":0.5,"parts":[{"pane":0},{"pane":0}]}}"#;
        assert!(!serde_json::from_str::<Layout>(twice).unwrap().is_valid());
    }
}
