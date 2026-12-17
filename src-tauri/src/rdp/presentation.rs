//! Bounded dirty tiles avoid a single large rectangle between distant updates.
const TILE: u16 = 128;
pub type Rect = (u16, u16, u16, u16);

pub struct DirtyTiles {
    width: u16,
    height: u16,
    columns: usize,
    tiles: Vec<bool>,
}

impl DirtyTiles {
    pub fn new(width: u16, height: u16) -> Self {
        let columns = usize::from(width.div_ceil(TILE));
        Self {
            width,
            height,
            columns,
            tiles: vec![false; columns * usize::from(height.div_ceil(TILE))],
        }
    }

    // Caller has checked the inclusive rectangle against the negotiated desktop.
    pub fn mark(&mut self, left: u16, top: u16, right: u16, bottom: u16) {
        for y in top / TILE..=bottom / TILE {
            for x in left / TILE..=right / TILE {
                self.tiles[usize::from(y) * self.columns + usize::from(x)] = true;
            }
        }
    }

    pub fn take(&mut self, full: bool) -> Vec<Rect> {
        if full {
            self.tiles.fill(false);
            return vec![(0, 0, self.width, self.height)];
        }
        let mut rects = Vec::new();
        for (row, tiles) in self.tiles.chunks_mut(self.columns).enumerate() {
            let mut x = 0;
            while x < tiles.len() {
                if !tiles[x] {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < tiles.len() && tiles[x] {
                    tiles[x] = false;
                    x += 1;
                }
                let left = start as u16 * TILE;
                let top = row as u16 * TILE;
                rects.push((
                    left,
                    top,
                    (x as u16 * TILE).min(self.width) - left,
                    TILE.min(self.height - top),
                ));
            }
        }
        rects
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distant_changes_do_not_copy_the_space_between() {
        let mut dirty = DirtyTiles::new(3840, 2160);
        dirty.mark(0, 0, 15, 15);
        dirty.mark(3824, 2144, 3839, 2159);
        let rects = dirty.take(false);
        let pixels: usize = rects
            .iter()
            .map(|r| usize::from(r.2) * usize::from(r.3))
            .sum();
        assert_eq!(rects.len(), 2);
        assert!(pixels < 3840 * 2160 / 100);
        assert!(dirty.take(false).is_empty());
    }

    #[test]
    fn full_damage_is_nonoverlapping_and_bounded_at_maximum_size() {
        let mut dirty = DirtyTiles::new(4096, 2400);
        dirty.mark(0, 0, 4095, 2399);
        let rects = dirty.take(false);
        assert_eq!(
            rects
                .iter()
                .map(|r| usize::from(r.2) * usize::from(r.3))
                .sum::<usize>(),
            4096 * 2400
        );
        assert!(rects.len() <= 640);
        dirty.mark(0, 0, 4095, 2399);
        assert_eq!(dirty.take(true), vec![(0, 0, 4096, 2400)]);
        assert!(dirty.take(false).is_empty());
    }
}
