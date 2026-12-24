//! Squarified treemap: layout in physical pixels, then painted once into an RGBA image.
use crate::scan::{Kind, Tree};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

pub struct Block {
    pub area: Area,
    pub node: u32,
    kind: Kind,
}

pub struct Folder {
    pub area: Area,
    pub node: u32,
    /// height of the title strip, 0 when the folder is too small for one
    pub title: f32,
}

pub struct Map {
    pub width: u32,
    pub height: u32,
    pub blocks: Vec<Block>,
    pub folders: Vec<Folder>,
}

pub const BACKGROUND: [u8; 3] = [0x12, 0x14, 0x18];
const TITLE: [u8; 3] = [0x2a, 0x2e, 0x36];

pub fn color(kind: Kind) -> [u8; 3] {
    match kind {
        Kind::Video => [0x33, 0x8c, 0xed],
        Kind::Archive => [0xe7, 0x66, 0x24],
        Kind::Image => [0x00, 0xa8, 0x88],
        Kind::Audio => [0xd2, 0x8e, 0x05],
        Kind::Document => [0xe2, 0x4d, 0x8b],
        Kind::Code => [0x0a, 0xac, 0x23],
        Kind::Program => [0x98, 0x87, 0xef],
        Kind::Other => [0x7c, 0x82, 0x8c],
    }
}

impl Map {
    pub fn new(tree: &Tree, width: u32, height: u32, scale: f32) -> Map {
        let mut map = Map { width, height, blocks: Vec::new(), folders: Vec::new() };
        if tree.nodes[0].size > 0 {
            map.folder(tree, 0, Area { x: 0.0, y: 0.0, w: width as f32, h: height as f32 }, scale);
        }
        map
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<u32> {
        let block = self.blocks.iter().find(|b| b.area.contains(x, y)).map(|b| b.node);
        // folders come after the folder they are in
        block.or_else(|| self.folders.iter().rev().find(|f| f.area.contains(x, y)).map(|f| f.node))
    }

    /// Where `node` is, or the nearest folder around it that is big enough to be on the map.
    pub fn find(&self, tree: &Tree, mut node: u32) -> Option<Area> {
        loop {
            let folder = self.folders.iter().find(|f| f.node == node).map(|f| f.area);
            if let Some(area) = folder.or_else(|| self.blocks.iter().find(|b| b.node == node).map(|b| b.area)) {
                return Some(area);
            }
            if node == 0 {
                return None;
            }
            node = tree.nodes[node as usize].parent;
        }
    }

    fn block(&mut self, tree: &Tree, node: u32, area: Area) {
        // a folder too small to open takes the colour of its biggest file
        let mut biggest = node;
        while tree.nodes[biggest as usize].is_dir {
            match tree.children(biggest).first() {
                Some(&c) => biggest = c,
                None => break,
            }
        }
        self.blocks.push(Block { area, node, kind: tree.nodes[biggest as usize].kind });
    }

    fn folder(&mut self, tree: &Tree, node: u32, area: Area, scale: f32) {
        if area.w < 6.0 || area.h < 6.0 {
            return self.block(tree, node, area);
        }
        let title = if node != 0 && area.w >= 70.0 * scale && area.h >= 72.0 * scale { (18.0 * scale).round() } else { 0.0 };
        self.folders.push(Folder { area, node, title });
        let edge = if title > 0.0 { scale.round() } else { 0.0 };
        let mut left = Area { x: area.x + edge, y: area.y + title, w: area.w - 2.0 * edge, h: area.h - title - edge };

        let children = tree.children(node);
        let size = |c: u32| tree.nodes[c as usize].size as f64;
        let mut bytes: f64 = children.iter().map(|&c| size(c)).sum();
        let mut rest = &children[..];
        while !rest.is_empty() && bytes > 0.0 {
            // sizes add up to `bytes`, which fills `left`
            let per_byte = left.w as f64 * left.h as f64 / bytes;
            if size(rest[0]) * per_byte < 1.0 {
                // everything that remains is smaller than a pixel: one block standing for the folder
                self.blocks.push(Block { area: left, node, kind: Kind::Other });
                return;
            }
            let side = left.w.min(left.h) as f64;
            // squarify: take children into this strip while the worst shape in it gets better
            let (mut count, mut sum, mut worst) = (0, 0.0, f64::INFINITY);
            for &c in rest {
                let next = sum + size(c) * per_byte;
                let ratio = |a: f64| (side * side * a / (next * next)).max(next * next / (side * side * a));
                let shape = ratio(size(rest[0]) * per_byte).max(ratio((size(c) * per_byte).max(1e-9)));
                if shape > worst {
                    break;
                }
                (count, sum, worst) = (count + 1, next, shape);
            }
            let (strip, after) = rest.split_at(count);
            let thick = if after.is_empty() { left.w.max(left.h) } else { (sum / side) as f32 };
            let tall = left.w >= left.h; // the strip stands on the left, or lies on top
            let mut at = 0.0;
            for &c in strip {
                let long = (size(c) * per_byte / sum * side) as f32;
                let area = if tall {
                    Area { x: left.x, y: left.y + at, w: thick, h: long }
                } else {
                    Area { x: left.x + at, y: left.y, w: long, h: thick }
                };
                at += long;
                if tree.nodes[c as usize].is_dir { self.folder(tree, c, area, scale) } else { self.block(tree, c, area) }
            }
            if tall {
                left.x += thick;
                left.w = (left.w - thick).max(0.0);
            } else {
                left.y += thick;
                left.h = (left.h - thick).max(0.0);
            }
            bytes -= strip.iter().map(|&c| size(c)).sum::<f64>();
            rest = after;
        }
    }

    pub fn paint(&self) -> Vec<u8> {
        let (width, height) = (self.width as usize, self.height as usize);
        let mut out = vec![0u8; width * height * 4];
        let mut fill = |area: Area, color: [u8; 3], shaded: bool| {
            let (x0, x1) = ((area.x.round() as usize).min(width), ((area.x + area.w).round() as usize).min(width));
            let (y0, y1) = ((area.y.round() as usize).min(height), ((area.y + area.h).round() as usize).min(height));
            // a dark line between blocks, once they are big enough to spare a pixel
            let x1 = if x1 - x0 > 3 { x1 - 1 } else { x1 };
            let y1 = if y1 - y0 > 3 { y1 - 1 } else { y1 };
            if x0 >= x1 {
                return;
            }
            for y in y0..y1 {
                // lighter at the top, darker at the bottom
                let light = if shaded { 0.98 - 0.30 * (y - y0) as f32 / (y1 - y0) as f32 } else { 1.0 };
                let [r, g, b] = color.map(|c| (c as f32 * light) as u8);
                for pixel in out[(y * width + x0) * 4..(y * width + x1) * 4].as_chunks_mut::<4>().0 {
                    *pixel = [r, g, b, 255];
                }
            }
        };
        fill(Area { x: 0.0, y: 0.0, w: width as f32 + 1.0, h: height as f32 + 1.0 }, BACKGROUND, false);
        for f in &self.folders {
            if f.title > 0.0 {
                fill(f.area, TITLE, false);
                fill(Area { y: f.area.y + f.title, h: f.area.h - f.title, ..f.area }, BACKGROUND, false);
            }
        }
        for b in &self.blocks {
            fill(b.area, color(b.kind), true);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::{Progress, scan};

    #[test]
    fn blocks_fill_the_map_without_overlap() {
        // the toolchain's own folder: many sizes, always there when testing
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let tree = scan(root, &Progress::new()).unwrap().unwrap();
        for (w, h) in [(1200, 400), (300, 900), (5, 5), (1, 1)] {
            let map = Map::new(&tree, w, h, 1.0);
            assert_eq!(map.paint().len(), (w * h * 4) as usize);
            let mut hits = vec![0u8; (w * h) as usize];
            for b in &map.blocks {
                let a = b.area;
                assert!(a.x >= -0.1 && a.y >= -0.1 && a.x + a.w <= w as f32 + 0.1 && a.y + a.h <= h as f32 + 0.1, "{a:?}");
                for y in a.y.round() as u32..((a.y + a.h).round() as u32).min(h) {
                    for x in a.x.round() as u32..((a.x + a.w).round() as u32).min(w) {
                        hits[(y * w + x) as usize] += 1;
                    }
                }
            }
            // rounding may share a pixel on an edge; real overlap would be many
            assert!(hits.iter().filter(|&&n| n > 1).count() <= hits.len() / 50);
            assert!(map.hit(w as f32 / 2.0, h as f32 / 2.0).is_some());
        }
        let map = Map::new(&tree, 1200, 400, 1.0);
        let last = tree.nodes.len() as u32 - 1;
        assert!(map.find(&tree, last).is_some());
    }
}
