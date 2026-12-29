//! The images that programs show in a terminal. Ghostty keeps them and knows where they go.

use std::collections::HashMap;
use std::sync::Once;

use libghostty_vt::kitty::graphics::{Graphics, ImageFormat};
use libghostty_vt::render::{ImageIterator, ImageLayer, ImageProtocol, Snapshot};
use libghostty_vt::sys::{PNG_DECODER, RustPngDecoder};
use rune::{El, Pixels, el};

type Result<T> = libghostty_vt::error::Result<T>;

/// How much of them a terminal keeps, in bytes.
pub const MOST: u64 = 128 * 1024 * 1024;

/// Has to run before anything else of Ghostty's library.
pub fn decode_pngs() {
    static DECODER: RustPngDecoder = RustPngDecoder::new();
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Err(e) = PNG_DECODER.install(&DECODER) {
            eprintln!("kod: terminals can't show PNG images: {e}");
        }
    });
}

/// An image on the screen, or a part of one. All of it is in pixels.
#[derive(Clone)]
pub struct Placed {
    pixels: Pixels,
    at: [f32; 2],
    size: [f32; 2],
    /// The part of the image that is shown: its place and size.
    part: [f32; 4],
    whole: [f32; 2],
    pub over_text: bool,
}

struct Known {
    generation: u64,
    pixels: Pixels,
    size: [f32; 2],
}

pub struct Images {
    iterator: ImageIterator<'static>,
    known: HashMap<u32, Known>,
}

impl Images {
    pub fn new() -> Result<Self> {
        Ok(Self {
            iterator: ImageIterator::new()?,
            known: HashMap::new(),
        })
    }

    /// The images in view, from the lowest to the highest. `cell` is the size of one in pixels.
    pub fn placed<'s>(
        &'s mut self,
        snapshot: &'s Snapshot<'static, 's>,
        graphics: &Graphics<'_>,
        cell: [u32; 2],
    ) -> Result<Vec<Placed>> {
        let mut found = Vec::new();
        let mut used = Vec::new();
        let mut images = self.iterator.update(snapshot)?;
        while let Some(own) = images.next() {
            if !matches!(own.protocol(), Ok(ImageProtocol::Kitty)) {
                continue;
            }
            let (id, generation) = (own.image_id()?, own.image_generation()?);
            if self
                .known
                .get(&id)
                .is_none_or(|old| old.generation != generation)
            {
                let Some((pixels, size)) = read(graphics, id)? else {
                    continue;
                };
                let known = Known {
                    generation,
                    pixels,
                    size,
                };
                self.known.insert(id, known);
            }
            let known = &self.known[&id];
            used.push(id);
            let place = |at: i32, cell: u32, offset: u32| at as f32 * cell as f32 + offset as f32;
            let layer = own.layer()?;
            let order = match layer {
                ImageLayer::BelowBackground => 0,
                ImageLayer::BelowText => 1,
                _ => 2,
            };
            let placed = Placed {
                pixels: known.pixels.clone(),
                at: [
                    place(own.viewport_col()?, cell[0], own.cell_offset_x()?),
                    place(own.viewport_row()?, cell[1], own.cell_offset_y()?),
                ],
                size: [own.pixel_width()? as f32, own.pixel_height()? as f32],
                part: [
                    own.source_x()? as f32,
                    own.source_y()? as f32,
                    own.source_width()? as f32,
                    own.source_height()? as f32,
                ],
                whole: known.size,
                over_text: order == 2,
            };
            if placed
                .size
                .iter()
                .chain(&placed.part[2..])
                .all(|own| *own > 0.0)
            {
                found.push(((order, own.z()?, id), placed));
            }
        }
        self.known.retain(|id, _| used.contains(id));
        found.sort_by_key(|(order, _)| *order);
        Ok(found.into_iter().map(|(_, placed)| placed).collect())
    }
}

/// The pixels of an image, once all of them are there.
fn read(graphics: &Graphics<'_>, id: u32) -> Result<Option<(Pixels, [f32; 2])>> {
    let Some(image) = graphics.image(id) else {
        return Ok(None);
    };
    let Some(data) = image.data()? else {
        return Ok(None);
    };
    let (width, height) = (image.width()?, image.height()?);
    let rgba: Vec<u8> = match image.format()? {
        ImageFormat::Rgba => data.to_vec(),
        ImageFormat::Rgb => {
            let pixels = data.as_chunks::<3>().0.iter();
            pixels.flat_map(|&[r, g, b]| [r, g, b, 255]).collect()
        }
        ImageFormat::GrayAlpha => {
            let pixels = data.as_chunks::<2>().0.iter();
            pixels.flat_map(|&[own, a]| [own, own, own, a]).collect()
        }
        ImageFormat::Gray => data.iter().flat_map(|&own| [own, own, own, 255]).collect(),
        _ => return Ok(None),
    };
    let pixels = Pixels::from_rgba(width, height, rgba);
    Ok(Some((pixels, [width as f32, height as f32])))
}

impl Placed {
    /// `scale` is the number of pixels in a point, and `left` where the first column is.
    pub fn draw(&self, index: usize, scale: f32, left: f32) -> El {
        let [x, y] = self.at.map(|at| at / scale);
        let [width, height] = self.size.map(|length| length / scale);
        let [part_x, part_y, part_width, part_height] = self.part;
        let (across, down) = (width / part_width, height / part_height);
        let image = el()
            .absolute(-part_x * across, -part_y * down)
            .size(self.whole[0] * across, self.whole[1] * down)
            .pixels(&self.pixels);
        el().key(format!("terminal-image-{index}"))
            .absolute(left + x, y)
            .size(width, height)
            .clip_rounded(0.0)
            .inert()
            .child(image)
    }

    #[cfg(test)]
    pub fn rect(&self) -> [f32; 4] {
        [self.at[0], self.at[1], self.size[0], self.size[1]]
    }
}
