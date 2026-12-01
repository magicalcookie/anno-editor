// Shared setup for the UI tests. It opens the installed game and a file
// in the editor. It also holds the lookups most tests make on that file.
// Game tests return early when ANNO117_DIR is unset, so they pass in
// silence. Run them with it set.
use super::UiEditor;
use super::bindings::FileTable;
use anno_formats::phx::{Asset, binding::Bindings};
use anno_formats::vfs::Install;
use gpui_editor_kit::gpui::{KeyDownEvent, Keystroke};
use std::sync::Arc;

/// A row of icons with a Text container (Icon, Layout.TextPlane).
pub const ICON_ROW: &str = "5dc6f943-738a-4d18-b2b9-b686277c3d15";
/// A tech-tree template: many textured images, strings and colours.
pub const TECH_TREE: &str = "cdadffd6-13b4-4564-b2ac-f1adde70df9d";
/// A file with a button (AnnoButtonWT, its BtnOverlay_DS) and hover clips.
pub const BUTTON: &str = "ed33b8d5-9c91-4e74-9ab7-35c85be4491b";
/// The QuestTracker template: clips with eased keys.
pub const QUEST_TRACKER: &str = "005e6a6d-92f9-41f4-9951-029bbe1d6f9a";

/// Anno 117's UI facts: the tests' install is 117's.
pub fn screens() -> &'static anno_core::ui::Screens {
    use anno_core::game::Module;
    anno117::MODULE.ui().expect("117 has UI screens").screens()
}

/// Opens the installed game. It returns None without ANNO117_DIR.
pub fn install() -> Option<Arc<Install>> {
    let dir = anno_formats::vfs::install_dir("ANNO117_DIR")?;
    let families = crate::games::profile(anno_core::game::Game::Anno117).archive_families;
    Some(Arc::new(Install::open(dir, families).unwrap()))
}

/// Gives the archive path of generated UI file `file`
/// ("questtrackerscene", a guid). A path with a slash passes through as
/// it is.
pub fn path(file: &str) -> String {
    if file.contains('/') {
        file.into()
    } else {
        format!("data/ui/studio/generated/{file}")
    }
}

/// Makes fresh shared caches for `install`'s game. A new editor starts
/// with the same.
pub fn shared(install: &Install) -> Arc<super::Shared> {
    super::Shared::new(crate::games::module(crate::games::of(install)))
}

/// Opens `file` (see [`path`]) in the editor. It returns None without the
/// game.
pub fn open(file: &str) -> Option<UiEditor> {
    let install = install()?;
    Some(UiEditor::load(shared(&install), install, &path(file)).unwrap())
}

/// Finds the canvas node of the file's own widget called `name`. Widgets
/// inside a template instance do not count.
pub fn node(ui: &UiEditor, name: &str) -> usize {
    (1..ui.nodes.len())
        .find(|&n| &*ui.nodes[n].name == name && !ui.nodes[n].foreign)
        .unwrap_or_else(|| panic!("no widget {name}"))
}

/// Selects the file's own widget `name`. A canvas click does the same.
/// It returns the widget's node.
pub fn select(ui: &mut UiEditor, name: &str) -> usize {
    let n = node(ui, name);
    ui.select_widget(n);
    n
}

/// Says whether node `n` is the file's own widget and its stored Position
/// alone places it. No layout places it. No binding sets it. A drag or a
/// typed X moves such a widget.
pub fn movable(ui: &UiEditor, n: usize) -> bool {
    let f = &ui.frames[n];
    !ui.nodes[n].foreign
        && f.position_span.is_some()
        && f.placed_by.is_none()
        && f.bound.position.is_none()
}

/// Finds the first number (Float) input the Preview pane lists. It
/// returns it as (file, property).
pub fn number_input(ui: &UiEditor) -> (usize, usize) {
    let files = &ui.preview.files;
    (0..files.len())
        .find_map(|f| {
            let p = files[f].props.iter().position(|p| p.kind == 0x03);
            p.map(|p| (f, p))
        })
        .expect("a number input")
}

/// Lists every slot of `ft` in words, in slot order.
pub fn labels(ft: &FileTable) -> Vec<String> {
    (0..ft.table.slots.len()).map(|s| ft.label(s)).collect()
}

/// Finds the first slot of `ft` whose label ends with `end`.
pub fn slot_ending(ft: &FileTable, end: &str) -> usize {
    (0..ft.table.slots.len())
        .find(|&s| ft.label(s).ends_with(end))
        .unwrap_or_else(|| panic!("no slot {end}"))
}

/// Finds the first event slot of `ft` whose label ends with `end`.
pub fn event_ending(ft: &FileTable, end: &str) -> usize {
    (0..ft.table.slots.len())
        .find(|&s| ft.label(s).ends_with(end) && ft.kind(s) == Some(super::bindings::T_EVENT))
        .unwrap_or_else(|| panic!("no event {end}"))
}

/// Saves `asset` and parses it again. The result is what the game reads
/// back.
pub fn reopen(asset: &Asset) -> Asset {
    Asset::parse(asset.encode()).unwrap()
}

/// Returns the binding table of `asset` as the file stores it.
pub fn bindings(asset: &Asset) -> Bindings {
    asset.bindings(&asset.widgets())
}

/// Builds one press of key `k` ("ctrl-z", "delete").
pub fn key(k: &'static str) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke::parse(k).unwrap(),
        is_held: false,
        prefer_character_input: false,
    }
}

/// Finds the open file's template input called `name` ("-Icon_Size").
pub fn input(ui: &UiEditor, name: &str) -> usize {
    let props = ui.asset.properties();
    (0..props.len())
        .find(|&p| ui.asset.property_name(&props[p]) == name)
        .unwrap_or_else(|| panic!("no input {name}"))
}

/// Builds a library index with one template, called AnnoButtonWT. The
/// open file's widget `widget` is a copy of it. That copy is the example a
/// drop adds.
pub fn one_template(ui: &UiEditor, widget: &str) -> super::files::Index {
    use super::files::{Entry, Index};
    let widgets = ui.asset.widgets();
    let w = (0..widgets.len())
        .find(|&w| widgets[w].name.as_deref() == Some(widget))
        .unwrap_or_else(|| panic!("no widget {widget}"));
    let template = widgets[w].container_template().expect("a container");
    Index::of(
        vec![Entry {
            file: template.id.to_string(),
            kind: "WI".into(),
            name: "AnnoButtonWT".into(),
            widgets: 3,
            used_by: 1,
            example: Some((ui.path.rsplit('/').next().unwrap().into(), w as u32)),
            widget_type: None,
        }],
        ui.sources(),
    )
}
