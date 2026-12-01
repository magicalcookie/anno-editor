// New islands. This file holds shipped sizes, wizard settings, and the build
// from a shipped island to a blank island at a new path. Games that cannot
// blank an island (2070) start from a copy.
//
// A shipped island is the skeleton. Its gamedata and rd3d files carry size-
// bound managers this code does not build yet. All seen and gameplay layers
// get replaced. A save writes each terrain file. No file at the new path is
// a shipped file.
use super::{IslandEditor, Shading, grids, tint};
use crate::terrain;
use anno_core::game::{Islands, Module};
use anno_formats::{
    a7m::{
        grids::{Grids, Kind},
        tint::TintMap,
        water,
    },
    vfs::Install,
};
use anyhow::{Context as _, Result, ensure};
use gpui_editor_kit::{
    heightfield::{Brush, Falloff, Grid, Heightfield},
    history::History,
    texture::Texture,
};
use std::{collections::BTreeMap, sync::Arc};

/// A shipped island that can act as the skeleton for one size.
pub use anno_core::game::ShippedIsland as Skeleton;

/// Starting terrain shape for a new island.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// Sea floor at each point. The user sculpts or imports from scratch.
    Sea,
    /// A low round plateau with a beach. It is ready to sculpt.
    Plateau,
    /// The plateau with rolling hills.
    Hills,
    /// Empty sea, then the World Machine dialog opens on the new island so
    /// its first build shapes it.
    WorldMachine,
    /// The shipped island as-is, under the new name. Games whose islands
    /// cannot clear use this start. See `offered`.
    Copy,
}

impl Start {
    pub const ALL: [(Start, &'static str); 4] = [
        (Start::Sea, "Empty sea"),
        (Start::Plateau, "Plateau"),
        (Start::Hills, "Hills"),
        (Start::WorldMachine, "World Machine"),
    ];
    pub const COPY: [(Start, &'static str); 1] = [(Start::Copy, "Copy of the island")];

    /// Lists starts New island can offer for `module`. A blank island is a
    /// cleared a7m island. An own-format file, such as 2070's, ties coast
    /// lines, lakes, rivers, AI points, and animal layers to its ground. Its
    /// codec carries those layers but cannot lay them again. It starts as a copy.
    pub fn offered(module: &dyn Module) -> &'static [(Start, &'static str)] {
        match module.islands().is_some_and(|i| i.codec().own().is_some()) {
            true => &Self::COPY,
            false => &Self::ALL,
        }
    }
}

/// Settings the New island wizard collects.
#[derive(Clone, Debug)]
pub struct Spec {
    pub name: String,
    pub skeleton: Skeleton,
    pub start: Start,
    pub listing: crate::project::Listing,
}

/// Sea floor height for a blank island, in metres. Shipped open sea sits
/// near −6 to −10.
const SEA_FLOOR: f32 = -8.;
/// Plateau top above sea level, metres.
const PLATEAU: f32 = 4.;
/// How far water and active area reach past land, in metres. Shipped islands
/// mark this shallow coast band as island ground.
const COAST_BAND: f32 = 12.;

/// Lists one skeleton per shipped island size. It keys by region, then size.
/// The first island by path wins each key.
pub fn skeletons(
    module: &dyn Module,
    install: &Install,
    assets: Option<&anno_formats::assets::Assets>,
) -> Vec<Skeleton> {
    let mut by_size: BTreeMap<(String, [u32; 2]), Skeleton> = BTreeMap::new();
    for s in islands(module, install, assets)
        .into_iter()
        .filter(|s| s.pool)
    {
        by_size.entry((s.region.clone(), s.world)).or_insert(s);
    }
    by_size.into_values().collect()
}

/// Lists each shipped island by path, as the module reports them.
pub fn islands(
    module: &dyn Module,
    install: &Install,
    assets: Option<&anno_formats::assets::Assets>,
) -> Vec<Skeleton> {
    (module.islands()).map_or_else(Vec::new, |i| i.shipped(install, assets))
}

/// Makes a file-safe island name. It keeps lowercase ASCII letters, digits,
/// and `_`. Other chars become `_`.
pub fn file_name(name: &str) -> String {
    let mut out: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    out.truncate(48);
    out
}

/// Virtual path for a new island. The codec places it by the shipped islands
/// of its region. A codec with no new-island support returns an empty path.
pub fn island_path(islands: &dyn Islands, region: &str, name: &str) -> String {
    (islands.codec())
        .island_path(islands.rules(), region, &file_name(name))
        .unwrap_or_default()
}

/// `EnvironmentGRid` values for land and sea. Land grids write them as
/// terrain changes land cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LandEnv {
    pub ground: u32,
    pub sea: u32,
}

impl IslandEditor {
    pub(super) fn land_environment(&self) -> LandEnv {
        let profile = self.rules();
        let region = self.region();
        let ground = (profile.land_environments.iter())
            .find(|(r, _)| *r == region)
            .map_or(profile.environments.meadow, |&(_, env)| env);
        LandEnv {
            ground: profile.environment_value(ground),
            sea: profile.environment_value(profile.environments.sea),
        }
    }

    /// Builds the island for `spec` on its skeleton island.
    pub fn create(module: &'static dyn Module, install: &Install, spec: &Spec) -> Result<Self> {
        let name = file_name(&spec.name);
        ensure!(
            !name.is_empty() && name.chars().any(|c| c != '_'),
            "the island needs a name"
        );
        let islands = module.islands().context("this game has no islands")?;
        let rules = islands.rules();
        let path = island_path(islands, &spec.skeleton.region, &spec.name);
        ensure!(
            !install.exists(&path),
            "{path} already exists in the game or the mod project"
        );
        let mut editor = Self::load(module, install, &spec.skeleton.path)
            .with_context(|| format!("skeleton {}", spec.skeleton.path))?;
        if spec.start == Start::Copy {
            editor.copy_as(path);
            editor.listing = spec.listing.clone();
            return Ok(editor);
        }
        editor.blank(path, spec.start);
        if rules.regional_prop_set
            && let Some(sets) = &editor.prop_sets
            && let Some(name) = sets
                .choices(editor.rules(), &editor.region())
                .into_iter()
                .find(|n| !matches!(*n, "Default" | "None"))
        {
            editor.island.doc.session.vegetation_prop_set = name.to_owned();
        }
        editor.listing = spec.listing.clone();
        Ok(editor)
    }

    /// Turns the open shipped island into a new island at `path`. It keeps all
    /// island data. With no edits, a save writes the source file as-is.
    fn copy_as(&mut self, path: String) {
        self.say(
            format!(
                "New island, copied from {}: shape it, then save with Ctrl S",
                self.path
            ),
            false,
        );
        self.path = path;
        self.history = History::new(false);
        self.is_new = true;
    }

    /// Clears each seen and gameplay layer. The result is a blank island at
    /// `path`.
    fn blank(&mut self, path: String, start: Start) {
        self.path = path;
        if let Some(source) = self.island.a7m_mut() {
            source.mark_unshipped();
        }
        let size = self.island.doc.field.grid.size()[0];
        shape(Arc::make_mut(&mut self.island.doc.field), start);

        self.island.doc.props.clear();
        // TODO(alex): Shipped islands carry markers such as spawn points,
        // pier sites, and coast paths. The game may need some of them. Place
        // them once registration work shows which ones are required.
        Arc::make_mut(&mut self.island.doc.objects).clear();
        self.selection.clear();

        let names = &self.rules().ground_names;
        if let Some(m) = &mut self.island.doc.materials {
            // Paint one ground material in all cells. Use the game's base
            // material. Else use the set's first non-rock material.
            let files = (self.palette.iter())
                .flat_map(|p| p.materials.iter().map(|(&id, m)| (id, m.file.as_str())));
            let named = names.pick(names.painted("island base"), files.clone());
            let base = named
                .or_else(|| {
                    files
                        .clone()
                        .find(|(_, f)| !f.contains("/rock/"))
                        .map(|(id, _)| id)
                })
                .unwrap_or(1);
            if named.is_none() {
                self.message = Some((
                    "No base ground named for this game: the new island starts on its set's first non-rock material".into(),
                    false,
                ));
            }
            let all = Brush {
                radius: size * 2.,
                strength: 1.,
                falloff: Falloff::Constant,
                ..Brush::default()
            };
            m.paint([size / 2., size / 2.], &all, base);
            self.paint = base;
        }

        self.island.doc.tint = Some(Arc::new(TintMap::neutral(tint::WORK_LEVEL, self.world())));
        // No shipped tint exists at this path. Each save bakes tint in full.
        self.tint_loaded = None;

        if let Some(g) = &mut self.island.doc.grids {
            let g = Arc::make_mut(g);
            for kind in grids::PAINTABLE {
                // Still water reads as 0x7f7f. `derive_land` sets the coast byte next.
                let blank = if kind == Kind::WaterFlow { 0x7f7f } else { 0 };
                if let Some(layer) = g.layer_mut(kind) {
                    for y in 0..layer.height {
                        for x in 0..layer.width {
                            layer.set(x, y, blank);
                        }
                    }
                }
            }
            // Clear template shore paint. It tracks the old coast line.
            water::clear_paint(g);
        }
        let environment = self.land_environment();
        derive_land(&mut self.island.doc, environment);
        // Areas must track new land too. Else the template island's areas
        // stay. Slope decides where ground is buildable.
        self.derive_areas_from_slope();

        self.shipped = terrain::ShippedMeshes::empty(size);
        self.shipped_meshes.clear();
        self.layers.shipped = false;
        self.map = None;
        if self.shading == Shading::Map {
            self.shading = Shading::Ground;
        }
        self.ground_stale = true;
        // Mark the splat stale. It still holds template materials. The view
        // would else show ground the saved island lacks.
        self.splat_stale = true;
        self.history = History::new(false);
        self.island.next_id = 1;
        self.is_new = true;
        self.load_log.clear();
        self.rebuild_tiles(None);
        self.say(
            "New island: sculpt or import terrain, then save with Ctrl S. Land and buildable areas follow the terrain (Terrain → Rebuild land and buildable areas)",
            false,
        );
    }

    /// Rebuilds land and sea, active area, and ambience from heights. The
    /// whole change forms one undo step.
    pub fn derive_land(&mut self) {
        if self.island.doc.grids.is_none() {
            return self.say("This island has no grids", true);
        }
        self.checkpoint();
        let environment = self.land_environment();
        derive_land(&mut self.island.doc, environment);
        // Areas must track new land too. Else the template island's areas
        // stay. Slope decides where ground is buildable.
        self.derive_areas_from_slope();
        self.rebuild_tiles(None);
        self.say(
            "Land, active area and environment follow the terrain",
            false,
        );
    }
}

/// Writes starting heights into `field`. Shapes are radial. A small low-
/// frequency wobble keeps coasts off a perfect circle.
fn shape(field: &mut Heightfield, start: Start) {
    let g = field.grid;
    let size = g.size()[0];
    for z in 0..g.depth {
        for x in 0..g.width {
            let [wx, wz] = g.world(x, z);
            field.heights[z * g.width + x] = start_height(wx, wz, size, start);
        }
    }
}

/// Starting height at world point `wx, wz` on a `size` metre map. `shape`
/// and the wizard preview both sample this. The sketch then matches terrain.
fn start_height(wx: f32, wz: f32, size: f32, start: Start) -> f32 {
    let c = size / 2.;
    let (dx, dz) = (wx - c, wz - c);
    let angle = dz.atan2(dx);
    let wobble = 0.06 * (3. * angle).sin() + 0.04 * (5. * angle + 1.3).sin();
    // 0 at the centre, 1 at the intended coast.
    let d = (dx.hypot(dz) / (size * 0.36)) * (1. - wobble);
    let land = 1. - smoothstep(0.85, 1.1, d);
    let hills = if start == Start::Hills {
        let n = (wx * 0.035).sin() * (wz * 0.03 + 0.7).cos()
            + 0.5 * (wx * 0.07 + 2.).cos() * (wz * 0.08).sin();
        (n * 0.5 + 0.5) * 9. * (1. - smoothstep(0.3, 0.85, d))
    } else {
        0.
    };
    match start {
        Start::Sea | Start::WorldMachine | Start::Copy => SEA_FLOOR,
        Start::Plateau | Start::Hills => SEA_FLOOR + (PLATEAU - SEA_FLOOR) * land + hills,
    }
}

/// Preview colour for ground at `y` metres, with no shading. Low ground is
/// beach sand, then green. High ground runs olive to dry brown. The wizard's
/// height key uses the same ramp.
pub fn land_color(y: f32) -> [f32; 3] {
    if y < 1.2 {
        return [210., 192., 140.];
    }
    let lift = ((y - 1.2) / (PLATEAU + 8.)).clamp(0., 1.);
    [92. + 70. * lift, 138. - 10. * lift, 66. - 6. * lift]
}

/// A `side` × `side` RGBA sketch of starting terrain on a `size` metre map.
/// North is up. Sea darkens with depth. Beach follows. Grass takes light from
/// the north-west, so plateau and hills read apart.
pub fn start_preview(start: Start, size: f32, side: u32) -> Vec<u8> {
    let n = side as usize;
    let step = size / side as f32;
    let h = |x: usize, z: usize| {
        start_height(
            (x as f32 + 0.5) * step,
            (z as f32 + 0.5) * step,
            size,
            start,
        )
    };
    let heights: Vec<f32> = (0..n * n).map(|i| h(i % n, i / n)).collect();
    let at = |x: usize, z: usize| heights[z.min(n - 1) * n + x.min(n - 1)];
    let mut rgba = Vec::with_capacity(n * n * 4);
    for z in 0..n {
        for x in 0..n {
            let y = at(x, z);
            let [r, g, b] = if y < -0.3 {
                // Deep water is dark. The sea floor gets the darkest blue.
                let t = ((y - SEA_FLOOR) / -SEA_FLOOR).clamp(0., 1.);
                [
                    (22. + 30. * t) as u8,
                    (60. + 50. * t) as u8,
                    (88. + 50. * t) as u8,
                ]
            } else if y < 1.2 {
                [210, 192, 140]
            } else {
                // Light comes from the north-west. Slopes get extra weight.
                // At true scale a plateau and soft hills both read as flat
                // green. The preview is how a user picks a start.
                let dx = at(x + 1, z) - at(x.saturating_sub(1), z);
                let dz = at(x, z + 1) - at(x, z.saturating_sub(1));
                // Use a smooth cap. A hard clamp put steep slopes at one
                // limit. It left a straight seam on each ridge.
                let shade = 1. - 0.5 * ((dx + dz) * 1.2 / step).tanh();
                let mut c = land_color(y).map(|v| v * shade);
                // Draw a contour each 2 m. Rings mark plateau edges and hills.
                // Flat ground gets no ring.
                let band = |y: f32| (y / 2.).floor();
                if band(y) != band(at(x + 1, z)) || band(y) != band(at(x, z + 1)) {
                    c = c.map(|v| v * 0.72);
                }
                c.map(|v| v.clamp(0., 255.) as u8)
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

/// Derives water, active area, environment, and water render bytes from
/// heights. Water includes island ground in the coast band. Render bytes
/// come from `anno_formats::a7m::water`.
pub(super) fn derive_land(doc: &mut super::Doc, land_env: LandEnv) {
    doc.land_heights = doc.field.clone();
    let Some(g) = &mut doc.grids else { return };
    let g = Arc::make_mut(g);
    derive_land_grids(g, &doc.field, land_env, None);
}

/// Reach of a height change in land grids, in metres. It must cover the
/// active band at twice the coast band plus one cell. It must also cover the
/// water grid's 13 m coast ramp. The value leaves spare room past both.
const LAND_REACH: f32 = COAST_BAND * 2. + 16.;
/// Reach of a height change in area grids. Slope patches under `MIN_PATCH`
/// m² can flip as a whole. A touched patch can span this far from the edit.
const AREA_REACH: f32 = LAND_REACH + super::harbour::MIN_PATCH as f32 + 8.;

/// Merges terrain-derived grid changes into `doc`. Cells painted by hand stay.
pub(super) fn sync_land(
    doc: &mut super::Doc,
    coasts: &[Vec<anno_core::island::objects::PathPoint>],
    land_env: LandEnv,
) -> bool {
    let Some(grids) = &mut doc.grids else {
        return false;
    };
    let Some(changes) = LandChanges::between(
        doc.field.grid,
        &doc.land_heights.heights,
        &doc.field.heights,
        grids,
        coasts,
        land_env,
    ) else {
        return false;
    };
    changes.apply(Arc::make_mut(grids));
    doc.land_heights = doc.field.clone();
    true
}

/// Grid layers that `sync_land` derives from heights.
const DERIVED: [Kind; 6] = [
    Kind::Water,
    Kind::ActiveMap,
    Kind::Environment,
    Kind::WaterFlow,
    Kind::WaterInfos,
    Kind::AreaIds,
];

/// Land-grid cell writes from a height change. Each entry is (layer, x, y,
/// value). Code builds the list from snapshots off the UI thread. It applies
/// the list on the UI thread.
#[derive(Default)]
pub(crate) struct LandChanges(Vec<(Kind, usize, usize, u32)>);

impl LandChanges {
    /// Diffs land grids derived from `now` against grids derived from `was`.
    /// Equal heights return `None`.
    ///
    /// Each derived cell reads heights in a fixed reach only. The code can
    /// derive just the changed bounds plus that reach. A full-island pass,
    /// run twice, took 375 ms per stroke release on a 1 km island.
    pub(super) fn between(
        grid: Grid,
        was: &[f32],
        now: &[f32],
        grids: &Grids,
        coasts: &[Vec<anno_core::island::objects::PathPoint>],
        land_env: LandEnv,
    ) -> Option<Self> {
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for (k, (a, b)) in was.iter().zip(now).enumerate() {
            if a != b {
                let p = grid.world(k % grid.width, k / grid.width);
                lo = [lo[0].min(p[0]), lo[1].min(p[1])];
                hi = [hi[0].max(p[0]), hi[1].max(p[1])];
            }
        }
        if lo[0] > hi[0] {
            return None;
        }
        let around = |r: f32| Some([lo[0] - r, lo[1] - r, hi[0] + r, hi[1] + r]);
        Some(Self::within(
            grid,
            was,
            now,
            grids,
            coasts,
            land_env,
            around(LAND_REACH),
            around(AREA_REACH),
        ))
    }

    /// Core of `between`. It derives land grids in `land_window` and areas
    /// in `area_window`. `None` means all cells.
    #[allow(clippy::too_many_arguments)]
    fn within(
        grid: Grid,
        was: &[f32],
        now: &[f32],
        grids: &Grids,
        coasts: &[Vec<anno_core::island::objects::PathPoint>],
        land_env: LandEnv,
        land_window: Option<[f32; 4]>,
        area_window: Option<[f32; 4]>,
    ) -> Self {
        let before = Heightfield::new(grid, was.to_vec());
        let after = Heightfield::new(grid, now.to_vec());
        // Copy the derived layers only. The island holds 14 layers in all.
        let mut old = grids.only(&DERIVED);
        let mut new = old.clone();
        derive_land_grids(&mut old, &before, land_env, land_window);
        derive_land_grids(&mut new, &after, land_env, land_window);
        let paths: Vec<_> = coasts.iter().map(Vec::as_slice).collect();
        for (grids, heights) in [(&mut old, &before), (&mut new, &after)] {
            if let Some(ground) = grids.layer(Kind::Water).cloned()
                && let Some(areas) = grids.layer_mut(Kind::AreaIds)
            {
                super::harbour::derive_areas(
                    &ground,
                    areas,
                    &paths,
                    super::harbour::Interior::Slope(heights),
                    area_window,
                );
            }
        }
        let mut out = Vec::new();
        for kind in DERIVED {
            if let (Some(was), Some(now)) = (old.layer(kind), new.layer(kind)) {
                // The area window is the wider one. It contains the land window.
                let (cols, rows) = now.cells_within(area_window);
                for y in rows {
                    for x in cols.clone() {
                        if was.get(x, y) != now.get(x, y) {
                            out.push((kind, x, y, now.get(x, y)));
                        }
                    }
                }
            }
        }
        Self(out)
    }

    pub(super) fn apply(&self, grids: &mut Grids) {
        for &(kind, x, y, value) in &self.0 {
            if let Some(layer) = grids.layer_mut(kind) {
                layer.set(x, y, value);
            }
        }
    }
}

/// Derives land grids from `field` in cells inside `window`. `window` uses
/// world metres as `[x0, z0, x1, z1]`. `None` derives all cells.
fn derive_land_grids(
    g: &mut Grids,
    field: &Heightfield,
    land_env: LandEnv,
    window: Option<[f32; 4]>,
) {
    // Tests for land within `reach` metres of (x, z). It samples a coarse ring.
    let near_land = |x: f32, z: f32, reach: f32| {
        let steps = 8;
        (0..steps).any(|k| {
            let a = k as f32 / steps as f32 * std::f32::consts::TAU;
            [0., 0.5, 1.]
                .iter()
                .any(|&f| field.height([x + a.cos() * reach * f, z + a.sin() * reach * f]) > 0.)
        })
    };
    for (kind, reach) in [
        (Kind::Water, COAST_BAND),
        (Kind::ActiveMap, COAST_BAND * 2.),
        (Kind::Environment, 0.),
    ] {
        let Some(layer) = g.layer_mut(kind) else {
            continue;
        };
        let cell = layer.cell_metres;
        let (cols, rows) = layer.cells_within(window);
        for y in rows {
            for x in cols.clone() {
                let (wx, wz) = ((x as f32 + 0.5) * cell, (y as f32 + 0.5) * cell);
                let value = match kind {
                    Kind::Environment => {
                        if field.height([wx, wz]) > 0. {
                            land_env.ground
                        } else {
                            land_env.sea
                        }
                    }
                    _ => near_land(wx, wz, reach + cell) as u32,
                };
                layer.set(x, y, value);
            }
        }
    }
    // Derive water render bytes next. They hold depth and coast distance.
    // This full derive runs for new islands and on a manual re-derive.
    water::derive(g, heights(field), None, window);
}

/// Wraps editor heights in the form the water rules read.
pub(super) fn heights(field: &Heightfield) -> water::Heights<'_> {
    water::Heights {
        data: &field.heights,
        width: field.grid.width,
        spacing: field.grid.spacing,
    }
}

/// Builds the four map images each shipped island carries. Each name gets a
/// `.png` and a `_0.dds`. The image shows ground color with hill shading.
/// Sea stays clear. One render feeds all four names.
// TODO(alex): Shipped DDS files use BC7. `activemapimage` crops to the
// active area. These files use plain RGBA8 at 512².
pub fn map_images(ground: Option<&Texture>, field: &Heightfield) -> Vec<(String, Vec<u8>)> {
    const SIDE: usize = 512;
    let size = field.grid.size()[0];
    let mut rgba = vec![0u8; SIDE * SIDE * 4];
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (u, v) = (
                (x as f32 + 0.5) / SIDE as f32,
                (y as f32 + 0.5) / SIDE as f32,
            );
            let (wx, wz) = (u * size, v * size);
            let h = field.height([wx, wz]);
            let step = size / SIDE as f32;
            let slope = field.height([wx + step, wz + step]) - field.height([wx - step, wz - step]);
            let shade = (1. + slope * 0.6).clamp(0.6, 1.3);
            let base = ground.map_or([150, 140, 110, 255], |t| t.sample([u, v]));
            let i = (y * SIDE + x) * 4;
            for c in 0..3 {
                rgba[i + c] = (base[c] as f32 * shade).clamp(0., 255.) as u8;
            }
            rgba[i + 3] = if h > 0. { 255 } else { 0 };
        }
    }
    let mut png = Vec::new();
    image::RgbaImage::from_raw(SIDE as u32, SIDE as u32, rgba.clone())
        .expect("buffer matches the image size")
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("PNG encodes into memory");
    // Game DDS map images store the bottom row first. Flip rows to match.
    let row = SIDE * 4;
    let flipped: Vec<u8> = rgba.chunks(row).rev().flatten().copied().collect();
    let dds = rgba_dds(SIDE, flipped);
    [
        "activemapimage",
        "gamemapimage",
        "mapimage",
        "provincemapimage",
    ]
    .into_iter()
    .flat_map(|name| {
        [
            (format!("{name}.png"), png.clone()),
            (format!("{name}_0.dds"), dds.clone()),
        ]
    })
    .collect()
}

/// Measures land from a wizard start pick. It returns the bounding square
/// side in metres and the high point over sea level. Size class reads the
/// side. Open sea returns `None`. A 128 grid is fine for class thresholds.
pub fn start_relief(start: Start, size: f32) -> Option<(u32, f32)> {
    const N: usize = 128;
    let step = size / N as f32;
    let (mut lo, mut hi, mut top) = ([usize::MAX; 2], [0usize; 2], f32::MIN);
    for z in 0..N {
        for x in 0..N {
            let y = start_height(
                (x as f32 + 0.5) * step,
                (z as f32 + 0.5) * step,
                size,
                start,
            );
            if y > 0. {
                lo = [lo[0].min(x), lo[1].min(z)];
                hi = [hi[0].max(x + 1), hi[1].max(z + 1)];
                top = top.max(y);
            }
        }
    }
    (hi[0] > 0).then(|| {
        let side = (hi[0] - lo[0]).max(hi[1] - lo[1]) as f32 * step;
        (side.round() as u32, top)
    })
}

/// Builds a DX10 DDS from square RGBA8 data. It adds a full mip chain with
/// box filters.
fn rgba_dds(side: usize, top: Vec<u8>) -> Vec<u8> {
    let mut mips = vec![top];
    while mips.last().map_or(0, |m| m.len()) > 4 {
        let prev = mips.last().unwrap();
        let s = (prev.len() / 4).isqrt();
        let h = s / 2;
        let mut next = vec![0u8; h * h * 4];
        for y in 0..h {
            for x in 0..h {
                for c in 0..4 {
                    let at =
                        |dx: usize, dy: usize| prev[((2 * y + dy) * s + 2 * x + dx) * 4 + c] as u32;
                    next[(y * h + x) * 4 + c] =
                        ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
                }
            }
        }
        mips.push(next);
    }
    let mut out = anno_formats::dds::Layout::RGBA8.header(side, side, mips.len());
    for m in &mips {
        out.extend(m);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        Grids, IslandEditor, Kind, Spec, Start, file_name, island_path, rgba_dds, shape,
        start_preview, start_relief,
    };
    use crate::island::doc;
    use crate::island::test_support::{
        PIRATE, assets, harbour_library, install, layer, new_island, objects, saved, staged,
    };
    use anno_core::game::Game;
    use anno_core::harbour::Piece;
    use anno_core::island::objects::Objects;
    use anno_formats::{
        a7m::{grids::Layer, island},
        adf::Adf,
        rda,
    };
    use gpui_editor_kit::{
        heightfield::{Brush, Grid, Heightfield},
        texture::Dds,
    };
    use std::sync::Arc;

    const OLIVE: &str =
        "data/base/graphics/roman/environment/props/vegetation/trees/olive_trees/olive_tree_07.cfg";

    // Needs Anno 2070. The Islands pane lists each shipped `.isd` (384) by
    // folder. Map islands show as Playable. New island offers one start, a
    // copy. It has a template for each surface and Deep Ocean size. The copy
    // lands at `data/levels/islands/<folder>/<name>.isd`. It saves byte for
    // byte as its template. It joins the project. A sculpt on it saves and
    // reopens.
    #[test]
    fn a_2070_island_list_and_new_island_copy_save_and_reopen() {
        use crate::island::test_support::{install_2070, reopen};
        use anno_core::game::IslandKind;
        let Some(install) = install_2070() else {
            eprintln!("skip: ANNO2070_DIR unset");
            return;
        };
        let module = crate::games::module(Game::Anno2070);
        let all = super::islands(module, &install, None);
        assert_eq!(all.len(), 384, "every shipped island");
        let n_m02 = (all.iter())
            .find(|s| s.path == "data/levels/islands/normal/n_m02.isd")
            .unwrap();
        assert_eq!(
            (n_m02.region.as_str(), n_m02.world, n_m02.kind),
            ("normal", [208, 208], IslandKind::Playable)
        );
        let campaign = (all.iter()).filter(|s| s.region == "campaign").count();
        assert_eq!(campaign, 49);
        assert!(
            (all.iter())
                .filter(|s| s.region == "campaign")
                .all(|s| s.kind == IslandKind::Other && !s.pool)
        );
        let rules = crate::games::rules(Game::Anno2070);
        assert_eq!(rules.province("underwater"), "Deep Ocean");

        let skeletons = super::skeletons(module, &install, None);
        let regions: std::collections::BTreeSet<&str> =
            skeletons.iter().map(|s| s.region.as_str()).collect();
        assert_eq!(regions, ["normal", "underwater"].into());
        assert_eq!(
            Start::offered(module),
            &[(Start::Copy, "Copy of the island")]
        );
        assert_eq!(Start::offered(crate::games::module(Game::Anno117)).len(), 4);

        let template = (skeletons.iter())
            .find(|s| s.region == "normal" && s.world[0] == 208)
            .unwrap()
            .clone();
        let shipped = install.read(&template.path).unwrap();
        let spec = Spec {
            name: "Coral Shelf".into(),
            skeleton: template,
            start: Start::Copy,
            listing: crate::project::Listing::new(rules),
        };
        let mut editor = IslandEditor::create(module, &install, &spec).unwrap();
        let path = "data/levels/islands/normal/coral_shelf.isd";
        assert_eq!(editor.path, path);
        assert!(editor.dirty(), "a new island must be saveable");
        let (_config, mut project) = staged(&install, &mut editor);
        assert!(
            project.files[path] == shipped,
            "an unedited copy saves as its template"
        );
        let entry = project.islands.iter().find(|i| i.path == path).unwrap();
        assert_eq!(entry.listing.kind, rules.roles[0].value);

        let (x, z) = (104, 104);
        let height = editor.island.doc.field.at(x, z);
        editor.brush = Brush {
            radius: 4.,
            strength: 1.,
            ..Brush::default()
        };
        editor.tool = crate::island::Tool::Raise;
        let before = editor.island.doc.clone();
        assert!(editor.dab([x as f32, height, z as f32], 0., false, None));
        editor.history.checkpoint_owned(before);
        let raised = editor.island.doc.field.at(x, z);
        editor.stage(&install, &mut project).unwrap();
        let back = reopen(&install, &mut project, path);
        assert_eq!(back.island.doc.field.at(x, z), raised);
        assert!(install.read(path).unwrap() != shipped);
    }

    // Needs the game: a save only warns about what stops an island leaving
    // the editor (level 5) and keeps it in the listing, Test in game's test
    // map refuses the island while it stands, and fixing it clears it.
    #[test]
    fn broken_islands_save_with_a_warning_and_block_test_maps() {
        let Some(install) = install() else {
            return;
        };
        let assets = assets(&install);
        let mut editor = new_island(&install, "roman", 256, Start::Plateau, "Broken Test");
        editor.assets = Some(assets.clone());
        let (_config, mut project) = staged(&install, &mut editor);
        assert_eq!(project.islands[0].listing.broken, Vec::new());
        assert!(crate::playtest::plan(&install, Some(&assets), &project).is_ok());

        // A start island needs the start coast 117's start islands carry,
        // and a prop's model must be in the install.
        editor.set_listing(|l| l.kind = "Starter".into());
        let file = editor.island.doc.meshes.len() as u32;
        Arc::make_mut(&mut editor.island.doc.meshes).push("data/nowhere/gone.cfg".into());
        let id = editor.island.next_id;
        editor.island.doc.props.push(doc::Prop {
            id,
            matrix: gpui_editor_kit::math::IDENTITY,
            source: island::Prop {
                file,
                position: [100., 0., 100.],
                rotation: [0., 0., 0., 1.],
                scale: [1.; 3],
                color: [1.; 4],
                adapt_terrain_height: None,
            },
            auto_cliff: false,
        });
        editor.stage(&install, &mut project).unwrap();
        let broken = &project.islands[0].listing.broken;
        let what: Vec<&str> = broken.iter().map(|p| p.what.as_str()).collect();
        assert_eq!(
            what,
            [
                "Props whose model the install lacks",
                "Start island without a harbour coast"
            ]
        );
        assert_eq!(broken[0].items, [id]);
        let (said, error) = editor.message.clone().unwrap();
        assert!(error && said.contains("can't be installed"), "{said}");
        let Err(refused) = crate::playtest::plan(&install, Some(&assets), &project) else {
            panic!("a broken island went on a test map");
        };
        assert!(format!("{refused:#}").contains("Start island without a harbour coast"));

        // Wholly under the sea, 117 has no such island.
        let mut sunk = editor.island.doc.field.as_ref().clone();
        sunk.heights.fill(-5.);
        editor.island.doc.field = Arc::new(sunk);
        assert!(
            (editor.validate(&install, &project).iter())
                .any(|p| p.what.starts_with("No ground above the sea"))
        );
        editor.island.doc.field = editor.island.doc.land_heights.clone();

        editor.set_listing(|l| l.kind = "Normal".into());
        editor.island.doc.props.retain(|p| p.id != id);
        editor.stage(&install, &mut project).unwrap();
        assert_eq!(project.islands[0].listing.broken, Vec::new());
        assert!(crate::playtest::plan(&install, Some(&assets), &project).is_ok());
    }

    // Needs the games (ANNO117_DIR, ANNO1800_DIR): no island either game
    // ships has a level-5 problem in its own game, used as its asset or
    // name says: playable ones have buildable ground, starters a harbour
    // coast, and every model, asset and material set they name resolves.
    #[test]
    fn every_shipped_island_passes_its_own_games_checks() {
        use crate::island::test_support::install_1800;
        use anno_core::game::{IslandKind, Refs, Use};
        let mut failed = Vec::new();
        for install in [install(), install_1800()].into_iter().flatten() {
            let install = Arc::new(install);
            let module = crate::games::module(crate::games::of(&install));
            let islands = module.islands().unwrap();
            let assets = assets(&install);
            let starters: std::collections::HashSet<&str> = (assets.iter())
                .filter_map(|a| a.island.as_ref())
                .filter(|i| i.kind.split(';').any(|k| k == "Starter"))
                .map(|i| i.path.as_str())
                .collect();
            let list = super::islands(module, &install, Some(&assets));
            let next = std::sync::atomic::AtomicUsize::new(0);
            let (checked, out) = std::thread::scope(|scope| {
                let workers: Vec<_> = (0..4)
                    .map(|_| {
                        scope.spawn(|| {
                            let (mut checked, mut out) = (0, Vec::new());
                            loop {
                                let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let Some(s) = list.get(k) else { break };
                                let shared = Some((install.clone(), assets.clone()));
                                let editor = match IslandEditor::load_with(
                                    module, &install, &s.path, shared,
                                ) {
                                    Ok(e) => e,
                                    // Every shipped 117 and 1800 island loads
                                    // (1800's benchmark island since its
                                    // rd3d's node records do); a skip is new.
                                    Err(e) => {
                                        eprintln!("skip {}: {e:#}", s.path);
                                        continue;
                                    }
                                };
                                let region = editor.region();
                                let none = |_: &str| false;
                                let refs = Refs {
                                    install: &install,
                                    project: &none,
                                    assets: Some(&assets),
                                };
                                let use_ = Use {
                                    region: &region,
                                    start: starters.contains(s.path.as_str()),
                                    playable: s.kind == IslandKind::Playable,
                                };
                                checked += 1;
                                let problems = islands.validate(&editor.island, &refs, use_);
                                if !problems.is_empty() {
                                    out.push((s.path.clone(), crate::island::said(&problems)));
                                }
                            }
                            (checked, out)
                        })
                    })
                    .collect();
                (workers.into_iter().map(|w| w.join().unwrap())).fold(
                    (0, Vec::new()),
                    |(n, mut all), (c, o)| {
                        all.extend(o);
                        (n + c, all)
                    },
                )
            });
            eprintln!(
                "{}: {checked} of {} islands checked",
                install.dir().display(),
                list.len()
            );
            assert!(checked * 10 > list.len() * 9, "{checked} of {}", list.len());
            failed.extend(out);
        }
        failed.sort();
        assert!(failed.is_empty(), "{failed:#?}");
    }

    /// The object store of shipped island `path`, to copy objects from.
    fn shipped_objects(install: &anno_formats::vfs::Install, path: &str) -> Objects {
        let a = rda::Archive::parse(install.read(path).unwrap(), path).unwrap();
        Objects::read(&Adf::parse(&a.read_path("gamedata.data").unwrap()).unwrap()).unwrap()
    }

    /// Cells set in `l`.
    fn set_cells(l: &Layer) -> usize {
        (0..l.width * l.height)
            .filter(|&k| l.get(k % l.width, k / l.width) != 0)
            .count()
    }

    /// Cells where `a` and `b` differ.
    fn differ(a: &Layer, b: &Layer) -> usize {
        (0..a.height)
            .flat_map(|y| (0..a.width).map(move |x| (x, y)))
            .filter(|&(x, y)| a.get(x, y) != b.get(x, y))
            .count()
    }

    // A start's relief: open sea has no land, the plateau has land in the
    // middle and sea at the edge, hills keep its outline and rise above it,
    // and the wizard's preview draws the same.
    #[test]
    fn starts_put_land_in_the_middle_and_sea_at_the_edge() {
        assert_eq!(start_relief(Start::Sea, 256.), None);
        let (plateau_side, plateau_top) = start_relief(Start::Plateau, 256.).unwrap();
        let (hills_side, hills_top) = start_relief(Start::Hills, 256.).unwrap();
        assert!(plateau_side > 0 && plateau_side <= 256);
        assert_eq!(plateau_side, hills_side, "hills keep the plateau’s outline");
        assert!(hills_top > plateau_top);

        let grid = Grid {
            width: 129,
            depth: 129,
            spacing: 2.,
            origin: [0., 0.],
        };
        let mut field = Heightfield::new(grid, vec![0.; 129 * 129]);
        shape(&mut field, Start::Plateau);
        assert!(field.height([128., 128.]) > 3.);
        assert!(field.height([2., 2.]) < -7.);

        let side = 64;
        let px = |img: &[u8], x: usize, z: usize| {
            let i = (z * side + x) * 4;
            [img[i], img[i + 1], img[i + 2]]
        };
        let plateau = start_preview(Start::Plateau, 256., side as u32);
        let [r, g, b] = px(&plateau, 32, 32);
        assert!(g > r && g > b, "the middle is grass: {r} {g} {b}");
        let [r, _, b] = px(&plateau, 0, 0);
        assert!(b > r, "the corner is sea");
        let sea = start_preview(Start::Sea, 256., side as u32);
        let [r, _, b] = px(&sea, 32, 32);
        assert!(b > r, "empty sea has no land");
        let hills = start_preview(Start::Hills, 256., side as u32);
        assert_ne!(hills, plateau, "hills read apart from the plateau");
    }

    // Needs the game: the scatter set toggles models (registering ones the
    // island never used), and tool-bar sliders map their track onto the
    // field's range, logarithmic where it matters.
    #[test]
    fn scatter_sets_toggle_and_sliders_span_their_range() {
        use crate::island::Field;
        let Some(install) = install() else {
            return;
        };
        let mut editor = new_island(&install, "roman", 256, Start::Plateau, "Scatter Test");
        let meshes = editor.island.doc.meshes.len();
        assert!(editor.toggle_scatter(OLIVE));
        assert!(editor.in_scatter(OLIVE));
        assert_eq!(
            editor.island.doc.meshes.len(),
            meshes + 1,
            "new model registered"
        );
        assert!(!editor.toggle_scatter(OLIVE));
        assert!(!editor.in_scatter(OLIVE) && editor.scatter.files.is_empty());
        assert!(editor.toggle_scatter(OLIVE));
        assert_eq!(
            editor.island.doc.meshes.len(),
            meshes + 1,
            "registered once"
        );

        // Radius is logarithmic: the middle of the track is the geometric
        // middle of 1..128 m, about 11 m; the ends are the ends.
        editor.set_field_fraction(Field::Radius, 0.5);
        assert!((editor.brush.radius - 128f32.sqrt()).abs() < 0.01);
        editor.set_field_fraction(Field::Radius, 1.);
        assert_eq!(editor.brush.radius, 128.);
        for f in [0., 0.3, 0.8] {
            editor.set_field_fraction(Field::Inner, f);
            let back = editor.field_fraction(Field::Inner).unwrap();
            assert!((back - f).abs() < 0.02, "{f} -> {back}");
        }
    }

    // Needs the game. A new island is grass in both provinces. The next ground
    // bake rebuilds the splat. The viewport then shows this island's ground,
    // not the template's. On save, UsedMaterialBits cover each painted
    // material. The game skips a material with a missing bit. New islands once
    // kept template bits and drew white ground.
    #[test]
    fn new_islands_are_grass_and_mark_every_painted_material_as_used() {
        let Some(install) = install() else {
            return;
        };
        for region in ["roman", "celtic"] {
            let mut editor = new_island(&install, region, 256, Start::Plateau, "Ground Test");
            let c = editor.island.doc.field.grid.size()[0] / 2.;
            let id = editor
                .island
                .doc
                .materials
                .as_ref()
                .unwrap()
                .dominant([c, c]);
            let palette = editor.palette.clone().unwrap();
            let file = &palette.materials[&id].file;
            assert!(file.contains("grass_01"), "{region}: base is {file}");
            let splat = editor.bake_job().unwrap()().unwrap().splat;
            assert!(splat.is_some(), "{region}: the splat is rebuilt");

            // Paint a few materials in patches across the island.
            let brush = Brush {
                radius: 12.,
                strength: 1.,
                ..Default::default()
            };
            let m = editor.island.doc.materials.as_mut().unwrap();
            for (k, &id) in palette.materials.keys().take(4).enumerate() {
                m.paint([60. + 40. * k as f32, 128.], &brush, id);
            }
            let (_config, project) = staged(&install, &mut editor);
            let (base, name) = editor.path.rsplit_once('/').unwrap();
            let stem = name.trim_end_matches(".a7m");
            let map = |name: &str| {
                let key = format!("{base}/_gamedata/{stem}/materialmaps/0/{name}.dds");
                island::MaterialMap::parse(&project.files[&key]).unwrap()
            };
            let (short, all) = saved(&project, &editor.path)
                .used_bits_shortfall(&map("matid"), &map("matalpha"))
                .expect("bits stored");
            assert_eq!(
                short, 0,
                "{region}: {short} of {all} words lack a painted material"
            );
        }
    }

    // Needs the game: a new island whose coast was reshaped after creation
    // saves water render bytes that follow the new coast, not the template's
    // or the starting plateau's: depth from the heights, the coast ramp one
    // cell off the new shore, and no template shore paint.
    #[test]
    fn saved_new_islands_ring_their_own_coast_with_shore_water() {
        let Some(install) = install() else {
            return;
        };
        let mut editor = new_island(&install, "roman", 256, Start::Plateau, "Shore Test");
        // Sculpt: the round plateau becomes a 4 m high square in the
        // north-west quarter, 2 m cell edges on whole cells.
        let g = editor.island.doc.field.grid;
        let heights = &mut Arc::make_mut(&mut editor.island.doc.field).heights;
        for z in 0..g.depth {
            for x in 0..g.width {
                let [wx, wz] = g.world(x, z);
                let land = (40. ..120.).contains(&wx) && (40. ..120.).contains(&wz);
                heights[z * g.width + x] = if land { 4. } else { -8. };
            }
        }
        let (_config, project) = staged(&install, &mut editor);
        let grids = Grids::read(&saved(&project, &editor.path)).unwrap();
        let (infos, flow) = (
            grids.layer(Kind::WaterInfos).unwrap(),
            grids.layer(Kind::WaterFlow).unwrap(),
        );
        assert_eq!(infos.cell_metres, 2.);
        for y in 0..infos.height {
            for x in 0..infos.width {
                let (wx, wz) = (x as f32 * 2. + 1., y as f32 * 2. + 1.);
                let land = |v: f32| (40. ..120.).contains(&v);
                let h = if land(wx) && land(wz) { 4. } else { -8. };
                let word = infos.get(x, y);
                // Land reads 0; 8 m down is past the 5 m the byte saturates at.
                let depth = if h > 0. { 0 } else { 255 };
                assert_eq!(word & 0xff, depth, "depth at ({x}, {y})");
                assert_eq!(word >> 8, 0xff, "shore paint at ({x}, {y})");
                // Squared cells to the square of land cells 20..60.
                let off = |c: usize| 20i32.saturating_sub(c as i32).max(c as i32 - 59).max(0);
                let d2 = (off(x).pow(2) + off(y).pow(2)) as u32;
                let coast = (flow.get(x, y) >> 16) & 0xff;
                assert_eq!(coast, (d2 * 6).min(255), "coast at ({x}, {y})");
            }
        }
        // The ring along the new west shore and none along the old plateau
        // edge (east of the square).
        assert_eq!((flow.get(19, 40) >> 16) & 0xff, 6);
        assert_eq!((flow.get(100, 64) >> 16) & 0xff, 255);
    }

    // Needs the game: a plateau island of a shipped size saves with every
    // terrain tile, normal page, tint tile and the minimap under its own
    // path, and reads back as land in the middle.
    #[test]
    fn new_island_saves_every_file_under_its_own_path() {
        let Some(install) = install() else {
            return;
        };
        let skeleton = (super::skeletons(
            crate::games::module(crate::games::of(&install)),
            &install,
            None,
        )
        .into_iter())
        .find(|s| s.region == "roman")
        .unwrap();
        let spec = Spec {
            name: "Test Isle".into(),
            skeleton: skeleton.clone(),
            start: Start::Plateau,
            listing: crate::project::Listing {
                kind: "Normal;Starter".into(),
                ..Default::default()
            },
        };
        let mut editor = IslandEditor::create(
            crate::games::module(crate::games::of(&install)),
            &install,
            &spec,
        )
        .unwrap();
        assert!(editor.dirty(), "a new island must be saveable");
        assert!(editor.island.doc.props.is_empty() && editor.island.doc.objects.is_empty());
        let (_config, mut project) = staged(&install, &mut editor);

        let path = island_path(
            crate::games::module(Game::Anno117).islands().unwrap(),
            "roman",
            "Test Isle",
        );
        let base = crate::island::island_data_dir(&path).unwrap();
        let count = |dir: &str| {
            let dir = format!("{base}/{dir}/");
            project.files.keys().filter(|k| k.starts_with(&dir)).count()
        };
        let old = crate::island::island_data_dir(&skeleton.path).unwrap();
        for dir in ["meshes", "normalmaps"] {
            let shipped = install.search(&format!("{old}/{dir}/"), 100_000).len();
            assert!(
                count(dir) >= shipped,
                "{dir}: {} written, skeleton ships {shipped}",
                count(dir)
            );
        }
        assert!(count("tintmaps") > 0 && count("materialmaps") > 0);
        for name in [
            "activemapimage",
            "gamemapimage",
            "mapimage",
            "provincemapimage",
        ] {
            for ext in [".png", "_0.dds"] {
                let key = format!("{base}/{name}{ext}");
                assert!(project.files.contains_key(&key), "missing {key}");
            }
        }
        let stem = path.trim_end_matches(".a7m");
        let info =
            anno_formats::a7m::a7minfo::A7mInfo::parse(&project.files[&format!("{stem}.a7minfo")])
                .unwrap();
        assert_eq!(info.map_size, skeleton.world);
        assert!(
            info.active_rect[2] > info.active_rect[0],
            "empty active rect"
        );
        assert!(project.files.contains_key(&format!("{stem}.a7me")));
        let entry = &project.islands[0];
        assert_eq!(
            (entry.path.as_str(), entry.region.as_str()),
            (path.as_str(), "Roman")
        );
        // The written mod folder registers it with the pool.
        let folder = project.write().unwrap();
        let assets =
            std::fs::read_to_string(folder.join("data/base/config/export/assets.xml")).unwrap();
        assert!(assets.contains(&format!("<FilePath>{path}</FilePath>")));
        let island = saved(&project, &path);
        let w = island.world_size()[0] as f32;
        let h = island.heights();
        assert!(h.data[h.height / 2 * h.width + h.width / 2] > 3.);
        assert!(island.props().is_empty());
        let water = Grids::read(&island).unwrap();
        let water = water.layer(Kind::Water).unwrap();
        assert_eq!(super::grids::value_at(water, w / 2., w / 2.), 1);
        assert_eq!(super::grids::value_at(water, 1., 1.), 0);

        // Reopening through the mounted mod folder gives the same island,
        // which saves as a new one again with its settings.
        assert!(
            entry.listing.is_start(crate::games::rules(Game::Anno117)),
            "the wizard’s role is registered"
        );
        assert!(!install.exists(&path));
        install.mount_mods(&[folder.as_path()], &["data"]).unwrap();
        assert!(install.exists(&path));
        assert!(
            anno_formats::a7m::tint::TintMap::load(
                &install,
                &base,
                super::tint::WORK_LEVEL,
                skeleton.world
            )
            .is_ok(),
            "tint tiles list through the mounted folder"
        );
        let mut back = IslandEditor::load(
            crate::games::module(crate::games::of(&install)),
            &install,
            &path,
        )
        .unwrap();
        back.adopt(entry);
        let (a, b) = (
            &back.island.doc.field.heights,
            &editor.island.doc.field.heights,
        );
        assert_eq!(a.len(), b.len());
        let worst = (a.iter().zip(b))
            .map(|(x, y)| (x - y).abs())
            .fold(0f32, f32::max);
        assert!(
            worst < 0.05,
            "heights survive a save, up to the file’s quantization: {worst} m"
        );
        assert_eq!(back.land_class(), editor.land_class());
        assert_eq!(back.listing, entry.listing);
        back.set_listing(|l| l.in_pool = false);
        assert!(back.dirty(), "a settings change is saved with Ctrl S");
        back.stage(&install, &mut project).unwrap();
        assert!(!back.dirty());
        assert!(!project.islands[0].listing.in_pool);
        assert_eq!(project.islands.len(), 1, "same entry, same GUID");
    }

    // Needs the game. A harbour spot clicked on a new island saves as a
    // coastline curve. It adds a build pad into the sea and a player marker.
    // No land sits outside an area. Shipped islands match that shape.
    #[test]
    fn harbour_spot_makes_a_new_island_settleable() {
        use super::super::{Item, Tool, harbour};
        let Some(install) = install() else {
            return;
        };
        let assets = assets(&install);
        let mut editor = new_island(&install, "roman", 320, Start::Plateau, "Harbour Test");
        editor.tool = Tool::Harbour;
        assert!(editor.needs_harbour_library());
        editor.island.harbour = Some(harbour_library(&install, &assets, &editor));
        // Walk in from the north edge to the first land: the shore.
        let c = editor.island.doc.field.grid.size()[0] / 2.;
        let z = (0..320)
            .map(|z| z as f32)
            .find(|&z| editor.island.doc.field.height([c, z]) > 0.)
            .unwrap();
        editor.harbour_at([c, 0., z + 3.], false);
        let msg = editor.message.take().unwrap();
        assert!(!msg.1, "{}", msg.0);

        // Auto placement over the whole island adds more harbours, kept
        // apart, as one undo step.
        let coasts = |e: &IslandEditor| {
            let guids = e.coast_guids();
            e.island
                .doc
                .objects
                .iter()
                .filter(|o| guids.contains(&o.guid))
                .count()
        };
        assert_eq!(coasts(&editor), 1);
        editor.auto_count = 3;
        let size = editor.island.doc.field.grid.size()[0];
        editor.auto_place(harbour::Region::spanning([0., 0.], [size, size]));
        let msg = editor.message.take().unwrap();
        assert!(!msg.1, "{}", msg.0);
        let after = coasts(&editor);
        assert!(after > 1 && after <= 4, "{after} harbours");
        editor.undo(false);
        assert_eq!(coasts(&editor), 1, "one undo step removes the batch");
        editor.undo(true);
        assert_eq!(coasts(&editor), after);

        // Moving a harbour moves its whole curve.
        let guids = editor.coast_guids();
        let id = (editor.island.doc.objects.iter())
            .find(|o| guids.contains(&o.guid))
            .unwrap()
            .id;
        let item = Item::Object(id);
        let mut m = editor.island.doc.matrix(item).unwrap();
        m[12] += 5.;
        editor.island.doc.set_matrix(item, m);
        let o = editor
            .island
            .doc
            .objects
            .iter()
            .find(|o| o.id == id)
            .unwrap();
        assert_eq!(o.path.as_ref().unwrap()[0].p[0], o.position[0]);

        // A random and an always-active mine, and a start coast on the south
        // shore.
        let field = editor.island.doc.field.clone();
        let land = |x: f32, z: f32| [x, field.height([x, z]), z];
        editor.island.resource = harbour::Resource::Mine;
        editor.island.fixed_slots = false;
        assert!(editor.push_slot(land(c, c)));
        editor.island.fixed_slots = true;
        assert!(editor.push_slot(land(c + 40., c)));
        editor.island.start_coast = true;
        let south = (0..320)
            .map(|z| 319. - z as f32)
            .find(|&z| editor.island.doc.field.height([c, z]) > 0.)
            .unwrap();
        editor.harbour_at([c, 0., south - 3.], false);

        let (_config, project) = staged(&install, &mut editor);
        let info = anno_formats::a7m::a7minfo::A7mInfo::parse(
            &project.files[&editor.path.replace(".a7m", ".a7minfo")],
        )
        .unwrap();
        let lib = editor.island.harbour.clone().unwrap();
        let (random, fixed) = (
            lib.guid(Piece::MineSlot).unwrap(),
            lib.guid(Piece::FixedMineSlot).unwrap(),
        );
        assert_ne!(random, fixed);
        let listed: Vec<(u32, usize)> = (info.random_slots().iter())
            .map(|g| (g.guid, g.objects.len()))
            .collect();
        assert_eq!(listed, [(random, 1), (fixed, 1)], "slots listed by GUID");
        let slot = editor
            .island
            .doc
            .objects
            .iter()
            .find(|o| o.guid == fixed)
            .unwrap();
        assert_eq!(info.random_slots()[1].objects[0].object_id, slot.id);
        let dir = info.start_coast_direction.expect("start coast direction");
        // South of the centre: +z, about a quarter turn.
        assert!(
            (dir - std::f32::consts::FRAC_PI_2).abs() < 0.6,
            "direction {dir}"
        );
        let island = saved(&project, &editor.path);
        let objects = objects(&island);
        let coast = (objects.iter())
            .find(|o| Some(o.guid) == lib.guid(Piece::Coast))
            .expect("the coastline is saved");
        let path = coast.path.as_ref().unwrap();
        assert!(path.len() >= 3);
        assert_eq!(coast.position, path[0].p);
        assert_eq!(coast.area, harbour::CONSTRUCTION as u16);
        // Each work area's path runs from itself to its own slot, with the
        // shipped tangents, after a save and reload.
        let work_guid = lib.guid(Piece::MineWorkArea).unwrap();
        let works: Vec<_> = objects.iter().filter(|o| o.guid == work_guid).collect();
        assert_eq!(works.len(), 2);
        for w in works {
            let path = w.path.as_ref().expect("work area path");
            assert_eq!(path.len(), 2);
            assert_eq!(path[0].p, w.position);
            assert!(
                (objects.iter())
                    .any(|s| (s.guid == random || s.guid == fixed) && s.position == path[1].p),
                "work area path ends at a slot: {:?}",
                path[1].p
            );
            let i = path[0].i.expect("tangent");
            assert!((i[0] - (path[0].p[0] - path[1].p[0]) / 6.).abs() < 1e-4);
            assert!(path[0].d.is_none(), "work areas have no coast direction");
        }
        assert!(
            (objects.iter()).any(|o| Some(o.guid) == lib.guid(Piece::Marker)),
            "a player marker is added on save"
        );
        let grids = Grids::read(&island).unwrap();
        let (ground, areas) = (
            grids.layer(Kind::Water).unwrap(),
            grids.layer(Kind::AreaIds).unwrap(),
        );
        let (mut pad, mut homeless) = (0, 0);
        for y in 0..areas.height {
            for x in 0..areas.width {
                match (ground.get(x, y), areas.get(x, y)) {
                    (0, a) if a == harbour::CONSTRUCTION => pad += 1,
                    (1, 0) => homeless += 1,
                    _ => {}
                }
            }
        }
        assert!(pad > 500, "pad cells: {pad}");
        assert_eq!(homeless, 0, "land outside every area");
    }

    // Needs the game: a marsh slot on a new Celtic island saves without a
    // work area and is listed in the .a7minfo like shipped ones; a mine slot
    // given a deposit puts it in the test map's fixed slot.
    #[test]
    fn marsh_slots_and_test_map_resources_save() {
        use super::super::{Item, harbour};
        use anno_formats::a7m::{
            a7minfo::A7mInfo,
            template::{MapTemplate, SlotKind},
        };
        let Some(install) = install() else {
            return;
        };
        let assets = assets(&install);
        let mut editor = new_island(&install, "celtic", 320, Start::Plateau, "Marsh Test");
        let lib = harbour_library(&install, &assets, &editor);
        editor.island.harbour = Some(lib.clone());
        editor.assets = Some(assets.clone());
        let c = editor.island.doc.field.grid.size()[0] / 2.;
        let field = editor.island.doc.field.clone();
        let land = |x: f32, z: f32| [x, field.height([x, z]), z];

        editor.island.resource = harbour::Resource::Marsh;
        editor.island.fixed_slots = true; // ignored: marsh slots have no fixed kind
        assert!(editor.push_slot(land(c - 40., c)));
        let marsh = lib.guid(Piece::MarshSlot).unwrap();
        assert_eq!(marsh, 5282);
        let Some((_, kind)) = editor.selected_slot() else {
            panic!("the new slot is selected")
        };
        assert_eq!(kind, harbour::Resource::Marsh);
        editor.set_slot_resource(Some(2219)); // birds

        editor.island.resource = harbour::Resource::Mine;
        editor.island.fixed_slots = false;
        assert!(editor.push_slot(land(c + 20., c)));
        let (mine_id, _) = editor.selected_slot().unwrap();
        editor.set_slot_resource(Some(4063)); // copper
        // Clicking the slot again selects it rather than stacking another.
        editor.selection.clear();
        editor.slot_at(land(c + 21., c), false);
        assert_eq!(
            editor.selection.iter().copied().collect::<Vec<_>>(),
            [Item::Object(mine_id)]
        );
        let marks = editor.slot_marks();
        let assigned: Vec<_> = marks.iter().filter(|m| m.label.contains(" · ")).collect();
        assert_eq!(assigned.len(), 2);
        // Every slot is marked, the kind being placed (mines) lit.
        assert!(
            marks
                .iter()
                .all(|m| m.current == (m.resource == harbour::Resource::Mine))
        );
        assert!(marks.iter().any(|m| m.label.starts_with("Marsh · ")));

        let (_config, mut project) = staged(&install, &mut editor);
        let info =
            A7mInfo::parse(&project.files[&editor.path.replace(".a7m", ".a7minfo")]).unwrap();
        let listed: Vec<(u32, usize)> = (info.random_slots().iter())
            .map(|g| (g.guid, g.objects.len()))
            .collect();
        let mine = lib.guid(Piece::MineSlot).unwrap();
        let mut want = vec![(mine, 1), (marsh, 1)];
        want.sort();
        assert_eq!(listed, want, "both slots listed, ascending GUID");

        let objects = objects(&saved(&project, &editor.path));
        assert_eq!(objects.iter().filter(|o| o.guid == marsh).count(), 1);
        let work = lib.guid(Piece::MineWorkArea).unwrap();
        assert_eq!(
            objects.iter().filter(|o| o.guid == work).count(),
            1,
            "only the mine has a work area"
        );
        let entry = project.islands[0].clone();
        assert_eq!(entry.listing.slot_resources.get(&mine_id), Some(&4063));
        assert_eq!(entry.listing.slot_resources.len(), 2);

        // The test map's fixed slot carries the island's fertility list
        // with both deposits, and forces both slots on.
        let plans = crate::playtest::plan(&install, Some(&assets), &project).unwrap();
        crate::playtest::apply(plans, &mut project);
        let folder = project.write().unwrap();
        let mut fixed = 0;
        for m in &project.maps {
            let t = MapTemplate::parse(
                &std::fs::read(folder.join(m.path.replace(".a7t", ".a7tinfo"))).unwrap(),
            )
            .unwrap();
            for s in &t.slots {
                if !matches!(&s.kind, SlotKind::Fixed { path, .. } if *path == editor.path) {
                    continue;
                }
                fixed += 1;
                assert!(s.fertilities.contains(&4063) && s.fertilities.contains(&2219));
                assert!(s.fertilities.windows(2).all(|w| w[0] < w[1]));
                assert!(s.fertilities.len() >= 4, "{:?}", s.fertilities);
                let mut forced: Vec<u64> = s.mine_slots.iter().map(|m| m.0).collect();
                forced.sort();
                let mut ids: Vec<u64> = entry.listing.slot_resources.keys().copied().collect();
                ids.sort();
                assert_eq!(forced, ids);
                assert!(s.mine_slots.iter().all(|m| m.1));
            }
        }
        assert!(fixed > 0, "the island is on a test map");

        // Deleting the slot drops its resource on the next save.
        editor.selection = std::collections::BTreeSet::from([Item::Object(mine_id)]);
        editor.delete_selected();
        editor.stage(&install, &mut project).unwrap();
        assert!(!(project.islands[0].listing.slot_resources).contains_key(&mine_id));
    }

    // Needs the game and a Vulkan device: a moved prop is on screen within
    // a few frames. The scene used to re-key every terrain tile on each
    // refresh, so a drag waited ~100 frames for re-uploads and only showed
    // the item once released.
    #[test]
    fn moved_items_show_within_a_few_frames() {
        use crate::island::Item;
        use gpui_editor_kit::gpu::Offscreen;
        let Some(install) = install().map(Arc::new) else {
            return;
        };
        let mut editor = new_island(&install, "roman", 256, Start::Plateau, "Move Test");
        let c = editor.island.doc.field.grid.size()[0] / 2.;
        editor.choose_prop(OLIVE);
        editor.place_at([c, editor.island.doc.field.height([c, c]), c]);
        while let Some(job) = editor.models_job(install.clone()) {
            editor.models_loaded(job());
        }
        editor.refresh_scene();
        let mut target = Offscreen::new(64, 64).unwrap();
        let renderer = editor.renderer.clone();
        target
            .render(&renderer, editor.views[0].camera, editor.extent())
            .unwrap();

        let item = Item::Prop(editor.island.doc.props[0].id);
        let start = editor.island.doc.matrix(item).unwrap();
        for step in 1..=3 {
            let mut m = start;
            m[12] += step as f32;
            editor.island.doc.set_matrix(item, m);
            editor.moves += 1;
            editor.scene_stale = true;
            editor.refresh_scene();
            // One frame per changed batch at worst (the upload budget admits
            // one item per frame under load); the tree has a few pieces.
            let mut frames = 0;
            while renderer.pending() {
                target.frame(&renderer).unwrap();
                frames += 1;
                assert!(frames <= 5, "drag step {step} still uploading");
            }
        }
    }

    // Needs the game: library props and objects new to an island place
    // and save; new models join the island's prop file list.
    #[test]
    fn library_props_and_objects_place_and_save() {
        use crate::island::{Item, catalog::Catalog};
        let Some(install) = install().map(Arc::new) else {
            return;
        };
        let catalog =
            Catalog::build(crate::games::rules(crate::games::of(&install)), &install).unwrap();
        let mut editor = new_island(&install, "roman", 256, Start::Plateau, "Library Test");
        let c = editor.island.doc.field.grid.size()[0] / 2.;
        let land = [c, editor.island.doc.field.height([c, c]), c];
        // A prop model the blank island never had.
        let model = &catalog.props[0].path;
        assert!(!editor.island.doc.meshes.iter().any(|m| m == model));
        editor.choose_prop(model);
        editor.place_at(land);
        assert_eq!(editor.island.doc.props.len(), 1);
        // A waterfall object, copied from its shipped island.
        let waterfall = catalog.objects.iter().find(|o| o.guid == 51204).unwrap();
        let store = shipped_objects(&install, &waterfall.island);
        let i = store.objects.iter().position(|o| o.guid == 51204).unwrap();
        editor.choose_object(store.template(i), None);
        editor.place_at([c + 10., land[1], c]);

        // The new model loads and draws like shipped ones.
        while let Some(job) = editor.models_job(install.clone()) {
            editor.models_loaded(job());
        }
        editor.refresh_scene();
        let key = model.replace('\\', "/");
        let placed = editor.island.doc.props.last().map(|p| Item::Prop(p.id));
        assert!(editor.placements.has(&key), "{key} loaded");
        assert!(editor.placements.item.contains(&placed), "{key} drawn");

        let (_config, project) = staged(&install, &mut editor);
        let island = saved(&project, &editor.path);
        let prop = &island.props()[0];
        assert_eq!(&island.prop_files()[prop.file as usize], model);
        assert!(
            objects(&island).iter().any(|o| o.guid == 51204),
            "the waterfall is saved"
        );
    }

    // Needs the game: on a new island, a waterfall gets a waterfall sound
    // spot and a decoration on buildable land gets blocker cubes over it;
    // reruns replace, both save and read back, and undo takes them away.
    #[test]
    fn sound_spots_and_blockers_follow_placed_objects() {
        use crate::island::{blockers, harbour, sound};
        let Some(install) = install() else {
            return;
        };
        let mut editor = new_island(&install, "roman", 256, Start::Plateau, "Sound Test");
        editor.assets = Some(assets(&install));
        // A waterfall and a bench, copied from a shipped island.
        let store = shipped_objects(&install, PIRATE);
        let waterfall =
            harbour::find_records(crate::games::rules(Game::Anno117), &install, &[51204]).unwrap()
                [&51204]
                .clone();
        let bench = (store.objects.iter())
            .position(|o| {
                (o.config.as_deref())
                    .is_some_and(|c| c.contains("bench") && blockers::blocks(c, true))
            })
            .expect("pirate_01 has a bench");
        let bench_config = store.objects[bench].config.clone();
        let c = editor.island.doc.field.grid.size()[0] / 2.;
        let ground = |e: &IslandEditor, x: f32, z: f32| [x, e.island.doc.field.height([x, z]), z];
        editor.choose_object(waterfall, None);
        editor.place_at(ground(&editor, c - 20., c));
        editor.choose_object(store.template(bench), bench_config);
        let seat = ground(&editor, c + 20., c);
        editor.place_at(seat);
        let objects_before = editor.island.doc.objects.len();

        let editor_spots = |e: &mut IslandEditor| {
            e.spot_records = Some(Arc::new(
                harbour::find_records(
                    crate::games::rules(Game::Anno117),
                    &install,
                    &[
                        sound::guids(crate::games::rules(Game::Anno117)),
                        vec![crate::games::rules(Game::Anno117).build_blocker],
                    ]
                    .concat(),
                )
                .unwrap(),
            ));
            e.auto_sound_spots();
            e.auto_blockers(&install);
        };
        editor_spots(&mut editor);
        let falls: Vec<_> = (editor.island.doc.objects.iter())
            .filter(|o| sound::guids(crate::games::rules(Game::Anno117))[..3].contains(&o.guid))
            .collect();
        assert_eq!(falls.len(), 1, "one waterfall, one spot");
        let d = (falls[0].position[0] - (c - 20.)).hypot(falls[0].position[2] - c);
        assert!(d < 1., "spot {d} m from the waterfall");
        let cubes: Vec<_> = (editor.island.doc.objects.iter())
            .filter(|o| o.guid == crate::games::rules(Game::Anno117).build_blocker)
            .map(|o| {
                (
                    o.position,
                    blockers::SIZES[o.variation as usize] as f32 / 2.,
                )
            })
            .collect();
        assert!(
            cubes
                .iter()
                .any(|(p, h)| (p[0] - seat[0]).abs() <= *h && (p[2] - seat[2]).abs() <= *h),
            "no blocker over the bench at {seat:?}: {cubes:?}"
        );
        // A rerun replaces the generated ones instead of stacking more.
        let generated = editor.island.doc.objects.len() - objects_before;
        editor_spots(&mut editor);
        assert_eq!(editor.island.doc.objects.len() - objects_before, generated);

        let (_config, project) = staged(&install, &mut editor);
        let saved = objects(&saved(&project, &editor.path));
        let count = |guids: &[u32]| saved.iter().filter(|o| guids.contains(&o.guid)).count();
        assert_eq!(
            count(&sound::guids(crate::games::rules(Game::Anno117))[..3]),
            1
        );
        assert_eq!(
            count(&[crate::games::rules(Game::Anno117).build_blocker]),
            cubes.len()
        );

        // Each auto run is one undo step: undoing both reruns keeps the
        // first run's objects, the third step takes its blockers, the
        // fourth its spots.
        editor.undo(false);
        editor.undo(false);
        assert_eq!(editor.island.doc.objects.len() - objects_before, generated);
        editor.undo(false);
        assert_eq!(
            editor.island.doc.objects.len() - objects_before,
            generated - cubes.len()
        );
        editor.undo(false);
        assert_eq!(editor.island.doc.objects.len(), objects_before);
    }

    // Needs the game: trees scattered on a new island become tree cells with
    // forest chunks, forest ambience and herds around them after "Auto-fill
    // gameplay grids", in one undo step, and the grids survive a save.
    #[test]
    fn scattered_trees_derive_gameplay_grids_and_save() {
        use crate::island::catalog::Catalog;
        use anno_core::island::landscape;
        let Some(install) = install() else {
            return;
        };
        let catalog =
            Catalog::build(crate::games::rules(crate::games::of(&install)), &install).unwrap();
        let mut editor = new_island(&install, "roman", 256, Start::Plateau, "Forest Test");
        let tree = (catalog.props.iter())
            .find(|p| {
                landscape::is_harvestable_tree(
                    crate::games::rules(crate::games::of(&install)).tree_exclusions,
                    &p.path,
                )
            })
            .expect("a harvestable tree model")
            .path
            .clone();
        editor.choose_prop(&tree);
        let file = editor
            .island
            .doc
            .meshes
            .iter()
            .position(|m| *m == tree)
            .unwrap() as u32;
        editor.scatter.files = vec![file];
        // Shipped forests have a tree in about every fourth 1 m cell; the
        // default scatter density makes a grove that stays meadow.
        editor.scatter.spread.density = 30.;
        let c = editor.island.doc.field.grid.size()[0] / 2.;
        let mut brush = editor.brush;
        brush.radius = 30.;
        // A few dabs around the centre, like a short stroke.
        let mut placed = 0;
        for _ in 0..4 {
            for d in [[-20., 0.], [20., 0.], [0., -20.], [0., 20.], [0., 0.]] {
                placed += editor.scatter.fill(
                    &mut editor.island.doc,
                    [c + d[0], c + d[1]],
                    &brush,
                    &mut editor.island.next_id,
                );
            }
        }
        assert!(placed > 50, "{placed} trees scattered");

        let count = |e: &IslandEditor, kind| {
            (e.island.doc.grids.as_ref().unwrap())
                .layer(kind)
                .map_or(0, set_cells)
        };
        let before = (count(&editor, Kind::Trees), count(&editor, Kind::Herds));
        editor.history.checkpoint(&editor.island.doc);
        editor.derive_grids(None);
        let grids = editor.island.doc.grids.clone().unwrap();
        let (trees, chunks) = (
            grids.layer(Kind::Trees).unwrap(),
            grids.layer(Kind::ForestChunks).unwrap(),
        );
        // The plateau centre is flat buildable land: most trees get a cell
        // (several can share one).
        let cells = set_cells(trees);
        assert!(cells * 2 > placed, "{cells} tree cells for {placed} trees");
        for y in 0..trees.height {
            for x in 0..trees.width {
                assert_eq!(
                    trees.get(x, y) != 0,
                    chunks.get(x, y) != 0,
                    "chunk at ({x}, {y})"
                );
            }
        }
        let env = grids.layer(Kind::Environment).unwrap();
        let forest = (0..env.width * env.height)
            .filter(|&k| env.get(k % env.width, k / env.width) == 4)
            .count();
        assert!(forest > 10, "{forest} forest cells");
        assert!(count(&editor, Kind::Herds) > 1000);
        editor.undo(false);
        assert_eq!(
            (count(&editor, Kind::Trees), count(&editor, Kind::Herds)),
            before,
            "one undo step restores every derived grid"
        );
        editor.undo(true);

        let (_config, project) = staged(&install, &mut editor);
        let saved = Grids::read(&saved(&project, &editor.path)).unwrap();
        for kind in [
            Kind::Trees,
            Kind::ForestChunks,
            Kind::Environment,
            Kind::Herds,
        ] {
            assert_eq!(
                saved.layer(kind).unwrap().values,
                grids.layer(kind).unwrap().values,
                "{kind:?} after save"
            );
        }
    }

    // Needs the game. A stroke release derives land grids near the stroke
    // only. The result matches a whole-island derive. The stroke lifts the
    // coast and roughens a slope. That hits water, active area, and coast
    // bytes, plus area patches. In the editor, the land job lands the same
    // result as a UI-thread sync. A sync that takes over drops the job result.
    /// 117's Meadow over land, Sea over water.
    const MEADOW_117: super::LandEnv = super::LandEnv { ground: 8, sea: 20 };

    #[test]
    fn stroke_release_derives_land_as_the_whole_island_would() {
        use super::{LandChanges, sync_land};
        let Some(install) = install() else {
            return;
        };
        let mut editor = new_island(&install, "roman", 256, Start::Hills, "Sync Test");
        // The first land along the middle row.
        let coast = |field: &Heightfield| {
            let (g, row) = (field.grid, field.grid.depth / 2);
            let x = (0..g.width).find(|&x| field.heights[row * g.width + x] > 0.);
            (row, x.unwrap())
        };
        let mut doc = editor.island.doc.clone();
        let g = doc.field.grid;
        // Raise and roughen around the coast.
        let (row, x0) = coast(&doc.field);
        let heights = &mut Arc::make_mut(&mut doc.field).heights;
        for z in row - 30..row + 30 {
            for x in x0 - 30..x0 + 30 {
                let bump = if (x + z) % 7 == 0 { 3. } else { 1.5 };
                heights[z * g.width + x] += bump;
            }
        }
        let mut whole = (**doc.grids.as_ref().unwrap()).clone();
        LandChanges::within(
            g,
            &doc.land_heights.heights,
            &doc.field.heights,
            &whole,
            &[],
            MEADOW_117,
            None,
            None,
        )
        .apply(&mut whole);
        assert!(sync_land(&mut doc, &[], MEADOW_117));
        for kind in [Kind::Water, Kind::AreaIds] {
            let (was, now) = (layer(&editor.island.doc, kind), whole.layer(kind).unwrap());
            assert!(differ(was, now) > 0, "the stroke changes {kind:?}");
        }
        for kind in [
            Kind::Water,
            Kind::ActiveMap,
            Kind::Environment,
            Kind::WaterFlow,
            Kind::WaterInfos,
            Kind::AreaIds,
        ] {
            assert_eq!(
                differ(whole.layer(kind).unwrap(), layer(&doc, kind)),
                0,
                "{kind:?}"
            );
        }

        let raise = |editor: &mut IslandEditor, by: f32| {
            let g = editor.island.doc.field.grid;
            let (row, x0) = coast(&editor.island.doc.field);
            let heights = &mut Arc::make_mut(&mut editor.island.doc.field).heights;
            for z in row - 20..row + 20 {
                for x in x0 - 20..x0 + 20 {
                    heights[z * g.width + x] += by;
                }
            }
            editor.land_stale = true;
        };
        let layers = |g: &Grids| {
            [
                Kind::Water,
                Kind::ActiveMap,
                Kind::WaterInfos,
                Kind::AreaIds,
            ]
            .map(|k| g.layer(k).unwrap().clone())
        };
        raise(&mut editor, 2.);
        let mut synced = editor.island.doc.clone();
        let (coasts, environment) = (editor.coast_paths(), editor.land_environment());
        assert!(sync_land(&mut synced, &coasts, environment));
        let (job, work) = editor.land_job().unwrap();
        assert!(editor.land_job().is_none(), "one job at a time");
        editor.land_synced(job, work());
        let now = layers(editor.island.doc.grids.as_ref().unwrap());
        for (a, b) in now.iter().zip(&layers(synced.grids.as_ref().unwrap())) {
            assert_eq!(differ(a, b), 0, "{:?}", a.kind);
        }
        assert_eq!(
            editor.island.doc.land_heights.heights,
            editor.island.doc.field.heights
        );

        // A second stroke's job, overtaken by a sync (as a save does).
        raise(&mut editor, -4.);
        let (job, work) = editor.land_job().unwrap();
        editor.sync_land();
        let after = layers(editor.island.doc.grids.as_ref().unwrap());
        editor.land_synced(job, work());
        for (a, b) in layers(editor.island.doc.grids.as_ref().unwrap())
            .iter()
            .zip(&after)
        {
            assert_eq!(differ(a, b), 0, "late result dropped: {:?}", a.kind);
        }
        assert_eq!(
            editor.island.doc.land_heights.heights,
            editor.island.doc.field.heights
        );
    }

    // Needs the game: undo steps keep sculpted heights as patches, and
    // undo and redo walk back and forth through every state exactly,
    // sculpt and paint steps mixed, a new stroke after undos included.
    #[test]
    fn undo_steps_patch_heights_and_restore_them_exactly() {
        use super::super::{Drag, Stroke, Tool};
        let Some(install) = install() else {
            return;
        };
        let mut editor = new_island(&install, "roman", 256, Start::Hills, "Undo Heights Test");
        let stroke = |editor: &mut IslandEditor, tool: Tool, x: f32| {
            editor.tool = tool;
            let y = editor.island.doc.field.height([x, 128.]);
            let mut drag = Drag::Brush {
                stroke: Stroke::default(),
                before: Box::new(editor.island.doc.clone()),
                level: y,
                changed: false,
                hold: None,
            };
            for i in 0..6 {
                editor.continue_brush(&mut drag, [x + i as f32, y, 128.], false);
            }
            editor.views[0].drag = Some(drag);
            editor.finish_drag(0);
            if let Some((job, work)) = editor.land_job() {
                editor.land_synced(job, work());
            }
        };
        let mut states = vec![editor.island.doc.field.heights.clone()];
        for (k, tool) in [
            Tool::Raise,
            Tool::Paint,
            Tool::Raise,
            Tool::Lower,
            Tool::Paint,
            Tool::Raise,
        ]
        .into_iter()
        .enumerate()
        {
            let revision = editor.history.revision();
            stroke(&mut editor, tool, 60. + k as f32 * 20.);
            // A stroke that changes nothing makes no step.
            if editor.history.revision() != revision {
                states.push(editor.island.doc.field.heights.clone());
            }
        }
        assert!(
            states.windows(2).filter(|w| w[0] != w[1]).count() >= 4,
            "strokes sculpt"
        );
        // Only patches stay in the history, each far smaller than the map.
        let full = editor.island.doc.field.heights.len();
        for snapshot in editor.history.past_mut() {
            assert!(snapshot.field.heights.is_empty(), "stored as a patch");
            let patch = snapshot.heights_patch.as_ref().unwrap();
            assert!(patch.values.len() * 8 < full);
        }
        for want in states.iter().rev().skip(1) {
            assert!(editor.undo(false));
            assert!(editor.island.doc.field.heights == *want, "undo");
        }
        for want in states.iter().skip(1) {
            assert!(editor.undo(true));
            assert!(editor.island.doc.field.heights == *want, "redo");
        }
        let n = states.len() - 1;
        editor.undo(false);
        editor.undo(false);
        stroke(&mut editor, Tool::Raise, 200.);
        assert!(editor.undo(false));
        assert!(
            editor.island.doc.field.heights == states[n - 2],
            "a new stroke after undos"
        );
        assert!(editor.undo(false));
        assert!(editor.island.doc.field.heights == states[n - 3]);
    }

    // Undo of a ground paint stroke restores material maps, live splat control
    // texels, and drawn ground. Redo restores the stroke state. Code edits the
    // splat in place. It does not rebuild it. Only ground pages under the
    // stroke re-bake. A change box that is too small leaves stray texels.
    #[test]
    fn undoing_a_paint_stroke_restores_the_ground_exactly() {
        use super::super::{Drag, Stroke, Tool, gpu_bench::settle, water_shots::show_water_at};
        use anno_render::a7m::Splat;
        use gpui_editor_kit::gpu::{HELD_CLOCK, Offscreen};
        let Some(install) = install() else {
            return;
        };
        let install = Arc::new(install);
        let mut editor = new_island(&install, "roman", 256, Start::Hills, "Undo Paint Test");
        let hold = |t: f32| HELD_CLOCK.store(t.to_bits(), std::sync::atomic::Ordering::Relaxed);
        hold(4.);
        editor.layers.waves = false;
        settle(&mut editor, &install);
        let (cx, cz) = (128., 128.);
        let y = editor.island.doc.field.height([cx, cz]);
        let mut camera = editor.views[0].camera;
        camera.center = Some([cx, y, cz]);
        camera.pan = [0.; 2];
        camera.zoom *= 4.;
        camera.tilt = 0.9;
        let extent = editor.extent();
        let renderer = editor.renderer.clone();
        let mut target = Offscreen::new(480, 300).unwrap();
        target.render(&renderer, camera, extent).unwrap();
        // Ground pages bake a budget a frame; the exposure takes what it
        // measures at once after a pause.
        let mut draw = |editor: &mut IslandEditor| {
            settle(editor, &install);
            show_water_at(editor, 4.);
            for _ in 0..48 {
                target.frame(&renderer).unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
            target.frame(&renderer).unwrap()
        };
        let controls = |s: &Splat| -> Vec<Vec<u8>> {
            (s.indices.iter().chain(&s.weights))
                .map(|m| m.to_vec())
                .collect()
        };
        let splat = editor.splat.clone().expect("a splat");
        draw(&mut editor);
        let maps = |editor: &IslandEditor| {
            let paint = editor.island.doc.materials.clone().unwrap().paint;
            let a = paint.a7m().unwrap();
            (a.ids.clone(), a.alphas.clone())
        };
        let clean = (maps(&editor), controls(&splat), draw(&mut editor));

        // A stroke across the middle, as a drag paints it, in the set's last
        // material.
        editor.tool = Tool::Paint;
        editor.paint = *editor
            .palette
            .as_ref()
            .unwrap()
            .materials
            .keys()
            .last()
            .unwrap();
        let mut drag = Drag::Brush {
            stroke: Stroke::default(),
            before: Box::new(editor.island.doc.clone()),
            level: y,
            changed: false,
            hold: None,
        };
        for i in 0..12 {
            editor.continue_brush(&mut drag, [cx - 12. + i as f32 * 2., y, cz], false);
        }
        editor.views[0].drag = Some(drag);
        editor.finish_drag(0);
        let painted = (maps(&editor), controls(&splat), draw(&mut editor));
        assert!(
            painted.0 != clean.0 && painted.1 != clean.1,
            "the stroke paints"
        );
        assert!(painted.2 != clean.2, "and shows");

        for (redo, want, name) in [(false, &clean, "undo"), (true, &painted, "redo")] {
            assert!(editor.undo(redo));
            assert!(
                Arc::ptr_eq(editor.splat.as_ref().unwrap(), &splat),
                "{name} edits the splat in place"
            );
            assert!(maps(&editor) == want.0, "{name}: material maps");
            assert!(controls(&splat) == want.1, "{name}: splat control texels");
            let image = draw(&mut editor);
            assert!(Arc::ptr_eq(editor.splat.as_ref().unwrap(), &splat));
            let off = (image.iter().zip(&want.2))
                .filter(|(a, b)| a.abs_diff(**b) > 2)
                .count();
            assert!(off == 0, "{name}: {off} channels off in the drawn ground");
        }
    }

    // Needs the game: the scenes a stroke and its undo present keep the
    // terrain's relief tiles current, so close up the ground draws as a
    // fresh renderer draws the same island, stroke by stroke.
    #[test]
    fn painted_relief_draws_as_a_fresh_renderer_draws_it() {
        use super::super::{Drag, Stroke, Tool, gpu_bench::settle, water_shots::show_water_at};
        use gpui_editor_kit::gpu::{HELD_CLOCK, Offscreen, Renderer};
        let Some(install) = install() else {
            return;
        };
        let install = Arc::new(install);
        let mut editor = new_island(&install, "roman", 256, Start::Hills, "Relief Test");
        let hold = |t: f32| HELD_CLOCK.store(t.to_bits(), std::sync::atomic::Ordering::Relaxed);
        hold(4.);
        editor.layers.waves = false;
        // No placements: a fresh renderer takes the scene alone.
        editor.layers.vegetation = false;
        editor.layers.relief = true;
        settle(&mut editor, &install);
        let (cx, cz) = (128., 128.);
        let y = editor.island.doc.field.height([cx, cz]);
        let mut camera = editor.views[0].camera;
        camera.center = Some([cx, y, cz]);
        camera.pan = [0.; 2];
        camera.zoom *= 16.;
        camera.tilt = 0.9;
        let extent = editor.extent();
        let mut target = Offscreen::new(480, 300).unwrap();
        // Ground pages bake a budget a frame; the exposure takes what it
        // measures at once after a pause.
        let mut draw = |editor: &mut IslandEditor, renderer: &Renderer| {
            settle(editor, &install);
            show_water_at(editor, 4.);
            target.render(renderer, camera, extent).unwrap();
            for _ in 0..48 {
                target.frame(renderer).unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
            let pixels = target.frame(renderer).unwrap();
            (renderer.drawn().triangles, pixels)
        };
        // The same island through a renderer that never saw it before.
        let mut check = |editor: &mut IslandEditor, name: &str| {
            let renderer = editor.renderer.clone();
            let kept = draw(editor, &renderer);
            let fresh = Arc::new(Renderer::with_families(renderer.families()));
            editor.renderer = fresh.clone();
            editor.scene_stale = true;
            let want = draw(editor, &fresh);
            editor.renderer = renderer;
            editor.scene_stale = true;
            settle(editor, &install);
            assert_eq!(kept.0, want.0, "{name}: terrain triangles");
            let off = (kept.1.iter().zip(&want.1))
                .filter(|(a, b)| a.abs_diff(**b) > 2)
                .count();
            assert!(off == 0, "{name}: {off} channels off in the drawn ground");
            kept.0
        };
        let flat = check(&mut editor, "before");

        // The set's roughest raised material, in a stroke across tiles.
        let palette = editor.palette.clone().unwrap();
        let (&rough, _) = (palette.materials.iter())
            .filter(|(_, m)| m.displacement[0] >= 0.)
            .max_by(|a, b| {
                let span = |m: &crate::terrain::Material| m.displacement[1] - m.displacement[0];
                span(a.1).total_cmp(&span(b.1))
            })
            .unwrap();
        editor.tool = Tool::Paint;
        editor.paint = rough;
        let mut drag = Drag::Brush {
            stroke: Stroke::default(),
            before: Box::new(editor.island.doc.clone()),
            level: y,
            changed: false,
            hold: None,
        };
        for i in 0..12 {
            editor.continue_brush(&mut drag, [cx - 12. + i as f32 * 2., y, cz], false);
        }
        editor.views[0].drag = Some(drag);
        editor.finish_drag(0);
        let painted = check(&mut editor, "stroke");
        assert!(painted != flat, "the stroke changes the relief's tiles");
        assert!(editor.undo(false));
        assert_eq!(check(&mut editor, "undo"), flat);
        assert!(editor.undo(true));
        assert_eq!(check(&mut editor, "redo"), painted);
    }

    // Needs the game: a sculpt stroke leaves the shadows as they are from its
    // press on, draws them on release, and its undo draws them at once.
    #[test]
    fn a_brush_stroke_holds_the_shadows_until_its_release() {
        use super::super::{Drag, Stroke, Tool, gpu_bench::settle};
        use gpui_editor_kit::gpu::Offscreen;
        let Some(install) = install() else {
            return;
        };
        let install = Arc::new(install);
        let mut editor = new_island(&install, "roman", 256, Start::Hills, "Hold Test");
        editor.layers.vegetation = false;
        settle(&mut editor, &install);
        let (cx, cz) = (128., 128.);
        let y = editor.island.doc.field.height([cx, cz]);
        let renderer = editor.renderer.clone();
        let mut target = Offscreen::new(320, 200).unwrap();
        target
            .render(&renderer, editor.views[0].camera, editor.extent())
            .unwrap();
        let mut frame = |editor: &mut IslandEditor| {
            editor.refresh_scene();
            target.frame(&renderer).unwrap();
            renderer.drawn()
        };
        for _ in 0..8 {
            frame(&mut editor);
        }
        editor.tool = Tool::Raise;
        let mut drag = Drag::Brush {
            stroke: Stroke::default(),
            before: Box::new(editor.island.doc.clone()),
            level: y,
            changed: false,
            hold: None,
        };
        for i in 0..6 {
            editor.continue_brush(&mut drag, [cx - 6. + i as f32 * 2., y, cz], false);
            let held = frame(&mut editor);
            assert!(!held.shadow && held.cascades == 0, "dab {i}: {held:?}");
        }
        editor.views[0].drag = Some(drag);
        editor.finish_drag(0);
        let released = frame(&mut editor);
        assert!(released.shadow, "the release: {released:?}");
        assert!(editor.undo(false));
        let undone = frame(&mut editor);
        assert!(undone.shadow, "the undo: {undone:?}");
    }

    #[test]
    fn names_become_safe_paths() {
        assert_eq!(file_name(" My Isle-2! "), "my_isle_2_");
        assert_eq!(
            island_path(
                crate::games::module(Game::Anno117).islands().unwrap(),
                "roman",
                "Nova"
            ),
            "data/base/provinces/roman/islands/custom/nova/nova.a7m"
        );
    }

    #[test]
    fn map_dds_decodes_with_every_mip() {
        let side = 8;
        let rgba: Vec<u8> = (0..side * side * 4).map(|i| (i % 251) as u8).collect();
        let dds = rgba_dds(side, rgba.clone());
        let header = Dds::parse(&dds).unwrap();
        let top = header.decode(&dds, 0).unwrap();
        assert_eq!((top.width, top.height), (8, 8));
        assert_eq!(top.rgba, rgba);
        assert_eq!(
            header.mip_for(1),
            3,
            "8, 4, 2, 1: the smallest mip is level 3"
        );
    }
}
