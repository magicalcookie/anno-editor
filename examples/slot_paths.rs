// Which slot and work-area objects carry a `BezierPath` on shipped islands,
// and how far each work area's path ends from the nearest slot.
// cargo run --release --example slot_paths -- <install>
use anno_core::game::Module;
use anno_formats::{
    a7m::{island::Island, objects::Areas},
    adf::Adf,
    assets::Assets,
    rda::Archive,
    vfs::Install,
};
use std::{collections::BTreeMap, path::Path};

fn open(dir: &str) -> anyhow::Result<(Install, Assets)> {
    let module = [&anno117::MODULE as &dyn Module, &anno1800::MODULE]
        .into_iter()
        .find(|m| anno_core::discovery::is_install(Path::new(dir), m.profile().exe))
        .expect("a 117 or 1800 install");
    let install = Install::open(dir, module.profile().archive_families)?;
    let assets = Assets::load(&install, module.database().expect("an asset database"))?;
    Ok((install, assets))
}

fn template(assets: &Assets, guid: u32) -> String {
    let mut at = assets.get(guid);
    for _ in 0..8 {
        let Some(a) = at else { break };
        if !a.template.is_empty() {
            return a.template.clone();
        }
        at = a.base.and_then(|b| assets.get(b));
    }
    String::new()
}

fn main() -> anyhow::Result<()> {
    let (install, assets) = open(&std::env::args().nth(1).expect("install dir"))?;
    let mut paths: Vec<String> = (install.search(".a7m", 10_000).into_iter())
        .map(|id| install.file_path(id).to_owned())
        .filter(|p| p.ends_with(".a7m") && p.contains("/islands/"))
        .collect();
    paths.sort();
    // Template -> (objects, with a path, by point count).
    let mut stats: BTreeMap<String, (usize, usize, BTreeMap<usize, usize>)> = BTreeMap::new();
    // Metres (rounded up, 0 = on it) from a work area's path end to the
    // nearest slot.
    let mut end_gap: BTreeMap<usize, usize> = BTreeMap::new();
    let mut start_on_self = 0;
    let ground = |a: [f32; 3], b: [f32; 3]| (a[0] - b[0]).hypot(a[2] - b[2]);
    // Road shape, per work-area path that ends near a slot.
    let mut shape: BTreeMap<String, Vec<f32>> = BTreeMap::new();
    // Work areas per slot (by nearest path end within 10 m), and examples
    // of slots with more than one.
    let mut per_slot: BTreeMap<usize, usize> = BTreeMap::new();
    let mut shared = Vec::new();
    let mut pairs: BTreeMap<String, usize> = BTreeMap::new();
    for path in &paths {
        let Ok(archive) = Archive::parse(install.read(path)?, path) else {
            continue;
        };
        let Ok(gd) = archive.read_path("gamedata.data") else {
            continue;
        };
        let Ok((_, objects)) = Areas::read(&Adf::parse(&gd)?) else {
            continue;
        };
        let island = (|| Island::parse(&gd, &archive.read_path("rd3d.data").ok()?).ok())();
        let slots: Vec<[f32; 3]> = (objects.iter())
            .filter(|o| template(&assets, o.guid) == "Slot")
            .map(|o| o.position)
            .collect();
        let mut served = vec![0usize; slots.len()];
        let mut serving: Vec<Vec<&anno_formats::a7m::objects::Object>> =
            vec![Vec::new(); slots.len()];
        for o in &objects {
            if !template(&assets, o.guid).starts_with("WorkArea") {
                continue;
            }
            let Some(end) = o.path.as_deref().and_then(|p| p.last()) else {
                continue;
            };
            let near = (slots.iter().enumerate())
                .map(|(k, &s)| (k, ground(s, end.p)))
                .filter(|&(_, d)| d <= 10.)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((k, _)) = near {
                served[k] += 1;
                serving[k].push(o);
            }
        }
        for (k, &n) in served.iter().enumerate() {
            *per_slot.entry(n).or_default() += 1;
            let name = |g: u32| assets.get(g).map_or(String::new(), |a| a.name.clone());
            let key: Vec<String> = serving[k].iter().map(|o| name(o.guid)).collect();
            *pairs.entry(format!("{n}: {key:?}")).or_default() += 1;
            if n > 1 && shared.len() < 3 {
                let s = slots[k];
                let ws: Vec<String> = serving[k]
                    .iter()
                    .map(|o| {
                        let a = (o.position[2] - s[2])
                            .atan2(o.position[0] - s[0])
                            .to_degrees();
                        format!(
                            "{} {} m at {a:.0} deg, dy {:.1}, {} pts",
                            o.guid,
                            ground(o.position, s) as i32,
                            o.position[1] - s[1],
                            o.path.as_ref().map_or(0, Vec::len)
                        )
                    })
                    .collect();
                shared.push(format!("{path} slot at {s:?}: {ws:?}"));
            }
        }
        for o in &objects {
            let t = template(&assets, o.guid);
            if !t.contains("Slot") {
                continue;
            }
            let e = stats.entry(t.clone()).or_default();
            e.0 += 1;
            let Some(curve) = &o.path else { continue };
            e.1 += 1;
            *e.2.entry(curve.len()).or_default() += 1;
            let (Some(first), Some(last)) = (curve.first(), curve.last()) else {
                continue;
            };
            if !t.starts_with("WorkArea") {
                continue;
            }
            start_on_self += usize::from(ground(first.p, o.position) < 0.01);
            let gap = slots
                .iter()
                .map(|&s| ground(s, last.p))
                .min_by(f32::total_cmp);
            let bucket = gap.map_or(usize::MAX, |g| if g < 0.01 { 0 } else { g.ceil() as usize });
            *end_gap.entry(bucket).or_default() += 1;
            let Some(slot) = slots.iter().copied().find(|&s| ground(s, last.p) < 1.5) else {
                continue;
            };
            let Some(island) = &island else { continue };
            let h = island.heights();
            let per = (h.width - 1) as f32 / island.world_size()[0] as f32;
            let height = |q: [f32; 3]| {
                let (x, z) = ((q[0] * per).round() as usize, (q[2] * per).round() as usize);
                h.get(x.min(h.width - 1), z.min(h.height - 1))
            };
            let kind = assets.get(o.guid).map_or(String::new(), |a| a.name.clone());
            let mut put =
                |k: &str, v: f32| shape.entry(format!("{kind} | {k}")).or_default().push(v);
            put("span work->slot", ground(o.position, slot));
            put("work.y - slot.y", o.position[1] - slot[1]);
            put("work.y - ground", o.position[1] - height(o.position));
            put("slot.y - ground", slot[1] - height(slot));
            put("points", curve.len() as f32);
            let mut length = 0.;
            for w in curve.windows(2) {
                let d = ground(w[0].p, w[1].p);
                length += d;
                put("point spacing", d);
                if let Some(o) = w[0].o {
                    put("|o| / next chord", o[0].hypot(o[2]) / d.max(1e-3));
                }
            }
            put("length / chord", length / ground(first.p, last.p).max(1e-3));
            let (y0, yn) = (first.p[1], last.p[1]);
            let mut run = 0.;
            for (k, q) in curve.iter().enumerate() {
                put("point.y - ground", q.p[1] - height(q.p));
                if k > 0 {
                    run += ground(curve[k - 1].p, q.p);
                }
                if k > 0 && k + 1 < curve.len() {
                    let ramp = y0 + (yn - y0) * run / length.max(1e-3);
                    put("inner y - ramp", q.p[1] - ramp);
                    put("inner y - ground", q.p[1] - height(q.p));
                    put("|inner - ramp|", (q.p[1] - ramp).abs());
                    put("|inner - ground|", (q.p[1] - height(q.p)).abs());
                }
            }
            put("first.y - ground", y0 - height(first.p));
            put("last.y - ground", yn - height(last.p));
            put("last.y - slot.y", yn - slot[1]);
            // Slope at the slot along the road: >0 when the road climbs
            // from slot to work area.
            put(
                "rise per m",
                (o.position[1] - slot[1]) / ground(o.position, slot).max(1e-3),
            );
        }
    }
    for (t, (n, with, counts)) in &stats {
        println!("{t}: {n} objects, {with} with a path, by points {counts:?}");
    }
    println!("work-area path end to nearest slot, m: {end_gap:?}");
    println!("work-area paths starting on the work area: {start_on_self}");
    println!("slots by work areas serving them: {per_slot:?}");
    for line in &shared {
        println!("  {line}");
    }
    for (k, n) in &pairs {
        if *n >= 5 {
            println!("  {n:5} slots served by {k}");
        }
    }
    for (k, mut v) in shape {
        v.sort_by(f32::total_cmp);
        let q = |f: f32| v[((v.len() - 1) as f32 * f) as usize];
        println!(
            "{k:>18}: n {:5}  min {:7.2}  p10 {:7.2}  med {:7.2}  p90 {:7.2}  max {:7.2}",
            v.len(),
            q(0.),
            q(0.1),
            q(0.5),
            q(0.9),
            q(1.)
        );
    }
    Ok(())
}
