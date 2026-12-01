// World Machine project templates. This file writes `.tmd` worlds that build
// an Anno-style island. Each build exports a 16-bit Height PNG, five Splatmap
// PNGs, and a Colormap PNG for the link.
//
// A `.tmd` ("TMDFile2") file is a tree of records. Each record holds "WM", a
// name-length byte, the name, a u64 payload size, and the payload. The payload
// holds data, or more records behind a short prefix such as a count or type
// tag. No device docs exist. Each device here copies a World Machine save.
// Sources are `devices.tmd` (one of each), `default.tmd` (WM's New Project),
// and `empty.tmd` (an empty world). Code patches name, position, id, and
// parameters in place. Parameter writes keep their byte size. Only curves
// change a record's length.
use anyhow::{Context as _, Result, bail, ensure};
use std::ops::Range;

const DEVICES: &[u8] = include_bytes!("devices.tmd");
const DEFAULT: &[u8] = include_bytes!("default.tmd");
const EMPTY: &[u8] = include_bytes!("empty.tmd");
/// One of each device the templates use. World Machine saved it through its
/// console (`--cli`: `add <type>`, `save <path>`).
const PROTOS: &[u8] = include_bytes!("protos.tmd");
/// A later set. It adds Chooser, Clamp, and the current Blur.
const PROTOS2: &[u8] = include_bytes!("protos2.tmd");
/// The colour devices: Channel Combiner, Constant, and Colorizer.
const PROTOS3: &[u8] = include_bytes!("protos3.tmd");
const MAGIC: &[u8] = b"TMDFile2";

/// Sea level as a heightfield value, and metres from 0 to 1. The link uses
/// both to turn an export into Anno heights. The shelf sits near -3 m.
/// Plateaus sit at 8-15 m. Peaks reach 40-60 m.
pub const SEA: f32 = 0.2;
pub const RANGE: f32 = 100.;
/// Scene width in metres. It matches a Large Anno island. The importer
/// resamples to each island's size, so small islands use the same world.
pub const SCENE: f32 = 384.;
/// WM's internal length unit. World coordinates, generator sizes, and render
/// extents use multiples of 8 km.
const UNIT: f32 = 8000.;
/// Scene centre in internal units (4 km). WM generators such as the radial
/// gradient centre there.
const CENTRE: f32 = 0.5;

/// Splatmap channels by role. Five RGBA images hold four channels each. One
/// image forms one theme. All templates share this layout, so a channel keeps
/// one meaning. Channels 1-16 are ground and share one weightmap. Channels
/// 17-20 are overlay patches. See `world`. Each game names the palette
/// materials for a role in `GroundNames::channels`.
pub const CHANNELS: [&str; 20] = [
    // 1 rock
    "cliff",
    "sharp cliff",
    "coastal rock",
    "gravel",
    // 2 shore
    "seagrass",
    "beach & shelf",
    "waterline",
    "shore sand",
    // 3 water
    "river bed",
    "river banks",
    "river shore",
    "pebble beach",
    // 4 ground
    "dirt",
    "dry grass",
    "lush grass",
    "grass",
    // 5 overlays
    "upland grass",
    "flowers",
    "marsh",
    "bare earth",
];

/// Theme names for the splatmap images, in order.
pub const IMAGES: [&str; 5] = ["rock", "shore", "water", "ground", "overlay"];

/// Names of the five splatmap outputs. They sort in channel order.
const SPLATMAPS: [&str; 5] = [
    "Splatmap 1",
    "Splatmap 2",
    "Splatmap 3",
    "Splatmap 4",
    "Splatmap 5",
];

/// Picks the palette material for each channel. The pick is the first file
/// whose base name starts with a game name for that channel's role. Folder
/// and region prefixes do not count.
pub fn channel_materials(
    names: &anno_core::game::GroundNames,
    materials: &[(u8, String)],
) -> Vec<[Option<u8>; 4]> {
    let files = materials.iter().map(|(id, f)| (*id, f.as_str()));
    CHANNELS
        .chunks(4)
        .map(|four| std::array::from_fn(|c| names.pick(names.channel(four[c]), files.clone())))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Template {
    /// Wide buildable plateaus behind a cliff coast. This is the default.
    /// It follows Anno's concept art.
    Plateau,
    /// The plateau with deep, sheltered inlets for harbours.
    Bay,
    /// A plateau rising to a central mountain.
    Mountain,
    /// Tiered plateaus. Inland cliffs step up to high ground, as on the rims
    /// of Anno's concept island.
    Highlands,
}

impl Template {
    pub const ALL: [Template; 4] = [
        Template::Plateau,
        Template::Bay,
        Template::Mountain,
        Template::Highlands,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Template::Plateau => "Plateau & cliffs",
            Template::Bay => "Bay coast",
            Template::Mountain => "Mountain",
            Template::Highlands => "Highlands",
        }
    }
}

// --- records -----------------------------------------------------------------

/// One record's name, size-field offset, and payload range.
#[derive(Clone, Debug)]
struct Rec {
    name: String,
    size_at: usize,
    body: Range<usize>,
}

/// Lists records in `b[range]`. It skips a prefix of up to 16 bytes.
fn records(b: &[u8], range: Range<usize>) -> Vec<Rec> {
    let Some(mut i) = (range.start..(range.start + 16).min(range.end))
        .find(|&k| b.get(k..k + 2) == Some(b"WM".as_slice()))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    while i + 3 <= range.end && &b[i..i + 2] == b"WM" {
        let name_end = i + 3 + b[i + 2] as usize;
        if name_end + 8 > range.end {
            break;
        }
        let size = u64::from_le_bytes(b[name_end..name_end + 8].try_into().unwrap()) as usize;
        let start = name_end + 8;
        if start + size > range.end {
            break;
        }
        out.push(Rec {
            name: String::from_utf8_lossy(&b[i + 3..name_end]).into_owned(),
            size_at: name_end,
            body: start..start + size,
        });
        i = start + size;
    }
    out
}

/// Follows record names from `root`. Returns the chain it walks.
fn path(b: &[u8], root: Range<usize>, names: &[&str]) -> Option<Vec<Rec>> {
    let mut chain = Vec::new();
    let mut at = root;
    for name in names {
        let r = records(b, at).into_iter().find(|r| r.name == *name)?;
        at = r.body.clone();
        chain.push(r);
    }
    Some(chain)
}

/// Replaces the last record's payload in `chain`. It then fixes each size
/// field on the path.
fn splice(b: &mut Vec<u8>, chain: &[Rec], payload: &[u8]) {
    let last = chain.last().expect("a path");
    let delta = payload.len() as i64 - last.body.len() as i64;
    for r in chain {
        let size = (r.body.len() as i64 + delta) as u64;
        b[r.size_at..r.size_at + 8].copy_from_slice(&size.to_le_bytes());
    }
    b.splice(last.body.clone(), payload.iter().copied());
}

fn record(name: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = b"WM".to_vec();
    out.push(name.len() as u8);
    out.extend(name.as_bytes());
    out.extend((payload.len() as u64).to_le_bytes());
    out.extend(payload);
    out
}

/// Fritsch-Carlson slopes for a cubic through the points. The cubic does not
/// overshoot. WM calls this curve form "Monotone Cubic".
fn monotone_slopes(p: &[[f64; 2]]) -> Vec<f64> {
    let n = p.len();
    if n < 2 {
        return vec![0.; n];
    }
    let d: Vec<f64> = p
        .windows(2)
        .map(|w| (w[1][1] - w[0][1]) / (w[1][0] - w[0][0]).max(1e-9))
        .collect();
    let mut m: Vec<f64> = (0..n)
        .map(|i| match i {
            0 => d[0],
            i if i == n - 1 => d[n - 2],
            i if d[i - 1] * d[i] <= 0. => 0.,
            i => (d[i - 1] + d[i]) / 2.,
        })
        .collect();
    for i in 0..n - 1 {
        if d[i] == 0. {
            m[i] = 0.;
            m[i + 1] = 0.;
            continue;
        }
        let (a, b) = (m[i] / d[i], m[i + 1] / d[i]);
        let s = a * a + b * b;
        if s > 9. {
            let t = 3. / s.sqrt();
            m[i] = t * a * d[i];
            m[i + 1] = t * b * d[i];
        }
    }
    m
}

/// Evaluates the curve through `p` with slopes `m` at `x`.
fn hermite(p: &[[f64; 2]], m: &[f64], x: f64) -> f64 {
    let Some(i) = p.windows(2).position(|w| x <= w[1][0]) else {
        return p.last().map_or(x, |q| q[1]);
    };
    let ([x0, y0], [x1, y1]) = (p[i], p[i + 1]);
    let h = (x1 - x0).max(1e-9);
    let t = ((x - x0) / h).clamp(0., 1.);
    let (t2, t3) = (t * t, t * t * t);
    (2. * t3 - 3. * t2 + 1.) * y0
        + (t3 - 2. * t2 + t) * h * m[i]
        + (-2. * t3 + 3. * t2) * y1
        + (t3 - t2) * h * m[i + 1]
}

// --- devices -----------------------------------------------------------------

/// One whole `Device2` record, header and payload.
#[derive(Clone)]
struct Device(Vec<u8>);

impl Device {
    fn root(&self) -> Range<usize> {
        0..self.0.len()
    }

    fn kind(&self) -> String {
        path(&self.0, self.root(), &["Device2", "ID"])
            .map(|c| String::from_utf8_lossy(&self.0[c[1].body.clone()]).into_owned())
            .unwrap_or_default()
    }

    fn inner(&self, names: &[&str]) -> Option<Vec<Rec>> {
        let mut full = vec!["Device2", "Contents", "Device"];
        full.extend(names);
        path(&self.0, self.root(), &full)
    }

    /// Finds parameter `id`. Returns its record chain from the device root.
    fn param(&self, id: &str) -> Result<Vec<Rec>> {
        let chain = self
            .inner(&["params", "ParmGroup", "parms"])
            .context("device without parameters")?;
        let parms = chain.last().unwrap().body.clone();
        for p in records(&self.0, parms) {
            let Some(r) = records(&self.0, p.body.clone())
                .into_iter()
                .find(|r| r.name == "id")
            else {
                continue;
            };
            if &self.0[r.body.clone()] == id.as_bytes() {
                let mut out = chain;
                out.push(p);
                return Ok(out);
            }
        }
        bail!("{} has no parameter {id:?}", self.kind())
    }

    /// Writes bytes at `param/val/<inner…>`. The new bytes must match the old
    /// size. Record lengths then stay fixed.
    fn put(&mut self, param: &str, inner: &[&str], bytes: &[u8]) -> Result<()> {
        let chain = self.param(param)?;
        let mut names = vec!["val"];
        names.extend(inner);
        let tail = path(&self.0, chain.last().unwrap().body.clone(), &names)
            .with_context(|| format!("{}: {param} is not {inner:?}", self.kind()))?;
        let body = tail.last().unwrap().body.clone();
        ensure!(
            body.len() == bytes.len(),
            "{}: {param} holds {} bytes, not {}",
            self.kind(),
            body.len(),
            bytes.len()
        );
        self.0[body].copy_from_slice(bytes);
        Ok(())
    }

    fn float(&mut self, param: &str, v: f32) -> Result<&mut Self> {
        self.put(param, &["float"], &v.to_le_bytes())?;
        Ok(self)
    }

    fn int(&mut self, param: &str, v: i32) -> Result<&mut Self> {
        self.put(param, &["int"], &v.to_le_bytes())?;
        Ok(self)
    }

    /// Writes a bool at the saved size. Some devices store one byte. Others
    /// store four.
    fn flag(&mut self, param: &str, on: bool) -> Result<&mut Self> {
        let chain = self.param(param)?;
        let tail = path(
            &self.0,
            chain.last().unwrap().body.clone(),
            &["val", "bool"],
        )
        .with_context(|| format!("{}: {param} is not a bool", self.kind()))?;
        let mut bytes = vec![0u8; tail.last().unwrap().body.len()];
        if let Some(first) = bytes.first_mut() {
            *first = on as u8;
        }
        self.put(param, &["bool"], &bytes)?;
        Ok(self)
    }

    fn range(&mut self, param: &str, lo: f32, hi: f32) -> Result<&mut Self> {
        let mut v = lo.to_le_bytes().to_vec();
        v.extend(hi.to_le_bytes());
        self.put(param, &["range"], &v)?;
        Ok(self)
    }

    /// Picks an enum entry by the label World Machine shows.
    fn choose(&mut self, param: &str, label: &str) -> Result<&mut Self> {
        let chain = self.param(param)?;
        let items = path(
            &self.0,
            chain.last().unwrap().body.clone(),
            &["val", "enum", "items"],
        )
        .with_context(|| format!("{}: {param} is not a choice", self.kind()))?;
        let index = records(&self.0, items.last().unwrap().body.clone())
            .iter()
            .position(|r| &self.0[r.body.clone()] == label.as_bytes())
            .with_context(|| format!("{}: {param} has no {label:?}", self.kind()))?;
        self.put(param, &["enum", "choice"], &(index as u32).to_le_bytes())?;
        Ok(self)
    }

    /// Sets a Curves device curve from (input, output) points. Points stay in
    /// 0..1 with rising x. The device stores the curve twice. One copy sits in
    /// `curvedata`. The other sits in `Contents/HeightCurve` and drives the
    /// math. A 512-entry `oldcurve` table serves old versions.
    fn curve(&mut self, points: &[[f64; 2]]) -> Result<&mut Self> {
        let slopes = monotone_slopes(points);
        // Each point stores x, y, and slope as f64. Four flag bytes follow.
        // Four more bytes stay as WM left them.
        let mut list = Vec::new();
        for (&[x, y], &m) in points.iter().zip(&slopes) {
            let mut p = Vec::with_capacity(32);
            for v in [x, y, m] {
                p.extend(v.to_le_bytes());
            }
            p.extend([0; 8]);
            list.extend(record("pt2", &p));
        }
        let spline = ["Curve1DSpline"];
        let roots: [Vec<&str>; 2] = [
            vec!["Device2", "Contents", "HeightCurve", "curve"],
            vec![
                "Device2",
                "Contents",
                "Device",
                "params",
                "ParmGroup",
                "parms",
            ],
        ];
        for (k, root) in roots.iter().enumerate() {
            // The parameter copy sits under its P4FULL record. Find it by id.
            let base = if k == 0 {
                path(&self.0, self.root(), root)
            } else {
                Some(self.param("curvedata")?).map(|mut c| {
                    c.extend(
                        path(
                            &self.0,
                            c.last().unwrap().body.clone(),
                            &["val", "custom", "value"],
                        )
                        .unwrap_or_default(),
                    );
                    c
                })
            };
            let Some(base) = base else {
                continue;
            };
            for (field, payload) in [
                ("numpts", (points.len() as u32).to_le_bytes().to_vec()),
                ("pointlist", list.clone()),
            ] {
                let mut chain = base.clone();
                chain.extend(
                    path(
                        &self.0,
                        chain.last().unwrap().body.clone(),
                        &[spline[0], field],
                    )
                    .with_context(|| format!("curve without {field}"))?,
                );
                splice(&mut self.0, &chain, &payload);
            }
        }
        if let Some(table) = path(
            &self.0,
            self.root(),
            &["Device2", "Contents", "HeightCurve", "oldcurve"],
        ) {
            let body = table.last().unwrap().body.clone();
            let n = body.len() / 4;
            let mut v = Vec::with_capacity(body.len());
            for i in 0..n {
                let x = i as f64 / (n - 1).max(1) as f64;
                v.extend((hermite(points, &slopes, x) as f32).to_le_bytes());
            }
            self.0[body].copy_from_slice(&v);
        }
        Ok(self)
    }

    /// Sets canvas position, display name, and id. The name also names the
    /// output file.
    fn place(&mut self, at: [i32; 2], name: &str, id: u32) -> Result<()> {
        let basic = self.inner(&["basic"]).context("device without basic")?;
        let body = basic.last().unwrap().body.clone();
        ensure!(body.len() >= 32, "basic is {} bytes", body.len());
        let mut v = at[0].to_le_bytes().to_vec();
        v.extend(at[1].to_le_bytes());
        // The name field holds 24 bytes. Unnamed devices can hold stale bytes.
        let mut label = [0u8; 24];
        let n = name.len().min(23);
        label[..n].copy_from_slice(&name.as_bytes()[..n]);
        v.extend(label);
        self.0[body.start..body.start + 32].copy_from_slice(&v);
        let id_chain = self.inner(&["id"]).context("device without id")?;
        let body = id_chain.last().unwrap().body.clone();
        self.0[body].copy_from_slice(&id.to_le_bytes());
        Ok(())
    }
}

/// Lists each device in a saved world.
fn devices_of(world: &[u8]) -> Vec<Device> {
    let Some(chain) = path(world, MAGIC.len()..world.len(), &["DEVICEWORLD", "Devices"]) else {
        return Vec::new();
    };
    let body = chain.last().unwrap().body.clone();
    records(world, body)
        .into_iter()
        .filter(|r| r.name == "Device2")
        .map(|r| Device(world[r.body.start - 8 - 3 - r.name.len()..r.body.end].to_vec()))
        .collect()
}

/// Finds a saved device of `kind`. A named match in WM's New Project wins
/// first. It holds set-up outputs and the weightmap. Other kinds come from
/// the proto sets, then New Project, then `devices.tmd`.
fn prototype(kind: &str, named: Option<&str>) -> Result<Device> {
    let default = devices_of(DEFAULT);
    let named_match = named.and_then(|n| {
        default.iter().find(|d| {
            d.kind() == kind
                && d.inner(&["basic"]).is_some_and(|c| {
                    let b = &d.0[c.last().unwrap().body.clone()];
                    b.get(8..8 + n.len()) == Some(n.as_bytes())
                })
        })
    });
    named_match
        .cloned()
        .or_else(|| devices_of(PROTOS2).into_iter().find(|d| d.kind() == kind))
        .or_else(|| devices_of(PROTOS3).into_iter().find(|d| d.kind() == kind))
        .or_else(|| devices_of(PROTOS).into_iter().find(|d| d.kind() == kind))
        .or_else(|| default.iter().find(|d| d.kind() == kind).cloned())
        .or_else(|| devices_of(DEVICES).into_iter().find(|d| d.kind() == kind))
        .with_context(|| format!("no saved {kind} device"))
}

/// A device graph ready to write as a world.
struct Graph {
    devices: Vec<Device>,
    /// (from, output port, to, input port)
    links: Vec<(usize, u8, usize, u8)>,
}

impl Graph {
    fn add(&mut self, kind: &str, name: &str, at: [i32; 2]) -> Result<usize> {
        let mut d = prototype(kind, Some(name))?;
        // Ids need to stay unique in this world only.
        d.place(at, name, 0x200 + self.devices.len() as u32)?;
        self.devices.push(d);
        Ok(self.devices.len() - 1)
    }

    fn get(&mut self, i: usize) -> &mut Device {
        &mut self.devices[i]
    }

    fn link(&mut self, from: usize, out: u8, to: usize, input: u8) {
        self.links.push((from, out, to, input));
    }

    /// Writes the empty world with these devices, wires, and water level.
    fn write(&self, sea: f32) -> Result<Vec<u8>> {
        let mut b = EMPTY.to_vec();
        // Set the scale first. The scene spans one island. The work range
        // spans RANGE metres. Slopes, erosion, and 0..1 export heights then
        // match Anno units. WorldCommonData stores top height in WM units
        // after a u32 version. Both render extent copies store (x0, y0, x1, y1).
        let root = MAGIC.len()..b.len();
        let common = path(&b, root.clone(), &["DEVICEWORLD", "WorldCommonData"])
            .context("no WorldCommonData")?;
        let body = common.last().unwrap().body.clone();
        b[body.start + 4..body.start + 8].copy_from_slice(&(RANGE / UNIT).to_le_bytes());
        let half = SCENE / UNIT / 2.;
        let mut loc = Vec::new();
        for v in [CENTRE - half, CENTRE - half, CENTRE + half, CENTRE + half] {
            loc.extend(v.to_le_bytes());
        }
        let rext = b
            .windows(4)
            .position(|w| w == b"REXT")
            .context("no REXT render extents")?;
        b[rext + 5..rext + 21].copy_from_slice(&loc);
        let re = path(
            &b,
            root.clone(),
            &["DEVICEWORLD", "RenderExtentsLTE", "list", "RE", "loc"],
        )
        .context("no RE extents")?;
        let body = re.last().unwrap().body.clone();
        b[body].copy_from_slice(&loc);
        let root = MAGIC.len()..b.len();
        let chain = path(&b, root.clone(), &["DEVICEWORLD", "Devices"]).context("no Devices")?;
        let mut payload = (self.devices.len() as u32).to_le_bytes().to_vec();
        for d in &self.devices {
            payload.extend(&d.0);
        }
        splice(&mut b, &chain, &payload);
        // One wire is 01, source index u16, output port, 01, target index
        // u16, input port, then 00. A final 00 ends the list.
        let mut links = Vec::new();
        for &(from, out, to, input) in &self.links {
            links.push(1);
            links.extend((from as u16).to_le_bytes());
            links.push(out);
            links.push(1);
            links.extend((to as u16).to_le_bytes());
            links.extend([input, 0]);
        }
        links.push(0);
        let root = MAGIC.len()..b.len();
        let chain = path(&b, root, &["DEVICEWORLD", "Links"]).context("no Links")?;
        splice(&mut b, &chain, &links);
        // The water guide stores a mode byte, then the level. The 3D view
        // shows it. WM's sea then sits at the island's sea level.
        for names in [
            &["DEVICEWORLD", "Waterlevel"][..],
            &["projectauxdata", "guideWater"][..],
        ] {
            let root = MAGIC.len()..b.len();
            if let Some(c) = path(&b, root, names) {
                let body = c.last().unwrap().body.clone();
                if body.len() >= 5 {
                    b[body.start + 1..body.start + 5].copy_from_slice(&sea.to_le_bytes());
                }
            }
        }
        Ok(b)
    }
}

// --- templates ---------------------------------------------------------------

/// Converts metres to WM's internal unit. Generator sizes and erosion use it.
fn m(metres: f32) -> f32 {
    metres / UNIT
}

/// Builds a world for `template`. `seed` shifts the noise. The same template
/// then yields a new island per seed.
pub fn world(template: Template, seed: u32) -> Result<Vec<u8>> {
    use Template::*;
    let mut g = Graph {
        devices: Vec::new(),
        links: Vec::new(),
    };
    let col = |c: i32| -800 + c * 160;
    let row = |r: i32| -300 + r * 90;
    let seed = |k: u32| (seed.wrapping_mul(2_654_435_761).wrapping_add(k * 7919) % 60_000) as i32;

    // Build the outline from a radial falloff. Large noise warps it. The warp
    // gives lobes, bays, and peninsulas in place of a circle. Small noise
    // then roughens the coast.
    let falloff = g.add("CGRD", "Island falloff", [col(0), row(0)])?;
    // Cone gives an even slope to the edge. Spherical steepens at the edge.
    // It would squeeze the coast profile into a cliff.
    g.get(falloff).choose("type", "Cone")?.float(
        "width",
        m(match template {
            Highlands => 300.,
            Bay => 290.,
            _ => 280.,
        }),
    )?;
    let warp_noise = g.add("APRL", "Warp noise", [col(0), row(1)])?;
    g.get(warp_noise)
        .float("Scale", m(if template == Highlands { 200. } else { 260. }))?
        .int("Seed", seed(1))?
        .choose("Style", "Basic")?;
    let warp = g.add("WARP", "Warp outline", [col(1), row(0)])?;
    // Strength uses world units. At 0.08 a 300 m island gains lobes and a
    // bay. At 0.7 it breaks into fjords.
    g.get(warp).float(
        "Strength",
        match template {
            Bay => 0.12,
            Highlands => 0.1,
            Mountain => 0.05,
            Plateau => 0.08,
        },
    )?;
    g.link(falloff, 0, warp, 0);
    g.link(warp_noise, 0, warp, 1);
    let coast = g.add("APRL", "Coast noise", [col(1), row(1)])?;
    g.get(coast)
        .float("Scale", m(90.))?
        .int("Seed", seed(2))?
        .choose("Style", "Basic")?;
    let shape = g.add("CMB2", "Shape", [col(2), row(0)])?;
    g.get(shape)
        .choose("Method", "Average")?
        .float("Strength", if template == Highlands { 0.75 } else { 0.25 })?;
    g.link(warp, 0, shape, 0);
    g.link(coast, 0, shape, 1);
    // The warp can push land to the scene edge. A wider plain falloff holds
    // a ring of open sea for ships around the island.
    let border = g.add("CGRD", "Sea border", [col(1), row(2)])?;
    g.get(border)
        .choose("type", "Spherical")?
        .float("width", m(240.))?;
    let bounded = g.add("CMB2", "Keep sea border", [col(2), row(1)])?;
    g.get(bounded)
        .choose("Method", "Multiply")?
        .float("Strength", 1.)?;
    g.link(shape, 0, bounded, 0);
    g.link(border, 0, bounded, 1);
    let shape = bounded;

    // Two coast profiles share one shape. The gentle profile runs from beach
    // to grass. It rises over ~40 m to the plateau. Each gentle shore can then
    // reach the interior. The cliff profile steps up from a narrow beach.
    // Noise picks cliff stretches. Heights use SEA + metres / RANGE. The
    // shelf sits at -3 m.
    let h = |metres: f64| (SEA as f64) + metres / RANGE as f64;
    let sea_floor = [[0.0, h(-18.)], [0.3, h(-12.)], [0.4, h(-3.5)]];
    let gentle = [
        [0.455, h(-1.2)],
        [0.48, h(0.4)],
        [0.52, h(1.2)],
        [0.6, h(2.8)],
        [0.7, h(5.)],
        [0.82, h(8.)],
        [1.0, h(11.)],
    ];
    let cliff = [
        [0.45, h(-2.)],
        [0.475, h(0.6)],
        [0.5, h(7.)],
        [0.6, h(9.)],
        [0.75, h(11.)],
        [0.9, h(13.)],
        [1.0, h(15.)],
    ];
    let soft = g.add("CURV", "Gentle coast", [col(3), row(0)])?;
    g.get(soft).curve(&[&sea_floor[..], &gentle[..]].concat())?;
    let steep = g.add("CURV", "Cliff coast", [col(3), row(1)])?;
    g.get(steep).curve(&[&sea_floor[..], &cliff[..]].concat())?;
    g.link(shape, 0, soft, 0);
    g.link(shape, 0, steep, 0);
    let character = g.add("APRL", "Coast character", [col(2), row(3)])?;
    g.get(character)
        .float("Scale", m(130.))?
        .int("Seed", seed(6))?
        .choose("Style", "Basic")?;
    // Noise past this level marks cliff coast. The level sets its share.
    let cliff_from = match template {
        Highlands => 0.5,
        Plateau | Mountain => 0.58,
        Bay => 0.62,
    };
    let cliffs = g.add("CURV", "Cliff stretches", [col(3), row(3)])?;
    g.get(cliffs).curve(&[
        [0.0, 0.0],
        [cliff_from, 0.0],
        [cliff_from + 0.08, 1.0],
        [1.0, 1.0],
    ])?;
    g.link(character, 0, cliffs, 0);
    let coastline = g.add("CHOS", "Coast type", [col(4), row(0)])?;
    g.link(soft, 0, coastline, 0);
    g.link(steep, 0, coastline, 1);
    g.link(cliffs, 0, coastline, 2);

    // Add rolling detail and low hills. Keep both low. Ground must stay buildable.
    let detail = g.add("APRL", "Ground detail", [col(4), row(1)])?;
    g.get(detail)
        .float("Scale", m(45.))?
        .int("Seed", seed(3))?
        .choose("Style", "Smooth Billowy")?;
    let rough = g.add("CMB2", "Add detail", [col(5), row(0)])?;
    g.get(rough)
        .choose("Method", "Add")?
        .float("Strength", 0.02)?;
    g.link(coastline, 0, rough, 0);
    g.link(detail, 0, rough, 1);
    let hills = g.add("APRL", "Hills", [col(5), row(1)])?;
    g.get(hills)
        .float("Scale", m(160.))?
        .int("Seed", seed(4))?
        .choose("Style", "Smooth Billowy")?;
    let rolled = g.add("CMB2", "Add hills", [col(6), row(0)])?;
    g.get(rolled)
        .choose("Method", "Add")?
        .float("Strength", 0.045)?;
    g.link(rough, 0, rolled, 0);
    g.link(hills, 0, rolled, 1);

    // Build a mountain range from ridged noise. Large noise picks its site.
    // An inland mask keeps it off the coast. It reads as a range on one side,
    // not as a centre cone.
    let range_noise = g.add("APRL", "Range placement", [col(4), row(4)])?;
    g.get(range_noise)
        .float("Scale", m(230.))?
        .int("Seed", seed(7))?
        .choose("Style", "Basic")?;
    let range_band = g.add("CURV", "Range band", [col(5), row(4)])?;
    let (band_from, band_to) = if template == Mountain {
        (0.42, 0.62)
    } else {
        (0.52, 0.7)
    };
    g.get(range_band)
        .curve(&[[0.0, 0.0], [band_from, 0.0], [band_to, 1.0], [1.0, 1.0]])?;
    g.link(range_noise, 0, range_band, 0);
    let inland = g.add("CURV", "Inland", [col(5), row(5)])?;
    g.get(inland)
        .curve(&[[0.0, 0.0], [0.56, 0.0], [0.72, 1.0], [1.0, 1.0]])?;
    g.link(shape, 0, inland, 0);
    let place = g.add("CMB2", "Range mask", [col(6), row(4)])?;
    g.get(place)
        .choose("Method", "Multiply")?
        .float("Strength", 1.)?;
    g.link(range_band, 0, place, 0);
    g.link(inland, 0, place, 1);
    let ridges = g.add("APRL", "Ridges", [col(6), row(5)])?;
    g.get(ridges)
        .float("Scale", m(90.))?
        .int("Seed", seed(5))?
        .choose("Style", "Ridged")?;
    let range = g.add("CMB2", "Range", [col(7), row(4)])?;
    g.get(range)
        .choose("Method", "Multiply")?
        .float("Strength", 1.)?;
    g.link(place, 0, range, 0);
    g.link(ridges, 0, range, 1);
    let raised = g.add("CMB2", "Add range", [col(7), row(0)])?;
    g.get(raised).choose("Method", "Add")?.float(
        "Strength",
        match template {
            Mountain => 0.55,
            Highlands => 0.3,
            Plateau => 0.25,
            Bay => 0.18,
        },
    )?;
    g.link(rolled, 0, raised, 0);
    g.link(range, 0, raised, 1);

    // Erosion carves gullies and valleys. Its flow mask marks wet paths. The
    // code cuts the strongest flow in as river channels near 2 m deep. The
    // channels run to the sea. Weathering then softens the cuts.
    let erosion = g.add("ERD2", "Erosion", [col(8), row(0)])?;
    g.get(erosion)
        .float("Amount", 60.)?
        .float("featureScale", m(40.))?;
    g.link(raised, 0, erosion, 0);
    let channels = g.add("CURV", "River channels", [col(8), row(2)])?;
    g.get(channels)
        .curve(&[[0.0, 0.0], [0.45, 0.0], [0.8, 1.0], [1.0, 1.0]])?;
    // Erosion outputs count from 0. Output 1 is the flow mask.
    g.link(erosion, 1, channels, 0);
    let soften = g.add("BLUR", "Soften channels", [col(9), row(2)])?;
    // Scale-independent blur reads radius against the whole world. It smears
    // a 2 m channel away. With it off, radius stays local. The curve above
    // cuts strong flow only. Sharp cuts on each trickle would form fjords.
    g.get(soften)
        .float("Blur radius", 2.)?
        .flag("Scale-independant", false)?;
    g.link(channels, 0, soften, 0);
    let carved = g.add("CMB2", "Carve rivers", [col(9), row(0)])?;
    g.get(carved)
        .choose("Method", "Subtract")?
        .float("Strength", 0.025)?;
    g.link(erosion, 0, carved, 0);
    g.link(soften, 0, carved, 1);
    let weather = g.add("EWTH", "Weathering", [col(10), row(0)])?;
    // Use less talus than WM's default. At island scale it reads as speckle.
    g.get(weather).float("Talus Production", 0.25)?;
    g.link(carved, 0, weather, 0);
    let terrain = weather;

    let height = g.add("OUTP", "Height", [col(11), row(0)])?;
    g.get(height)
        .choose("format", "PNG (16bit)")?
        .flag("exportAlways", true)?;
    g.link(terrain, 0, height, 0);

    // Build the colormap for ground tint. The importer reads tint against the
    // image mean. Tone shifts matter, not the flat base. Each channel starts
    // flat. Three masks add or subtract from it. Wet ground comes from flow,
    // blurred along valleys and gullies. It turns greener and darker. Dry
    // slopes turn warmer and lighter. Large noise breaks flat plains. Flow
    // runs low away from main channels. Lift it first, then blur it wide.
    let flow = g.add("CURV", "Wet ground", [col(8), row(7)])?;
    g.get(flow)
        .curve(&[[0.0, 0.0], [0.04, 0.5], [0.15, 0.9], [1.0, 1.0]])?;
    g.link(erosion, 1, flow, 0);
    let wet_band = g.add("BLUR", "Wetness", [col(9), row(7)])?;
    g.get(wet_band)
        .float("Blur radius", 2.)?
        .flag("Scale-independant", false)?;
    g.link(flow, 0, wet_band, 0);
    // Slope picks have hard edges at island scale. A blur fades dry ground in
    // over a few metres.
    let steep = g.add("SSEL", "Dry slopes", [col(8), row(8)])?;
    g.get(steep)
        .range("range", 15., 45.)?
        .float("Falloff", 0.5)?;
    g.link(terrain, 0, steep, 0);
    let dry_band = g.add("BLUR", "Dryness", [col(9), row(8)])?;
    g.get(dry_band)
        .float("Blur radius", 1.5)?
        .flag("Scale-independant", false)?;
    g.link(steep, 0, dry_band, 0);
    // Keep tint on land. The shelf drops fast and flow runs under water.
    // Both would move tint shifts into the sea.
    let land = g.add("HSEL", "Land", [col(8), row(9)])?;
    g.get(land)
        .range("range", SEA + 0.003, 1.)?
        .float("Falloff", 0.02)?;
    g.link(terrain, 0, land, 0);
    let on_land = |g: &mut Graph, mask: usize, name: &str, r: i32| -> Result<usize> {
        let m = g.add("CMB2", name, [col(10) - 80, row(r)])?;
        g.get(m)
            .choose("Method", "Multiply")?
            .float("Strength", 1.)?;
        g.link(mask, 0, m, 0);
        g.link(land, 0, m, 1);
        Ok(m)
    };
    let wet = on_land(&mut g, wet_band, "Wet land", 7)?;
    let dry = on_land(&mut g, dry_band, "Dry land", 8)?;
    let patches = g.add("APRL", "Tint patches", [col(9), row(9)])?;
    g.get(patches)
        .float("Scale", m(140.))?
        .int("Seed", seed(8))?
        .choose("Style", "Smooth Billowy")?;
    // Weights run as (wet, dry, patches) per channel. A negative weight subtracts.
    let channels = [
        ("Tint red", [-0.1f32, 0.1, 0.05]),
        ("Tint green", [0.06, 0.03, 0.05]),
        ("Tint blue", [-0.03, -0.05, 0.03]),
    ];
    let combine = g.add("PRCC", "Tint channels", [col(12), row(8)])?;
    for (c, (name, weights)) in channels.into_iter().enumerate() {
        let base = g.add("CHGT", name, [col(10), row(7 + c as i32)])?;
        // Start mid-range. A few percent each way then stays in 0..1.
        g.get(base).float("Height", 0.5)?;
        let mut at = base;
        for (k, (source, w)) in [wet, dry, patches].into_iter().zip(weights).enumerate() {
            let step = g.add(
                "CMB2",
                if w < 0. { "Tint less" } else { "Tint more" },
                [col(10) + 40 * (k as i32 + 1), row(7 + c as i32)],
            )?;
            g.get(step)
                .choose("Method", if w < 0. { "Subtract" } else { "Add" })?
                .float("Strength", w.abs())?;
            g.link(at, 0, step, 0);
            g.link(source, 0, step, 1);
            at = step;
        }
        g.link(at, 0, combine, c as u8);
    }
    let colormap = g.add("PRBO", "Colormap", [col(13), row(8)])?;
    g.get(colormap)
        .choose("File Format", "PNG  (8bits/channel)")?
        .flag("Output File on every Build", true)?;
    g.link(combine, 0, colormap, 0);

    // Build splatmaps as 20 channels in five RGBA images. Retail islands use
    // near 20 ground materials. Each channel starts as a mask. The weightmap
    // uses equal priority. Masks compete by strength. `CHANNELS` maps each
    // channel to a palette role.
    let h = |metres: f32| SEA + metres / RANGE;
    let mut masks: Vec<usize> = Vec::new();
    let mut row_at = 12;
    let mut next = |g: &mut Graph, kind: &str, name: &str| -> Result<usize> {
        row_at += 1;
        g.add(kind, name, [col(10), row(row_at)])
    };
    let times = |g: &mut Graph, a: usize, b: usize, name: &str| -> Result<usize> {
        let m = g.add("CMB2", name, [col(11), row(14)])?;
        g.get(m)
            .choose("Method", "Multiply")?
            .float("Strength", 1.)?;
        g.link(a, 0, m, 0);
        g.link(b, 0, m, 1);
        Ok(m)
    };
    let slope = |g: &mut Graph,
                 next: &mut dyn FnMut(&mut Graph, &str, &str) -> Result<usize>,
                 name: &str,
                 lo: f32,
                 hi: f32,
                 falloff: f32|
     -> Result<usize> {
        let m = next(g, "SSEL", name)?;
        g.get(m).range("range", lo, hi)?.float("Falloff", falloff)?;
        g.link(terrain, 0, m, 0);
        Ok(m)
    };
    let band = |g: &mut Graph,
                next: &mut dyn FnMut(&mut Graph, &str, &str) -> Result<usize>,
                name: &str,
                lo: f32,
                hi: f32,
                falloff: f32|
     -> Result<usize> {
        let m = next(g, "HSEL", name)?;
        g.get(m)
            // A height range outside 0..1 crashes World Machine mid-build.
            .range("range", h(lo).clamp(0., 1.), h(hi).clamp(0., 1.))?
            .float("Falloff", falloff)?;
        g.link(terrain, 0, m, 0);
        Ok(m)
    };
    // Makes soft noise patches past `from`. Meadows use them for variety.
    let patch = |g: &mut Graph,
                 next: &mut dyn FnMut(&mut Graph, &str, &str) -> Result<usize>,
                 name: &str,
                 size: f32,
                 k: u32,
                 from: f64|
     -> Result<usize> {
        let n = next(g, "APRL", &format!("{name} noise"))?;
        g.get(n)
            .float("Scale", m(size))?
            .int("Seed", seed(20 + k))?
            .choose("Style", "Basic")?;
        let c = next(g, "CURV", name)?;
        g.get(c)
            .curve(&[[0.0, 0.0], [from, 0.0], [from + 0.12, 1.0], [1.0, 1.0]])?;
        g.link(n, 0, c, 0);
        Ok(c)
    };
    // Flat sea floor counts as gentle slope. Mask it out. It must stay sea.
    let gentle_any = slope(&mut g, &mut next, "Gentle", 0., 14., 0.3)?;
    let gentle = times(&mut g, gentle_any, land, "Gentle land")?;
    let high = band(&mut g, &mut next, "Highland", 22., 100., 0.1)?;
    let screen = |g: &mut Graph, a: usize, b: usize, name: &str| -> Result<usize> {
        let u = g.add("CMB2", name, [col(11), row(14)])?;
        g.get(u).choose("Method", "Screen")?.float("Strength", 1.)?;
        g.link(a, 0, u, 0);
        g.link(b, 0, u, 1);
        Ok(u)
    };
    // Channels follow `CHANNELS`. Retail islands set where each role lands.

    // Image 1 holds rock. Cliffs sit on steep land. Sharp faces split off.
    // Coastal rock hugs the shore. Retail puts it at or under the waterline,
    // not inland. Gravel marks scree fall and mid slopes.
    let cliff = slope(&mut g, &mut next, "Cliff", 35., 90., 0.12)?;
    masks.push(times(&mut g, cliff, land, "Cliff on land")?);
    let sharp = slope(&mut g, &mut next, "Sharp cliff", 48., 90., 0.1)?;
    masks.push(times(&mut g, sharp, land, "Sharp cliff on land")?);
    let rough = slope(&mut g, &mut next, "Rough", 12., 90., 0.2)?;
    let shore_band = band(&mut g, &mut next, "Shore band", -6., 3., 0.02)?;
    masks.push(times(&mut g, rough, shore_band, "Coastal rock")?);
    let scree = next(&mut g, "CURV", "Scree")?;
    g.get(scree)
        .curve(&[[0.0, 0.0], [0.35, 0.0], [0.7, 1.0], [1.0, 1.0]])?;
    g.link(erosion, 3, scree, 0);
    let mid = slope(&mut g, &mut next, "Middling slopes", 20., 32., 0.25)?;
    let gravel = screen(&mut g, scree, mid, "Scree or slope")?;
    masks.push(times(&mut g, gravel, land, "Gravel")?);

    // Image 2 holds shore bands from sea upward. Seagrass sits in shallows.
    // Beach sand runs from shelf to beach. Retail uses one material for both.
    // A wet band marks the waterline. Dry sand sits just above it.
    masks.push(band(&mut g, &mut next, "Seagrass", -6., -1.2, 0.02)?);
    masks.push(band(&mut g, &mut next, "Beach and shelf", -15., 0.8, 0.01)?);
    masks.push(band(&mut g, &mut next, "Waterline", -0.4, 0.4, 0.01)?);
    masks.push(band(&mut g, &mut next, "Shore sand", 0.6, 3., 0.02)?);

    // Image 3 holds water edges. Pebbles line carved channels. Mud marks the
    // banks. A wide damp shore follows rivers. Pebble coves dot the beach.
    masks.push(times(&mut g, soften, land, "River bed")?);
    let banks = next(&mut g, "CURV", "Wet banks")?;
    g.get(banks)
        .curve(&[[0.0, 0.0], [0.12, 0.0], [0.35, 1.0], [1.0, 1.0]])?;
    g.link(erosion, 1, banks, 0);
    let narrow = next(&mut g, "BLUR", "Bank width")?;
    g.get(narrow)
        .float("Blur radius", 1.5)?
        .flag("Scale-independant", false)?;
    g.link(banks, 0, narrow, 0);
    masks.push(times(&mut g, narrow, land, "River banks")?);
    let wide = next(&mut g, "BLUR", "Shore width")?;
    g.get(wide)
        .float("Blur radius", 4.)?
        .flag("Scale-independant", false)?;
    g.link(banks, 0, wide, 0);
    let damp_shore = times(&mut g, wide, gentle, "River shore")?;
    masks.push(damp_shore);
    let coves = patch(&mut g, &mut next, "Pebble coves", 80., 4, 0.6)?;
    let beachy = band(&mut g, &mut next, "Cove band", -0.6, 1.5, 0.02)?;
    masks.push(times(&mut g, coves, beachy, "Pebble beach")?);

    // Image 4 holds ground cover. Dirt marks worn ridges. Dry grass marks
    // slopes. Lush grass marks wet ground. Base grass fills the rest.
    let wear = next(&mut g, "CURV", "Worn ground")?;
    g.get(wear)
        .curve(&[[0.0, 0.0], [0.5, 0.0], [0.85, 1.0], [1.0, 1.0]])?;
    g.link(erosion, 2, wear, 0);
    masks.push(times(&mut g, wear, land, "Dirt")?);
    let dry = slope(&mut g, &mut next, "Dry grass", 11., 20., 0.4)?;
    masks.push(times(&mut g, dry, land, "Dry grass on land")?);
    let damp = next(&mut g, "CURV", "Damp ground")?;
    g.get(damp)
        .curve(&[[0.0, 0.0], [0.5, 0.0], [0.85, 1.0], [1.0, 1.0]])?;
    g.link(wet, 0, damp, 0);
    masks.push(times(&mut g, damp, gentle, "Lush grass")?);
    // Base grass fills land the other channels leave. Screen forms their
    // union as 1 - (1 - a)(1 - b). Invert it. Faint traces do not count.
    // Grass stays full to a union of 0.25 and drops by 0.6.
    let mut union = masks[0];
    for &mask in &masks[1..] {
        union = screen(&mut g, union, mask, "Union")?;
    }
    let rest = next(&mut g, "CURV", "Grass")?;
    g.get(rest)
        .curve(&[[0.0, 1.0], [0.25, 1.0], [0.6, 0.0], [1.0, 0.0]])?;
    g.link(union, 0, rest, 0);
    masks.push(times(&mut g, rest, land, "Grass on land")?);

    // Image 5 holds overlay patches. They add upland grass, flower meadows,
    // marsh on low flat ground, and bare earth.
    let mut overlays: Vec<usize> = Vec::new();
    overlays.push(times(&mut g, high, gentle, "Upland grass")?);
    let flowers = patch(&mut g, &mut next, "Flower meadow", 70., 1, 0.62)?;
    overlays.push(times(&mut g, flowers, gentle, "Flowers")?);
    let flat = slope(&mut g, &mut next, "Flat", 0., 4., 0.3)?;
    let low = band(&mut g, &mut next, "Low land", 0.3, 2., 0.02)?;
    overlays.push(times(&mut g, flat, low, "Marsh")?);
    let earth = patch(&mut g, &mut next, "Bare earth", 45., 3, 0.72)?;
    overlays.push(times(&mut g, earth, land, "Earth")?);
    debug_assert_eq!(masks.len() + overlays.len(), CHANNELS.len());

    // World Machine Basic crashes on a weightmap with more than 16 inputs.
    // Ground gets one map with 16 channels. They sum to one at each point.
    // Overlays get a second map. Its fifth input is a constant. It wins where
    // no patch sits. Overlays then read zero there and near 75 % in a patch.
    // The link adds weights, so overlays blend over ground.
    let weights = g.add("NORM", "Weights", [col(12), row(16)])?;
    g.get(weights)
        .int("Number of Inputs", masks.len() as i32)?
        .choose("outputType", "Weight map (packed)")?
        // Masks compete by strength. A top-first rule decays later inputs so
        // fast across 16 slots that the last ones never win.
        .choose("Priority Behavior", "Equal priority")?
        .float("Exclusion", 0.3)?;
    for (port, mask) in masks.iter().enumerate() {
        g.link(*mask, 0, weights, port as u8);
    }
    let none = g.add("CHGT", "No overlay", [col(11), row(22)])?;
    g.get(none).float("Height", 0.35)?;
    let overlay = g.add("NORM", "Overlay weights", [col(12), row(22)])?;
    g.get(overlay)
        .int("Number of Inputs", overlays.len() as i32 + 1)?
        .choose("outputType", "Weight map (packed)")?
        .choose("Priority Behavior", "Equal priority")?;
    for (port, mask) in overlays.iter().chain([&none]).enumerate() {
        g.link(*mask, 0, overlay, port as u8);
    }
    // Export one image per four channels. Names sort in channel order. Skip
    // the overlay map's second image. It holds the "none" channel only.
    for (k, name) in SPLATMAPS.iter().enumerate() {
        let out = g.add("PRBO", name, [col(13), row(14 + k as i32)])?;
        g.get(out)
            .choose("File Format", "PNG  (8bits/channel)")?
            .flag("Output File on every Build", true)?;
        if k < 4 {
            g.link(weights, k as u8, out, 0);
        } else {
            g.link(overlay, 0, out, 0);
        }
    }

    g.write(SEA)
}

#[cfg(test)]
mod tests {
    use super::{MAGIC, Template, devices_of, path, records, world};

    /// Reads parameter `param` bytes from the device named `name` in a world.
    fn value(b: &[u8], name: &str, param: &str, inner: &[&str]) -> Vec<u8> {
        let d = devices_of(b)
            .into_iter()
            .find(|d| {
                d.inner(&["basic"]).is_some_and(|c| {
                    let body = &d.0[c.last().unwrap().body.clone()];
                    body.get(8..8 + name.len()) == Some(name.as_bytes())
                })
            })
            .unwrap_or_else(|| panic!("no device {name}"));
        let chain = d.param(param).unwrap();
        let mut names = vec!["val"];
        names.extend(inner);
        let tail = path(&d.0, chain.last().unwrap().body.clone(), &names).unwrap();
        d.0[tail.last().unwrap().body.clone()].to_vec()
    }

    #[test]
    fn channels_pick_palette_materials_by_role() {
        let palette: Vec<(u8, String)> = [
            (2, "x/cliff_limestone_01.xml"),
            (9, "x/rock_limestone_01.xml"),
            (21, "x/river_pebbles_01.xml"),
            (7, "x/beach_04.xml"),
            (1, "x/grass_01_e.xml"),
            (13, "x/grass_01_f_dark.xml"),
        ]
        .map(|(id, f)| (id, f.to_owned()))
        .into();
        let c = super::channel_materials(
            &crate::games::rules(anno_core::game::Game::Anno117).ground_names,
            &palette,
        );
        assert_eq!(c.len(), 5);
        // Rock group: cliff fills the sharp slot too. This palette has no
        // sharp cliff and no gravel.
        assert_eq!(c[0], [Some(2), Some(2), Some(9), None]);
        assert_eq!(c[1][1], Some(7), "beach & shelf");
        assert_eq!(c[2][0], Some(21), "river bed");
        assert_eq!(c[3][2], Some(13), "lush grass");
        assert_eq!(c[3][3], Some(1), "base grass");
    }

    #[test]
    fn all_template_channels_have_materials_in_1800_regions() {
        for names in [
            ["m_mountain_01", "m_stone_03", "m_beach_01", "m_gras_02"],
            [
                "tropical_mountain_01",
                "s_rock_01",
                "s_beach_06",
                "d_grass_07",
            ],
            ["p_mountain_01", "p_stone_01", "p_beach_01", "p_snow_01"],
            [
                "colony02_mountain_01",
                "colony02_rock_01",
                "colony02_beach_06",
                "colony02_grass_07",
            ],
        ] {
            let palette: Vec<_> = names
                .iter()
                .enumerate()
                .map(|(i, name)| (i as u8, format!("terrain/{name}.xml")))
                .collect();
            let channels = super::channel_materials(
                &crate::games::rules(anno_core::game::Game::Anno1800).ground_names,
                &palette,
            );
            assert_eq!(channels.len(), 5);
            assert!(
                channels.iter().flatten().all(Option::is_some),
                "{names:?}: {channels:?}"
            );
        }
    }

    #[test]
    fn templates_write_wired_worlds_world_machine_can_read_back() {
        for t in Template::ALL {
            let b = world(t, 7).unwrap();
            assert!(b.starts_with(MAGIC));
            // The record tree spans the full file. Size fields agree.
            let top = records(&b, MAGIC.len()..b.len());
            assert_eq!(top[0].name, "DEVICEWORLD");
            let devices = devices_of(&b);
            assert!(devices.len() >= 60, "{t:?}: {} devices", devices.len());
            let kinds: Vec<String> = devices.iter().map(|d| d.kind()).collect();
            for k in ["CGRD", "APRL", "CURV", "ERD2", "OUTP", "NORM", "PRBO"] {
                assert!(kinds.iter().any(|x| x == k), "{t:?} lacks {k}");
            }
            // Wires decode to valid device indices. The list ends in 00.
            let links = path(&b, MAGIC.len()..b.len(), &["DEVICEWORLD", "Links"]).unwrap();
            let l = &b[links.last().unwrap().body.clone()];
            assert_eq!(l.len() % 9, 1);
            assert_eq!(*l.last().unwrap(), 0);
            for w in l[..l.len() - 1].chunks(9) {
                let (from, to) = (
                    u16::from_le_bytes([w[1], w[2]]) as usize,
                    u16::from_le_bytes([w[5], w[6]]) as usize,
                );
                assert!(w[0] == 1 && w[4] == 1 && w[8] == 0);
                assert!(from < devices.len() && to < devices.len());
            }
            // Output names match the file names the link searches for.
            assert_eq!(
                value(&b, "Splatmap", "Output File on every Build", &["bool"])[0],
                1
            );
            assert_eq!(value(&b, "Height", "exportAlways", &["bool"])[0], 1);
            // The colormap feeds ground tint. It writes on each build and
            // takes three input channels.
            assert_eq!(
                value(&b, "Colormap", "Output File on every Build", &["bool"])[0],
                1
            );
            assert!(kinds.iter().filter(|k| *k == "CHGT").count() >= 3);
            assert!(kinds.iter().any(|k| k == "PRCC"));
            assert_eq!(
                value(&b, "Weights", "Number of Inputs", &["int"]),
                16i32.to_le_bytes()
            );
            // The plateau curve carries the full profile. It starts in deep water.
            let n = value(
                &b,
                "Gentle coast",
                "curvedata",
                &["custom", "value", "Curve1DSpline", "numpts"],
            );
            assert!(u32::from_le_bytes(n.try_into().unwrap()) >= 9);
        }
        // A new seed gives a new world.
        assert_ne!(
            world(Template::Plateau, 1).unwrap(),
            world(Template::Plateau, 2).unwrap()
        );
    }
}

#[cfg(test)]
mod write_out {
    // Aids hand checks. It writes each template to $WM_TEMPLATES_OUT.
    #[test]
    #[ignore]
    fn write_templates() {
        let dir = std::path::PathBuf::from(
            std::env::var_os("WM_TEMPLATES_OUT").expect("WM_TEMPLATES_OUT"),
        );
        for t in super::Template::ALL {
            let name = format!("{t:?}.tmd").to_lowercase();
            std::fs::write(dir.join(&name), super::world(t, 20261101).unwrap()).unwrap();
        }
    }
}
