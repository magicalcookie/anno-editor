// How shipped islands tie a work area to its slot. Neither record names
// the other; the editor's object groups (`ObjectGroupCollection`) put a
// slot and its work areas in one group. Compares that with the slot
// nearest the work area's path end.
// cargo run --release --example slot_refs -- <install>
use anno_core::game::Module;
use anno_formats::{
    a7m::objects::{Areas, Object},
    adf::{Adf, ItemId},
    assets::Assets,
    rda::Archive,
    vfs::Install,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

fn open(dir: &str) -> anyhow::Result<(Install, Assets)> {
    let module = [&anno117::MODULE as &dyn Module, &anno1800::MODULE]
        .into_iter()
        .find(|m| anno_core::discovery::is_install(Path::new(dir), m.profile().exe))
        .expect("a 117 or 1800 install");
    let install = Install::open(dir, module.profile().archive_families)?;
    let assets = Assets::load(&install, module.database().expect("an asset database"))?;
    Ok((install, assets))
}

/// The node a `/`-separated path of node names leads to from `from`.
fn node(adf: &Adf, from: ItemId, path: &str) -> Option<ItemId> {
    path.split('/')
        .try_fold(from, |at, name| adf.child_node(at, name))
}

fn read_u64(adf: &Adf, item: ItemId) -> Option<u64> {
    adf.payload(item).try_into().ok().map(u64::from_le_bytes)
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
    // Group shapes holding a slot or work area: (slots, work areas, others).
    let mut shapes: BTreeMap<(usize, usize, usize), usize> = BTreeMap::new();
    // Work areas by how the group link compares with the path-end guess.
    let mut verdict: BTreeMap<&str, usize> = BTreeMap::new();
    let mut shown = 0;
    let ground = |a: [f32; 3], b: [f32; 3]| (a[0] - b[0]).hypot(a[2] - b[2]);
    for path in &paths {
        let Ok(archive) = Archive::parse(install.read(path)?, path) else {
            continue;
        };
        let Ok(gd) = archive.read_path("gamedata.data") else {
            continue;
        };
        let gd = Adf::parse(&gd)?;
        let Ok((_, objects)) = Areas::read(&gd) else {
            continue;
        };
        let kind: HashMap<u64, char> = (objects.iter())
            .filter_map(|o| {
                let k = match template(&assets, o.guid).as_str() {
                    "Slot" => 'S',
                    t if t.starts_with("WorkArea") => 'W',
                    _ => return None,
                };
                Some((o.id, k))
            })
            .collect();
        let at: HashMap<u64, &Object> = objects.iter().map(|o| (o.id, o)).collect();
        // Work area -> slots sharing a group with it.
        let mut grouped: HashMap<u64, Vec<u64>> = HashMap::new();
        let Some(areas) = node(&gd, gd.root(), "GameSessionManager/AreaManagerData") else {
            continue;
        };
        for area in gd.children(areas).collect::<Vec<_>>() {
            let Some(data) = gd.child_value(area, "Data") else {
                continue;
            };
            let Ok(inner) = Adf::parse(gd.payload(data)) else {
                continue;
            };
            let Some(groups) = node(
                &inner,
                inner.root(),
                "AreaObjectManager/ObjectGroupCollection/ObjectGroups",
            ) else {
                continue;
            };
            for g in inner.children(groups).collect::<Vec<_>>() {
                let Some(list) = inner.child_node(g, "GameObjects") else {
                    continue;
                };
                let ids: Vec<u64> = (inner.children(list))
                    .filter_map(|v| read_u64(&inner, v))
                    .collect();
                let count = |k: char| ids.iter().filter(|id| kind.get(id) == Some(&k)).count();
                let (s, w) = (count('S'), count('W'));
                if s + w == 0 {
                    continue;
                }
                *shapes.entry((s, w, ids.len() - s - w)).or_default() += 1;
                let slots: Vec<u64> = (ids.iter().copied())
                    .filter(|id| kind.get(id) == Some(&'S'))
                    .collect();
                // Every group is listed twice; count each slot once.
                for id in ids.iter().filter(|id| kind.get(id) == Some(&'W')) {
                    let e = grouped.entry(*id).or_default();
                    e.extend(&slots);
                    e.sort_unstable();
                    e.dedup();
                }
            }
        }
        for o in objects.iter().filter(|o| kind.get(&o.id) == Some(&'W')) {
            let near = o.path.as_deref().and_then(|p| p.last()).and_then(|end| {
                (objects.iter())
                    .filter(|s| kind.get(&s.id) == Some(&'S'))
                    .map(|s| (s.id, ground(s.position, end.p)))
                    .filter(|&(_, d)| d <= 10.)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(id, _)| id)
            });
            let group = grouped.get(&o.id).map(Vec::as_slice).unwrap_or_default();
            let v = match (group, near) {
                ([g], Some(n)) if *g == n => "group = path end",
                ([_], Some(_)) => "group != path end",
                ([_], None) => "group only (no path end near a slot)",
                ([], Some(_)) => "path end only (no group)",
                ([], None) => "neither",
                (_, _) => "group with several slots",
            };
            *verdict.entry(v).or_default() += 1;
            if v == "group != path end" && shown < 5 {
                shown += 1;
                let g = at[&group[0]].position;
                println!(
                    "{path} work {}: group slot {:.1} m away",
                    o.id,
                    ground(o.position, g)
                );
            }
        }
    }
    println!("groups holding slots/work areas, (slots, work areas, others): {shapes:?}");
    for (v, n) in &verdict {
        println!("{n:6}  {v}");
    }
    Ok(())
}
