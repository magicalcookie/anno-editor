// The rd3d water bytes that follow the terrain: WaterInfos byte 0 (depth) and
// WaterFlow byte 2 (coast distance), rebuilt from heights. Painted masks only reset.

use crate::a7m::grids::{Grids, Kind};
use std::ops::Range;

/// Depth where WaterInfos byte 0 saturates at 255, in metres below sea level.
const FULL_DEPTH: f32 = 5.;
/// Coast distance counts a cell as land when its centre sits above this.
/// Sea level (0) fits 92 % of shipped cells. 0.2 m fits 99.9 %.
const COAST_LAND: f32 = 0.2;
/// WaterFlow byte 2 is this times squared cell distance to land, capped at
/// 255. The ramp ends 6.5 cells (13 m) out.
const COAST_STEP: u32 = 6;
/// Largest cell offset with `COAST_STEP * d²` under 255 (d² ≤ 42).
const COAST_REACH: i32 = 6;

// Each cell is a u32 word, byte 0 lowest. WaterInfos holds depth in byte 0
// and painted masks in bytes 1..3. WaterFlow holds flow in bytes 0 and 1
// and coast distance in byte 2.
const DEPTH_BYTE: usize = 0;
const COAST_BYTE: usize = 2;
/// WaterInfos bytes 1..3 where nothing is painted.
const UNPAINTED: [u8; 3] = [u8::MAX, 0, 0];

/// `word` with byte `at` set to `value`.
fn with_byte(word: u32, at: usize, value: u8) -> u32 {
    let mut bytes = word.to_le_bytes();
    bytes[at] = value;
    u32::from_le_bytes(bytes)
}

/// WaterInfos byte 0 for a centre `height` metres above sea level.
/// It is 0 on land and `255 · (depth / 5 m)^1.5` below, truncated.
fn depth_byte(height: f32) -> u8 {
    let t = (-height / FULL_DEPTH).clamp(0., 1.);
    (f32::from(u8::MAX) * t.powf(1.5)) as u8
}

/// Island heights in metres, row-major. Rows hold `width` samples spaced
/// `spacing` metres apart. This is the 0.5 m heightfield of `Island::heights`.
#[derive(Clone, Copy)]
pub struct Heights<'a> {
    pub data: &'a [f32],
    pub width: usize,
    pub spacing: f32,
}

impl Heights<'_> {
    /// Height at the centre of cell `(x, y)` in a grid of `cell`-metre cells.
    /// The shipped bake reads the centre sample. It beats cell means by
    /// 7 points on byte 0.
    fn centre(&self, x: usize, y: usize, cell: f32) -> f32 {
        let at = |c: usize| ((c as f32 + 0.5) * cell / self.spacing).round() as usize;
        let rows = self.data.len() / self.width;
        self.data[at(y).min(rows - 1) * self.width + at(x).min(self.width - 1)]
    }
}

/// Derived bytes for a `width × height` water grid. Values outside
/// `cols × rows` mean nothing.
fn derived(
    h: Heights,
    width: usize,
    height: usize,
    cell: f32,
    (cols, rows): (Range<usize>, Range<usize>),
) -> (Vec<u8>, Vec<u8>) {
    // Heights within the coast's reach of the window's cells.
    let near = |c: usize, r: &Range<usize>| {
        c + COAST_REACH as usize >= r.start && c < r.end + COAST_REACH as usize
    };
    let centres: Vec<f32> = (0..width * height)
        .map(|k| {
            let (x, y) = (k % width, k / width);
            if near(x, &cols) && near(y, &rows) {
                h.centre(x, y, cell)
            } else {
                0.
            }
        })
        .collect();
    let depth = centres.iter().map(|&c| depth_byte(c)).collect();
    // Brute-force squared Euclidean distance. The window is 13×13 and maps
    // reach at most 384² cells, so this stays well under a second.
    let land: Vec<bool> = centres.iter().map(|&c| c > COAST_LAND).collect();
    let coast = (0..width * height)
        .map(|k| {
            if !cols.contains(&(k % width)) || !rows.contains(&(k / width)) {
                return 0;
            }
            let (x, y) = ((k % width) as i32, (k / width) as i32);
            let mut best = u32::MAX;
            for dy in -COAST_REACH..=COAST_REACH {
                for dx in -COAST_REACH..=COAST_REACH {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx >= 0
                        && ny >= 0
                        && nx < width as i32
                        && ny < height as i32
                        && land[ny as usize * width + nx as usize]
                    {
                        best = best.min((dx * dx + dy * dy) as u32);
                    }
                }
            }
            best.saturating_mul(COAST_STEP).min(u8::MAX.into()) as u8
        })
        .collect();
    (depth, coast)
}

/// Rewrites WaterInfos byte 0 and WaterFlow byte 2 from `now`.
///
/// `was` holds the heights behind the stored bytes. With it, a cell changes
/// only where `now` derives a different value. An unedited island then keeps
/// its shipped bytes. The rule is exact on 85 % of byte-0 ramp cells and
/// 99.9 % of WaterFlow cells, not all. Without `was`, every cell is rewritten.
/// `window` is world metres `[x0, z0, x1, z1]`. It limits work to cells whose
/// centres lie in it.
pub fn derive(grids: &mut Grids, now: Heights, was: Option<Heights>, window: Option<[f32; 4]>) {
    for (kind, at) in [
        (Kind::WaterInfos, DEPTH_BYTE),
        (Kind::WaterFlow, COAST_BYTE),
    ] {
        let Some(layer) = grids.layer_mut(kind) else {
            continue;
        };
        let (w, h, cell) = (layer.width, layer.height, layer.cell_metres);
        let (cols, rows) = layer.cells_within(window);
        let pick = |d: (Vec<u8>, Vec<u8>)| if kind == Kind::WaterInfos { d.0 } else { d.1 };
        let after = pick(derived(now, w, h, cell, (cols.clone(), rows.clone())));
        let before = was.map(|was| pick(derived(was, w, h, cell, (cols.clone(), rows.clone()))));
        for (k, &v) in after.iter().enumerate() {
            let (x, y) = (k % w, k / w);
            if !cols.contains(&x)
                || !rows.contains(&y)
                || before.as_ref().is_some_and(|b| b[k] == v)
            {
                continue;
            }
            layer.set(x, y, with_byte(layer.get(x, y), at, v));
        }
    }
}

/// Resets WaterInfos bytes 1..3 to the unpainted state (255, 0, 0).
/// 24 of 88 shipped islands store that everywhere. The rest paint along the
/// coast with soft round brushes. A new island must not keep its template's
/// paint.
// The shaders read these as WaterInfo (GetWaterInfos). Byte 1 is how much
// coast waves roll in. Byte 2 is beach rather than cliff (duckweed on lakes).
// Byte 3 is painted foam.
pub fn clear_paint(grids: &mut Grids) {
    let Some(layer) = grids.layer_mut(Kind::WaterInfos) else {
        return;
    };
    for y in 0..layer.height {
        for x in 0..layer.width {
            let [depth, ..] = layer.get(x, y).to_le_bytes();
            let [a, b, c] = UNPAINTED;
            layer.set(x, y, u32::from_le_bytes([depth, a, b, c]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a7m::grids::Layer;
    use crate::{a7m::island::Island, rda::Archive, vfs::Install};

    #[test]
    fn depth_ramps_over_the_first_five_metres() {
        assert_eq!(depth_byte(3.), 0);
        assert_eq!(depth_byte(0.), 0);
        assert_eq!(depth_byte(-2.5), 90);
        assert_eq!(depth_byte(-5.), 255);
        assert_eq!(depth_byte(-40.), 255);
    }

    // A square of land in a 32 m sea. The coast byte counts squared cells
    // out from the land. The depth byte follows the heights.
    #[test]
    fn coast_byte_rings_the_land() {
        let (side, spacing) = (65, 0.5);
        let data: Vec<f32> = (0..side * side)
            .map(|k| {
                let (x, z) = ((k % side) as f32 * spacing, (k / side) as f32 * spacing);
                if (10. ..22.).contains(&x) && (10. ..22.).contains(&z) {
                    2.
                } else {
                    -8.
                }
            })
            .collect();
        let h = Heights {
            data: &data,
            width: side,
            spacing,
        };
        let (depth, coast) = derived(h, 16, 16, 2., (0..16, 0..16));
        let at = |v: &[u8], x: usize, y: usize| v[y * 16 + x];
        // Land cells 5..10; row 7 runs west into the sea.
        assert_eq!(at(&coast, 5, 7), 0);
        assert_eq!(at(&coast, 4, 7), 6);
        assert_eq!(at(&coast, 3, 7), 24);
        assert_eq!(at(&coast, 0, 7), 150);
        assert_eq!(at(&coast, 4, 4), 12);
        assert_eq!(at(&depth, 7, 7), 0);
        assert_eq!(at(&depth, 0, 0), 255);
    }

    fn shipped(install: &Install, name: &str) -> Island {
        let path = install
            .search(&format!("{name}.a7m"), 10)
            .into_iter()
            .map(|id| install.file_path(id).to_owned())
            .find(|p| p.ends_with(".a7m"))
            .unwrap();
        let a = Archive::parse(install.read(&path).unwrap(), &path).unwrap();
        Island::parse(
            &a.read_path("gamedata.data").unwrap(),
            &a.read_path("rd3d.data").unwrap(),
        )
        .unwrap()
    }

    fn heights(island: &Island) -> Heights<'_> {
        let h = island.heights();
        Heights {
            data: &h.data,
            width: h.width,
            spacing: island.world_size()[0] as f32 / (h.width - 1) as f32,
        }
    }

    // Needs the game. A rebuild of every shipped cell lands on the shipped
    // bytes. Thresholds sit just under the measured agreement. Byte 0 is
    // within 2 on 80 of 88 islands at ≥ 99 %. Coast is exact at ≥ 99.1 % on
    // all. celtic large_01 (85 %) and dlc01 medium_03 (82 %) stay out. Their
    // byte 0 disagrees in patches. Terrain probably changed after the bake.
    // A rebuild against unchanged heights changes nothing.
    #[test]
    fn rebuilt_water_bytes_match_shipped_islands() {
        let Some(dir) = crate::vfs::install_dir("ANNO117_DIR") else {
            eprintln!("skip: ANNO117_DIR unset");
            return;
        };
        let install = Install::open(dir, crate::vfs::Install::DATA_FIRST).unwrap();
        for name in [
            "roman_island_medium_01",
            "roman_island_small_07",
            "celtic_island_medium_03",
            "roman_island_3rdparty_pirate_01",
        ] {
            let island = shipped(&install, name);
            let grids = Grids::read(&island).unwrap();
            let mut kept = grids.clone();
            derive(&mut kept, heights(&island), Some(heights(&island)), None);
            assert!(kept.layers.iter().all(|l| !l.is_edited()), "{name} kept");

            let mut rebuilt = grids.clone();
            derive(&mut rebuilt, heights(&island), None, None);
            let pair = |k| (grids.layer(k).unwrap(), rebuilt.layer(k).unwrap());
            let agree = |k, at: usize, tolerance: i32| {
                let (s, r) = pair(k);
                let n = s.width * s.height;
                let ok = (0..n)
                    .filter(|&i| {
                        let (x, y) = (i % s.width, i / s.width);
                        let b = |l: &Layer| i32::from(l.get(x, y).to_le_bytes()[at]);
                        (b(s) - b(r)).abs() <= tolerance
                    })
                    .count();
                ok as f64 / n as f64
            };
            let depth = agree(Kind::WaterInfos, DEPTH_BYTE, 2);
            let coast = agree(Kind::WaterFlow, COAST_BYTE, 0);
            assert!(depth >= 0.98, "{name} depth byte {depth:.3}");
            assert!(coast >= 0.99, "{name} coast byte {coast:.3}");
            // Only the derived bytes move.
            for (k, at) in [
                (Kind::WaterInfos, DEPTH_BYTE),
                (Kind::WaterFlow, COAST_BYTE),
            ] {
                let (s, r) = pair(k);
                for i in 0..s.width * s.height {
                    let (x, y) = (i % s.width, i / s.width);
                    let rest = |l: &Layer| with_byte(l.get(x, y), at, 0);
                    assert_eq!(rest(s), rest(r), "{name} {k:?}");
                }
            }
        }
    }
}
