// Anno file formats: archives, models, asset tables, islands, worlds and
// compiled UI. No GPU or UI code. Editor, tests and CLI tools share this.

/// `.a7m` islands of 117 and 1800 and the files beside them.
pub mod a7m;
/// ADF record trees, the binary container most 117 and 1800 data sits in.
pub mod adf;
/// The asset database: `assets.xml` GUIDs, templates, models and names.
pub mod assets;
/// Wwise sound banks and media, and the events models play.
pub mod audio;
/// Cloth: what `<Clothes>` entries name and how it moves.
pub mod cloth;
/// DDS headers of the textures the editor writes.
pub mod dds;
/// 2070's `.efc` particle effects: emitters, read, edited and baked.
pub mod efc;
/// 2070's `.isd` islands and `.www` worlds.
pub mod isd;
/// Model configs (`.cfg`, `.prp`): meshes, materials, props, decals,
/// particles, lights, joints and sequences.
pub mod model;
/// Compiled Phoenix UI assets.
pub mod phx;
/// RDA archives, read and packed in every version.
pub mod rda;
/// `.rdm` meshes, their skeletons, and animation files.
pub mod rdm;
/// Baked particle effects (`.rdp`).
pub mod rdp;
/// The u32 varint ADF and Phoenix files share.
mod varint;
/// The install as one layered file tree over its archives.
pub mod vfs;
/// Hand-written engine XML. Whole files write back byte for byte.
/// Also reads single values in text.
pub mod xml;
