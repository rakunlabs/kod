//! Lines, blocks and arrows that have to touch each other from cell to cell. Fonts leave gaps
//! between them, so they are drawn here.

use std::f32::consts::FRAC_PI_2;

use rune::{Color, Shape};

/// What each character from U+2500 on has to the left, to the right, above and below: nothing, a
/// light, a heavy or a double line, or a light curve. Those with nothing are left to the font.
const LINES: &str = "\
    1100 2200 0011 0022 0000 0000 0000 0000 0000 0000 0000 0000 0101 0201 0102 0202 \
    1001 2001 1002 2002 0110 0210 0120 0220 1010 2010 1020 2020 0111 0211 0121 0112 \
    0122 0221 0212 0222 1011 2011 1021 1012 1022 2021 2012 2022 1101 2101 1201 2201 \
    1102 2102 1202 2202 1110 2110 1210 2210 1120 2120 1220 2220 1111 2111 1211 2211 \
    1121 1112 1122 2121 1221 2112 1212 2221 2212 2122 1222 2222 0000 0000 0000 0000 \
    3300 0033 0301 0103 0303 3001 1003 3003 0310 0130 0330 3010 1030 3030 0311 0133 \
    0333 3011 1033 3033 3301 1103 3303 3310 1130 3330 3311 1133 3333 0404 4004 4040 \
    0440 0000 0000 0000 1000 0010 0100 0001 2000 0020 0200 0002 1200 0012 2100 0021";

/// The quarters that U+2596 to U+259F fill: 1 and 2 above, 4 and 8 below.
const QUARTERS: [u8; 10] = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14];

struct Cell {
    left: f32,
    width: f32,
    height: f32,
    color: Color,
}

impl Cell {
    /// Fills a part of the cell, given in shares of it.
    fn part(&self, shape: Shape, [x0, y0, x1, y1]: [f32; 4], opacity: f32) -> Shape {
        let x = |share: f32| self.left + self.width * share;
        let y = |share: f32| self.height * share;
        rect(
            shape,
            [x(x0), y(y0), x(x1), y(y1)],
            self.color.alpha(self.color.a * opacity),
        )
    }

    fn lines(&self, mut shape: Shape, arms: [u8; 4]) -> Shape {
        let light = (self.height / 16.0).round().max(1.0);
        let gap = light + 1.0;
        let snap = |middle: f32| (middle - light / 2.0).round() + light / 2.0;
        let x = snap(self.left + self.width / 2.0);
        let y = snap(self.height / 2.0);
        if arms.contains(&4) {
            return self.curve(shape, arms, [x, y], light);
        }
        let ends = [
            x - self.left,
            self.left + self.width - x,
            y,
            self.height - y,
        ];
        for (arm, &kind) in arms.iter().enumerate() {
            if kind == 0 {
                continue;
            }
            let through = arms[arm ^ 1] != 0;
            // The lines across: towards the left or above, and towards the right or below.
            let across = if arm < 2 {
                [arms[2], arms[3]]
            } else {
                [arms[0], arms[1]]
            };
            let crossing = across[0].max(across[1]);
            let mut line = |from: f32, offset: f32, thick: f32| {
                let (a, b) = (offset - thick / 2.0, offset + thick / 2.0);
                let to = ends[arm];
                let area = match arm {
                    0 => [x - to, y + a, x - from, y + b],
                    1 => [x + from, y + a, x + to, y + b],
                    2 => [x + a, y - to, x + b, y - from],
                    _ => [x + a, y + from, x + b, y + to],
                };
                shape = rect(std::mem::take(&mut shape), area, self.color);
            };
            if kind == 3 {
                for (side, offset) in [(0, -gap), (1, gap)] {
                    let from = match across[side] {
                        3 => gap - light / 2.0,
                        _ if through => 0.0,
                        _ if crossing == 3 => -gap - light / 2.0,
                        _ => -light / 2.0,
                    };
                    line(from, offset, light);
                }
                continue;
            }
            let thick = if kind == 2 { light * 2.0 } else { light };
            let from = match crossing {
                _ if through => 0.0,
                3 if across[0] != 0 && across[1] != 0 => gap,
                3 => -gap - light / 2.0,
                2 => -light,
                _ => -light / 2.0,
            };
            line(from, 0.0, thick);
        }
        shape
    }

    fn curve(&self, shape: Shape, arms: [u8; 4], [x, y]: [f32; 2], thick: f32) -> Shape {
        let right = arms[1] != 0;
        let below = arms[3] != 0;
        let end_x = self.left + if right { self.width } else { 0.0 };
        let end_y = if below { self.height } else { 0.0 };
        let radius = (end_x - x).abs().min((end_y - y).abs());
        let (dx, dy) = (
            if right { radius } else { -radius },
            if below { radius } else { -radius },
        );
        let mut points = vec![[end_x, y]];
        for step in 0..=8 {
            let angle = FRAC_PI_2 * step as f32 / 8.0;
            points.push([x + dx * (1.0 - angle.sin()), y + dy * (1.0 - angle.cos())]);
        }
        points.push([x, end_y]);
        shape.stroke(points, thick, self.color)
    }
}

fn rect(shape: Shape, [x0, y0, x1, y1]: [f32; 4], color: Color) -> Shape {
    shape.fill_crisp(vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], color)
}

/// Adds `char` to the shape of its row. `None` when the font should draw it.
pub fn draw(
    shape: &mut Shape,
    char: char,
    left: f32,
    [width, height]: [f32; 2],
    color: Color,
) -> Option<()> {
    let code = char as u32;
    let cell = Cell {
        left,
        width,
        height,
        color,
    };
    let eighths = |from: u32| (code - from) as f32 / 8.0;
    let part = |area| Some((area, 1.0));
    let area = match code {
        0x2580 => part([0.0, 0.0, 1.0, 0.5]),
        0x2581..=0x2588 => part([0.0, 1.0 - eighths(0x2580), 1.0, 1.0]),
        0x2589..=0x258f => part([0.0, 0.0, 1.0 - eighths(0x2588), 1.0]),
        0x2590 => part([0.5, 0.0, 1.0, 1.0]),
        0x2591..=0x2593 => Some(([0.0, 0.0, 1.0, 1.0], eighths(0x2590) * 2.0)),
        0x2594 => part([0.0, 0.0, 1.0, 0.125]),
        0x2595 => part([0.875, 0.0, 1.0, 1.0]),
        _ => None,
    };
    let old = std::mem::take(shape);
    let (new, drawn) = match code {
        _ if area.is_some() => {
            let (area, opacity) = area.unwrap_or_default();
            (cell.part(old, area, opacity), true)
        }
        0x2500..=0x257f => {
            let at = (code - 0x2500) as usize * 5;
            let arms: Vec<u8> = LINES[at..at + 4].bytes().map(|b| b - b'0').collect();
            match <[u8; 4]>::try_from(arms) {
                Ok(arms) if arms != [0; 4] => (cell.lines(old, arms), true),
                _ => (old, false),
            }
        }
        0x2596..=0x259f => {
            let quarters = QUARTERS[(code - 0x2596) as usize];
            let mut new = old;
            for (bit, x, y) in [(1, 0.0, 0.0), (2, 0.5, 0.0), (4, 0.0, 0.5), (8, 0.5, 0.5)] {
                if quarters & bit != 0 {
                    new = cell.part(new, [x, y, x + 0.5, y + 0.5], 1.0);
                }
            }
            (new, true)
        }
        // The arrows of prompts.
        0xe0b0..=0xe0b3 => {
            let (flat, tip) = if code < 0xe0b2 {
                (left, left + width)
            } else {
                (left + width, left)
            };
            let points = vec![[flat, 0.0], [tip, height / 2.0], [flat, height]];
            if code % 2 == 0 {
                (old.fill(points, color), true)
            } else {
                (old.stroke(points, 1.0, color), true)
            }
        }
        _ => (old, false),
    };
    *shape = new;
    drawn.then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_lines() {
        let arms = |char: char| {
            let at = (char as usize - 0x2500) * 5;
            &LINES[at..at + 4]
        };
        assert_eq!(LINES.len(), 128 * 5 - 1);
        assert_eq!(arms('─'), "1100");
        assert_eq!(arms('┌'), "0101");
        assert_eq!(arms('╬'), "3333");
        assert_eq!(arms('╞'), "0311");
        assert_eq!(arms('┡'), "0221");
        assert_eq!(arms('╰'), "0440");
        let mut shape = Shape::new();
        for code in 0x2500..=0x259f {
            let char = char::from_u32(code).unwrap();
            let drawn = draw(&mut shape, char, 0.0, [8.0, 16.0], Color::WHITE);
            let left_to_font = "┄┅┆┇┈┉┊┋╌╍╎╏╱╲╳".contains(char);
            assert_eq!(drawn.is_none(), left_to_font, "{char}");
        }
        assert!(draw(&mut shape, 'a', 0.0, [8.0, 16.0], Color::WHITE).is_none());
    }
}
