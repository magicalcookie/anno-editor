// Counts rdm files holding several meshes and checks every one parses:
// cargo run --release --example rdm_scan -- <install>
use anno_core::game::Module;
use anno_formats::{rdm::Rdm, vfs::Install};
use std::path::Path;
fn u(b: &[u8], o: usize) -> usize {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize
}
fn main() -> anyhow::Result<()> {
    let dir = std::env::args().nth(1).expect("install");
    let module = [&anno117::MODULE as &dyn Module, &anno1800::MODULE]
        .into_iter()
        .find(|m| anno_core::discovery::is_install(Path::new(&dir), m.profile().exe))
        .expect("a 117 or 1800 install");
    let install = Install::open(&dir, module.profile().archive_families)?;
    let (mut total, mut multi, mut failed, mut extra_tris) = (0, 0, 0, 0usize);
    let mut shown = 0;
    for id in install.search(".rdm", 1_000_000) {
        let path = install.file_path(id).to_owned();
        if !path.ends_with(".rdm") {
            continue;
        }
        let Ok(b) = install.read(&path) else { continue };
        total += 1;
        let meshes = (|| {
            let meta = u(&b, u(&b, 0x10) + 4);
            (meta >= 8).then(|| u(&b, meta - 8))
        })()
        .unwrap_or(0);
        match Rdm::parse(&b) {
            Ok(r) if meshes > 1 => {
                multi += 1;
                extra_tris += r.indices.len() / 3;
                if shown < 8 {
                    shown += 1;
                    println!("{meshes} meshes, {} tris: {path}", r.indices.len() / 3);
                }
            }
            Ok(_) => {}
            Err(e) if e.is::<anno_formats::rdm::AnimationOnly>() => {}
            Err(e) => {
                failed += 1;
                if failed < 6 {
                    println!("FAIL {path}: {e:#}");
                }
            }
        }
    }
    println!(
        "{total} rdm, {multi} with several meshes ({extra_tris} triangles in them), {failed} failed"
    );
    Ok(())
}
